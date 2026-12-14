#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["pyte==0.8.2"]
# ///
"""Reproducible compatibility lab for an installed or freshly built zdeck.

Every case starts zdeck (or, for control cases, the plain shell) in a real
pseudo-terminal with a throwaway $HOME built from scripts/compatibility/, an
empty network namespace and a fixed PATH. It then types real commands and
checks what the shell reports back. Nothing reads or writes your own
configuration, history or credentials.

    scripts/compatibility.py                       # zdeck from PATH
    scripts/compatibility.py --zdeck target/release/zdeck
    scripts/compatibility.py --list                # show the matrix
    scripts/compatibility.py --only 'tmux|ssh' -j 2

See docs/compatibility.md for what each check means and how to read a report.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import dataclasses
import datetime
import errno
import json
import os
import platform
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import termios
import threading
import time
from pathlib import Path

import pyte

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = Path(__file__).resolve().parent / "compatibility"
SYSTEM_PATH = ["/usr/local/bin", "/usr/bin", "/bin", "/usr/local/sbin", "/usr/sbin", "/sbin",
               "/opt/homebrew/bin"]
DEFAULT_SIZE = (24, 100)
RESIZES = [(12, 50), (40, 160)]
# A documentation-only address block (RFC 5737), so no real host is named.
SSH_ENV = {
    "SSH_CONNECTION": "192.0.2.10 50022 192.0.2.20 22",
    "SSH_CLIENT": "192.0.2.10 50022 22",
}
# Makes the child a session leader's controlling terminal holder without
# preexec_fn, so cases can run in threads.
CTTY_SHIM = ("import fcntl, os, sys, termios\n"
             "fcntl.ioctl(0, termios.TIOCSCTTY, 0)\n"
             "os.execv(sys.argv[1], sys.argv[1:])\n")

# Script-based frameworks are looked up in system locations only. Point at
# another checkout with --framework-path NAME=PATH.
FRAMEWORK_FILES = {
    "zsh-autocomplete": ["/usr/share/zsh/plugins/zsh-autocomplete/zsh-autocomplete.plugin.zsh",
                         "/usr/share/zsh-autocomplete/zsh-autocomplete.plugin.zsh",
                         "/opt/homebrew/share/zsh-autocomplete/zsh-autocomplete.plugin.zsh"],
    "zsh-autosuggestions": ["/usr/share/zsh/plugins/zsh-autosuggestions/zsh-autosuggestions.zsh",
                            "/usr/share/zsh-autosuggestions/zsh-autosuggestions.zsh",
                            "/opt/homebrew/share/zsh-autosuggestions/zsh-autosuggestions.zsh"],
    "zsh-syntax-highlighting": [
        "/usr/share/zsh/plugins/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh",
        "/usr/share/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh",
        "/opt/homebrew/share/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh"],
    "oh-my-zsh": ["/usr/share/oh-my-zsh", "/usr/local/share/oh-my-zsh"],
    "powerlevel10k": ["/usr/share/zsh-theme-powerlevel10k/powerlevel10k.zsh-theme",
                      "/opt/homebrew/share/powerlevel10k/powerlevel10k.zsh-theme"],
    "bash-preexec": ["/usr/share/bash-preexec/bash-preexec.sh",
                     "/opt/homebrew/etc/profile.d/bash-preexec.sh"],
    "bash-completion": ["/usr/share/bash-completion/bash_completion",
                        "/opt/homebrew/etc/profile.d/bash_completion.sh"],
}
FRAMEWORK_BINARIES = {"starship", "oh-my-posh", "atuin", "zoxide", "mise", "fzf"}

# Output that means something broke, whatever the case expects.
ERROR_PATTERNS = re.compile(
    r"panicked at|RUST_BACKTRACE|Segmentation fault|core dumped|"
    r"zdeck: (?:error|fatal)|command not found|no such file or directory|"
    r"parameter not set|unbound variable|bad substitution|parse error|syntax error|"
    r"unknown (?:option|widget)|framework-error|permission denied",
    re.IGNORECASE)
ANSI = re.compile(rb"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[P^_][^\x1b]*\x1b\\|"
                  rb"\x1b\[[0-?]*[ -/]*[@-~]|\x1b[()*+][0-9A-Za-z]|\x1b[@-Z\\-_=>78]|"
                  rb"[\x00-\x08\x0b-\x1f\x7f]")
COLOR_SGR = {*range(30, 38), *range(40, 48), *range(90, 98), *range(100, 108), 38, 48}


@dataclasses.dataclass
class Case:
    id: str
    shell: str
    group: str
    summary: str
    home: str = ""
    login: bool = False
    args: tuple[str, ...] = ()
    env: dict[str, str] = dataclasses.field(default_factory=dict)
    term: str = "xterm-256color"
    size: tuple[int, int] = DEFAULT_SIZE
    wrapper: str = ""
    frameworks: tuple[str, ...] = ()
    control: bool = False
    pick_shell_by_flag: bool = True
    expect_startup: tuple[str, ...] = ()
    expect_exit: tuple[str, ...] = ()
    ssh: bool = False
    no_color: bool = False
    # A stack runs with whichever of its frameworks are installed (at least two).
    stack: bool = False

    def __post_init__(self):
        self.home = self.home or f"home-{self.shell}"
        if not self.expect_startup:
            self.expect_startup = startup_order(self.shell, self.login)
        if not self.expect_exit:
            self.expect_exit = exit_hooks(self.shell, self.login)

    @property
    def inner_term(self) -> str:
        return {"tmux": "tmux-256color", "zellij": ""}.get(self.wrapper, self.term)


def startup_order(shell: str, login: bool) -> tuple[str, ...]:
    if shell == "zsh":
        return ("zshenv", "zprofile", "zshrc", "zlogin") if login else ("zshenv", "zshrc")
    return ("bash_profile", "bashrc") if login else ("bashrc",)


def exit_hooks(shell: str, login: bool) -> tuple[str, ...]:
    if shell == "zsh":
        return ("exit-hook", "zlogout") if login else ("exit-hook",)
    return ("exit-hook", "bash_logout") if login else ("exit-hook",)


def build_cases() -> list[Case]:
    cases: list[Case] = []
    add = cases.append
    for shell in ("zsh", "bash"):
        add(Case(f"control-{shell}", shell, "control", f"plain {shell}, no zdeck", control=True))
        add(Case(f"control-{shell}-login", shell, "control", f"plain login {shell}",
                 control=True, login=True))
        add(Case(f"control-{shell}-heavy", shell, "control", "plain shell, heavy rc",
                 control=True, env={"LAB_HEAVY": "1"}))
        add(Case(f"control-{shell}-strict", shell, "control", "plain shell, nounset/pipefail",
                 control=True, env={"LAB_STRICT": "1"}))
        add(Case(f"{shell}-basic", shell, "startup", "custom rc: aliases, functions, PATH, hooks"))
        add(Case(f"{shell}-login", shell, "startup", "zdeck --login reads login files",
                 login=True, args=("--login",)))
        add(Case(f"{shell}-heavy", shell, "startup",
                 "rc with vi mode, widgets/bind, traps, stty, startup output",
                 env={"LAB_HEAVY": "1"}))
        add(Case(f"{shell}-strict", shell, "startup",
                 "rc ends with nounset + pipefail, which then govern zdeck's hooks",
                 env={"LAB_STRICT": "1"}))
        add(Case(f"{shell}-shell-auto", shell, "startup", "no --shell flag, picked from $SHELL",
                 pick_shell_by_flag=False))
        add(Case(f"{shell}-ssh", shell, "environment",
                 "SSH login environment (SSH_CONNECTION/CLIENT/TTY, login shell)",
                 login=True, args=("--login",), env=dict(SSH_ENV), ssh=True))
        add(Case(f"{shell}-no-color", shell, "environment", "NO_COLOR=1",
                 env={"NO_COLOR": "1"}, no_color=True))
        add(Case(f"{shell}-lang-c", shell, "environment", "non-UTF-8 C locale",
                 env={"LANG": "C", "LC_ALL": "C"}))
    add(Case("zsh-zdotdir-env", "zsh", "startup", "ZDOTDIR exported before zdeck starts",
             home="home-zsh-zdotdir", env={"ZDOTDIR": "{home}/.config/zsh"},
             expect_startup=("zshrc",)))
    add(Case("zsh-zdotdir-zshenv", "zsh", "startup", "ZDOTDIR set inside ~/.zshenv",
             home="home-zsh-zdotdir"))
    add(Case("zsh-small", "zsh", "environment", "10x40 terminal at startup", size=(10, 40)))
    add(Case("zsh-large", "zsh", "environment", "60x220 terminal at startup", size=(60, 220)))

    truecolor = {"COLORTERM": "truecolor"}
    for term, env in [("xterm", {}), ("screen-256color", {}), ("tmux-256color", {}),
                      ("alacritty", truecolor), ("foot", truecolor),
                      ("xterm-ghostty", truecolor), ("xterm-kitty", truecolor),
                      ("linux", {}), ("vt100", {}), ("dumb", {}), ("lab-unknown-term", {})]:
        add(Case(f"zsh-term-{term}", "zsh", "terminal", f"TERM={term}", term=term, env=env))
    for term in ("xterm", "dumb", "xterm-kitty"):
        add(Case(f"bash-term-{term}", "bash", "terminal", f"TERM={term}", term=term))

    for wrapper in ("tmux", "zellij"):
        for shell in ("zsh", "bash"):
            add(Case(f"{wrapper}-{shell}", shell, "multiplexer", f"inside a real {wrapper}",
                     wrapper=wrapper))
        add(Case(f"{wrapper}-zsh-login", "zsh", "multiplexer", f"login zsh inside {wrapper}",
                 wrapper=wrapper, login=True, args=("--login",)))
        add(Case(f"{wrapper}-zsh-no-color", "zsh", "multiplexer", f"NO_COLOR inside {wrapper}",
                 wrapper=wrapper, env={"NO_COLOR": "1"}, no_color=True))

    zsh_single = ["starship", "oh-my-posh", "atuin", "zoxide", "mise", "fzf",
                  "zsh-autosuggestions", "zsh-syntax-highlighting", "zsh-autocomplete",
                  "oh-my-zsh", "powerlevel10k"]
    zsh_stack = ("zsh-autosuggestions", "starship", "atuin", "zoxide", "fzf", "mise",
                 "zsh-syntax-highlighting")
    bash_single = [("bash-completion",), ("bash-preexec",), ("starship",), ("oh-my-posh",),
                   ("bash-preexec", "atuin"), ("zoxide",), ("mise",), ("fzf",)]
    bash_stack = ("bash-completion", "bash-preexec", "starship", "atuin", "zoxide", "fzf", "mise")
    for name in zsh_single:
        add(Case(f"zsh-fw-{name}", "zsh", "framework", f"{name} loaded from .zshrc",
                 frameworks=(name,)))
    add(Case("zsh-fw-stack", "zsh", "framework", "a typical stacked .zshrc: " + ", ".join(zsh_stack),
             frameworks=zsh_stack, stack=True))
    for fws in bash_single:
        add(Case(f"bash-fw-{fws[-1]}", "bash", "framework", " + ".join(fws) + " loaded from .bashrc",
                 frameworks=fws))
    add(Case("bash-fw-stack", "bash", "framework", "a typical stacked .bashrc: " + ", ".join(bash_stack),
             frameworks=bash_stack, stack=True))
    add(Case("control-zsh-fw-stack", "zsh", "control", "plain zsh with the framework stack",
             control=True, frameworks=zsh_stack, stack=True))
    add(Case("control-bash-fw-stack", "bash", "control", "plain bash with the framework stack",
             control=True, frameworks=bash_stack, stack=True))
    add(Case("tmux-zsh-fw-stack", "zsh", "multiplexer", "framework stack inside tmux",
             wrapper="tmux", frameworks=zsh_stack, stack=True))
    return cases


# --------------------------------------------------------------------------- environment


@dataclasses.dataclass
class Lab:
    zdeck: Path
    path: list[str]
    shells: dict[str, str]
    netns: list[str]
    frameworks: dict[str, str]
    framework_missing: dict[str, str]
    tools: dict[str, str]
    out: Path
    work: Path
    keep: bool
    timeout: float
    run_token: str

    @property
    def path_value(self) -> str:
        return ":".join(self.path)


def lab_path(zdeck: Path, extra: list[str]) -> list[str]:
    seen, result = set(), []
    for entry in [*extra, str(zdeck.parent), *SYSTEM_PATH]:
        if entry and entry not in seen and Path(entry).is_dir():
            seen.add(entry)
            result.append(entry)
    return result


def detect_frameworks(path: str, overrides: dict[str, str]) -> tuple[dict, dict]:
    found, missing = {}, {}
    for name in sorted(FRAMEWORK_BINARIES):
        binary = overrides.get(name) or shutil.which(name, path=path)
        if binary:
            found[name] = binary
        else:
            missing[name] = f"`{name}` is not on the lab PATH ({path}); add --extra-path"
    if "fzf" in found:
        for flag in ("--zsh", "--bash"):
            ok = subprocess.run([found["fzf"], flag], capture_output=True, timeout=10).returncode == 0
            if not ok:
                missing["fzf"] = f"{found.pop('fzf')} does not support {flag} (needs fzf 0.48+)"
                break
    for name, candidates in FRAMEWORK_FILES.items():
        options = [overrides[name]] if name in overrides else candidates
        hit = next((c for c in options if Path(c).exists()), None)
        if name == "oh-my-zsh" and hit and not (Path(hit) / "oh-my-zsh.sh").is_file():
            hit = None
        if hit:
            found[name] = hit
        else:
            missing[name] = ("not found at " + ", ".join(options)
                             + "; pass --framework-path " + name + "=PATH")
    return found, missing


def network_isolation(disabled: bool) -> tuple[list[str], str]:
    if disabled:
        return [], "disabled by --no-netns"
    unshare = shutil.which("unshare")
    if not unshare:
        return [], "`unshare` not found"
    cmd = [unshare, "--user", "--map-current-user", "--net", "--"]
    probe = subprocess.run([*cmd, "/bin/sh", "-c", "exit 0"], capture_output=True, timeout=10)
    if probe.returncode != 0:
        return [], "unprivileged user+network namespaces unavailable: " + probe.stderr.decode().strip()
    return cmd, ""


def tool_versions(path: str) -> dict[str, str]:
    versions = {}
    for name, args in [("zsh", ["--version"]), ("bash", ["--version"]), ("tmux", ["-V"]),
                       ("zellij", ["--version"]), ("less", ["--version"]), ("starship", ["--version"]),
                       ("oh-my-posh", ["version"]), ("atuin", ["--version"]), ("zoxide", ["--version"]),
                       ("mise", ["--version"]), ("fzf", ["--version"])]:
        binary = shutil.which(name, path=path)
        if not binary:
            versions[name] = "not found"
            continue
        try:
            out = subprocess.run([binary, *args], capture_output=True, text=True, timeout=10,
                                 env={"PATH": path, "HOME": "/nonexistent"}).stdout
            versions[name] = (out.strip().splitlines() or ["?"])[0]
        except (OSError, subprocess.TimeoutExpired) as exc:
            versions[name] = f"error: {exc}"
    return versions


# --------------------------------------------------------------------------- session


class LabScreen(pyte.HistoryScreen):
    """pyte 0.8.2 rejects the private DSR form (CSI ? 6 n) that tmux sends."""

    def report_device_status(self, mode, *args, **kwargs):
        if kwargs.get("private"):
            return
        super().report_device_status(mode)


class Timeout(Exception):
    pass


@dataclasses.dataclass
class Check:
    name: str
    status: str  # pass | fail | warn | skip | info
    detail: str = ""


class Session:
    """One case: an isolated $HOME, a real PTY, and a pyte screen."""

    def __init__(self, lab: Lab, case: Case):
        self.lab, self.case = lab, case
        self.home = Path(tempfile.mkdtemp(prefix=f"{case.id}-", dir=lab.work))
        self.rows, self.cols = case.size
        self.raw = bytearray()
        self.checks: list[Check] = []
        self.probe = 0
        self.proc: subprocess.Popen | None = None
        self.fd = -1
        self.exit_code: int | None = None
        self.seen: list[str] = []
        self.token = f"{lab.run_token}-{case.id}"
        self.socket = self.home / "run" / "tmux.sock"
        self.deadline = time.monotonic() + lab.timeout
        self.screen = LabScreen(self.cols, self.rows, history=4000)
        self.screen.write_process_input = self._answer
        self.stream = pyte.ByteStream(self.screen)

    # -- setup

    def _answer(self, data: str):
        try:
            os.write(self.fd, data.encode())
        except OSError:
            pass

    def prepare_home(self):
        shutil.copytree(FIXTURES / self.case.home, self.home, dirs_exist_ok=True, symlinks=True)
        lab_dir = self.home / ".lab"
        shutil.copytree(FIXTURES / "lab", lab_dir, dirs_exist_ok=True)
        lines = ["PAGER-TOP compatibility lab pager fixture"]
        lines += [f"pager line {i:03d}" for i in range(1, 200)] + ["PAGER-END"]
        (lab_dir / "pager.txt").write_text("\n".join(lines) + "\n")
        (lab_dir / "startup.log").write_text("")
        for sub in (".config", ".cache", ".local/state", ".local/share", "run", "tmp"):
            (self.home / sub).mkdir(parents=True, exist_ok=True)
        (self.home / "run").chmod(0o700)

    def environment(self, slave_name: str) -> dict[str, str]:
        home = str(self.home)
        env = {
            "HOME": home, "USER": os.environ.get("USER", "lab"), "LOGNAME": os.environ.get("USER", "lab"),
            "PATH": self.lab.path_value, "SHELL": self.lab.shells[self.case.shell],
            "TERM": self.case.term, "LANG": "C.UTF-8", "TMPDIR": f"{home}/tmp",
            "XDG_CONFIG_HOME": f"{home}/.config", "XDG_CACHE_HOME": f"{home}/.cache",
            "XDG_STATE_HOME": f"{home}/.local/state", "XDG_DATA_HOME": f"{home}/.local/share",
            "XDG_RUNTIME_DIR": f"{home}/run", "ZDECK_NO_SETUP": "1", "GIT_CONFIG_NOSYSTEM": "1",
            "LESSHISTFILE": "-", "LESS": "", "PAGER": "less", "LAB_RUN_TOKEN": self.token,
        }
        if self.case.ssh:
            env["SSH_TTY"] = slave_name
        if self.case.frameworks:
            env["LAB_FRAMEWORK"] = ",".join(self.case.frameworks)
            for name in self.case.frameworks:
                if name in FRAMEWORK_FILES:
                    env["LAB_FW_PATH_" + name.upper().replace("-", "_")] = self.lab.frameworks[name]
        for key, value in self.case.env.items():
            env[key] = value.format(home=home)
        return env

    def inner_command(self) -> list[str]:
        shell = self.lab.shells[self.case.shell]
        if self.case.control:
            flags = ["-l", "-i"] if self.case.login else ["-i"]
            return [shell, *flags]
        args = [str(self.lab.zdeck)]
        if self.case.pick_shell_by_flag:
            args += ["--shell", shell]
        return args + list(self.case.args)

    def command(self) -> list[str]:
        inner = self.inner_command()
        conf = self.home / ".lab"
        if self.case.wrapper == "tmux":
            inner = [self.lab.tools["tmux"], "-S", str(self.socket), "-f", str(conf / "tmux.conf"),
                     "new-session", "-s", "lab", "-x", str(self.cols), "-y", str(self.rows), "--", *inner]
        elif self.case.wrapper == "zellij":
            (self.home / ".config/zellij").mkdir(parents=True, exist_ok=True)
            shutil.copyfile(conf / "zellij/config.kdl", self.home / ".config/zellij/config.kdl")
            layout = conf / "zellij" / "layout.kdl"
            args = " ".join(json.dumps(a) for a in inner[1:])
            layout.write_text("layout {\n    pane command=%s close_on_exit=true {\n        args %s\n"
                              "    }\n}\n" % (json.dumps(inner[0]), args))
            inner = [self.lab.tools["zellij"], "--config", str(conf / "zellij" / "config.kdl"),
                     "--layout", str(layout)]
        return [*self.lab.netns, *inner]

    def spawn(self):
        master, slave = os.openpty()
        termios.tcsetwinsize(slave, (self.rows, self.cols))
        slave_name = os.ttyname(slave)
        self.fd = master
        os.set_blocking(master, False)
        try:
            self.proc = subprocess.Popen(
                [sys.executable, "-I", "-c", CTTY_SHIM, *self.command()],
                stdin=slave, stdout=slave, stderr=slave, cwd=self.home,
                env=self.environment(slave_name), start_new_session=True, close_fds=True)
        finally:
            os.close(slave)

    # -- terminal I/O

    def pump(self, seconds: float) -> bool:
        """Reads output for up to `seconds`. Returns False once the PTY closes."""
        end = time.monotonic() + seconds
        while True:
            left = end - time.monotonic()
            if left <= 0:
                return True
            if time.monotonic() > self.deadline:
                raise Timeout(f"case exceeded its {self.lab.timeout:.0f}s budget")
            ready, _, _ = select.select([self.fd], [], [], min(left, 0.05))
            if not ready:
                continue
            try:
                data = os.read(self.fd, 65536)
            except BlockingIOError:
                continue
            except OSError as exc:
                if exc.errno == errno.EIO:
                    return False
                raise
            if not data:
                return False
            self.raw += data
            if self.case.wrapper=="zellij":
                # Zellij periodically sends DCS metadata. pyte treats the payload as text.
                data = re.sub(rb"\x1bP[^\x1b]*\x1b\\",b"",data)
            self.stream.feed(data)

    def settle(self, quiet: float = 0.8, limit: float = 20.0):
        """Waits for first output, then for `quiet` seconds without output."""
        end = time.monotonic() + limit
        size = -1
        while time.monotonic() < end:
            if not self.pump(quiet):
                return
            if len(self.raw) == size and size > 0:
                return
            size = len(self.raw)

    def send(self, data: str | bytes):
        if isinstance(data, str):
            data = data.encode()
        os.write(self.fd, data)

    def screen_text(self) -> str:
        def row(line) -> str:
            return "".join(line[x].data for x in range(self.screen.columns)).rstrip()
        history = [row(line) for line in self.screen.history.top]
        return "\n".join(history + [line.rstrip() for line in self.screen.display])

    def wrapper_text(self) -> str:
        if self.case.wrapper != "tmux" or not self.socket.exists():
            return ""
        try:
            return subprocess.run(
                [self.lab.tools["tmux"], "-S", str(self.socket), "capture-pane", "-p", "-J",
                 "-S", "-5000", "-t", "lab"], capture_output=True, text=True, timeout=5).stdout
        except (OSError, subprocess.TimeoutExpired):
            return ""

    def stripped(self, start: int = 0) -> str:
        return ANSI.sub(b"", bytes(self.raw[max(0, start - 256):])).decode("utf-8", "replace")

    def wait_for(self, pattern: str, start: int, timeout: float) -> re.Match | None:
        regex = re.compile(pattern)
        end = time.monotonic() + timeout
        polls = 0
        while True:
            for text in (self.stripped(start), self.screen_text()):
                if match := regex.search(text):
                    return match
            if polls % 6 == 5 and (match := regex.search(self.wrapper_text())):
                return match
            polls += 1
            if time.monotonic() > end:
                return None
            if not self.pump(0.1):
                return None

    def run(self, command: str, pattern: str, timeout: float = 10.0) -> re.Match | None:
        start = len(self.raw)
        self.send(command + "\r")
        return self.wait_for(pattern, start, timeout)

    def next_id(self) -> int:
        self.probe += 1
        return self.probe

    def check(self, name: str, ok: bool, detail: str, severity: str = "fail"):
        self.checks.append(Check(name, "pass" if ok else severity, detail))

    def resize(self, rows: int, cols: int):
        # The previous probe returns as soon as its output arrives. Let
        # foreground helpers finish and give the PTY back to the shell
        # before SIGWINCH goes to the foreground process group.
        self.pump(0.25)
        self.rows, self.cols = rows, cols
        termios.tcsetwinsize(self.fd, (rows, cols))
        self.screen.resize(rows, cols)
        self.pump(0.6)

    # -- the probes

    def ready(self, label: str, timeout: float = 15.0) -> bool:
        n = self.next_id()
        found = self.run(f'echo "RDY$(({n}))=$((6*7))"', rf"RDY{n}=42", timeout)
        tail = [line.strip() for line in self.screen_text().splitlines() if line.strip()][-3:]
        self.check(f"responsive:{label}", bool(found), "shell answered" if found else
                   f"no answer to a probe within {timeout:.0f}s; screen ends with: " + " / ".join(tail))
        return bool(found)

    def probe_value(self, name: str, command: str, pattern: str, expect=None,
                    severity: str = "fail", timeout: float = 10.0) -> re.Match | None:
        match = self.run(command, pattern, timeout)
        if match is None:
            self.check(name, False, f"no output matching /{pattern}/ within {timeout:.0f}s "
                       f"(typed: {command})", severity)
        elif expect is not None:
            observed = match.group(1) if match.groups() else match.group(0)
            ok = expect(observed) if callable(expect) else observed == expect
            shown = getattr(expect, "__doc__", None) if callable(expect) else repr(expect)
            self.check(name, ok, f"expected {shown}, observed {observed!r}", severity)
        else:
            self.check(name, True, "ok", severity)
        if match:
            self.seen.append(match.group(0))
        return match

    def run_probes(self) -> int | None:
        case, zsh = self.case, self.case.shell == "zsh"
        n = self.next_id()
        if zsh:
            ident = f'echo "ID$(({n}))=[$$|zsh|${{options[login]}}|${{options[interactive]}}]"'
        else:
            ident = (f'echo "ID$(({n}))=[$$|bash|$(shopt -q login_shell && echo on || echo off)|'
                     f'$([[ $- == *i* ]] && echo on || echo off)]"')
        match = self.probe_value("shell identity", ident, rf"ID{n}=\[(\d+)\|(\w+)\|(\w+)\|(\w+)\]")
        pid = None
        if match:
            pid = int(match.group(1))
            self.check("shell kind", match.group(2) == case.shell,
                       f"expected {case.shell}, observed {match.group(2)}")
            self.check("login shell", (match.group(3) == "on") == case.login,
                       f"expected login={case.login}, observed {match.group(3)}")
            self.check("interactive shell", match.group(4) == "on", f"observed {match.group(4)}")

        self.probe_value("rc function", "labfn", r"labfn-41\b")
        self.probe_value("rc alias", "labalias", r"labalias-42\b")
        self.probe_value("rc PATH entry", "labbin", r"labbin-42\b")
        n = self.next_id()
        self.probe_value("rc export", f'echo "ENV$(({n}))=[$LAB_PROFILE]"', rf"ENV{n}=\[(\w*)\]", case.shell)
        if zsh:
            n = self.next_id()
            self.probe_value("global alias", f"echo labglobal{n} LABG", rf"LABGLOBAL{n}\b")
        n = self.next_id()
        term = case.inner_term
        self.probe_value("TERM inside", f'echo "TERM$(({n}))=[$TERM]"', rf"TERM{n}=\[([^\]]*)\]",
                         term if term else None, severity="fail" if term else "info")
        n = self.next_id()
        self.probe_value("exit status", f'false; echo "RC$(({n}))=[$?]"', rf"RC{n}=\[(\d+)\]", "1")
        n = self.next_id()
        self.probe_value("quoting", f"printf '%s|' q{n} 'a b' \"c'd\"; echo",
                         rf"(q{n}\|a b\|c'd\|)", f"q{n}|a b|c'd|")
        n = self.next_id()
        if zsh:
            self.probe_value("user precmd/preexec hooks",
                             f'echo "HOOK$(({n}))=[${{LAB_PRECMD_COUNT:-0}}|${{LAB_PREEXEC_LAST:+set}}]"',
                             rf"HOOK{n}=\[([^\]]*)\]", hooks_ok)
        else:
            self.probe_value("user PROMPT_COMMAND and EXIT trap",
                             f'echo "HOOK$(({n}))=[${{LAB_PC_COUNT:-0}}|$(trap -p EXIT | grep -c lab_log)]"',
                             rf"HOOK{n}=\[([^\]]*)\]", bash_hooks_ok)
        if case.env.get("LAB_HEAVY"):
            n = self.next_id()
            if zsh:
                cmd = (f'echo "HEAVY$(({n}))=[$(bindkey -lL main | grep -c viins)|'
                       f'${{widgets[lab-widget]:+w}}|${{LAB_ZLE_INIT:-0}}]"')
                expect = "1|w|1"
            else:
                cmd = (f'echo "HEAVY$(({n}))=[$(shopt -oq vi && echo vi)|'
                       f'$(trap -p DEBUG | grep -c LAB_DEBUG)|${{LAB_PC2_COUNT:-0}}]"')
                expect = heavy_bash_ok
            # zdeck replaces the line editor, so editor-level settings are a warning.
            self.probe_value("editor customizations (vi keymap, widgets, DEBUG trap)", cmd,
                             rf"HEAVY{n}=\[([^\]]*)\]", expect, severity="warn")
        if case.frameworks:
            self.probe_value("frameworks active", "lab_fw_status", r"FW=\[(ok:[^ \]]* missing:[^\]]*)\]",
                             fw_expect(case.frameworks), timeout=20)
        if case.ssh:
            n = self.next_id()
            self.probe_value("SSH environment", f'echo "SSH$(({n}))=[${{SSH_CONNECTION%% *}}|${{SSH_TTY:+tty}}]"',
                             rf"SSH{n}=\[([^\]]*)\]", "192.0.2.10|tty")
        n = self.next_id()
        match = self.run(f'echo "ENVK$(({n}))=[$(env | cut -d= -f1 | grep -E \'^[A-Za-z_][A-Za-z0-9_]*$\' '
                         f'| sort | tr \'\\n\' \' \')]"', rf"ENVK{n}=\[([^\]]*)\]")
        if match:
            launched = set(self.environment("x")) | {"PWD", "OLDPWD", "SHLVL", "_"}
            added = sorted(set(match.group(1).split()) - launched)
            self.checks.append(Check("variables added to the shell", "info", " ".join(added) or "none"))

        self.size_probe("size at start", self.rows, self.cols)
        self.interrupt_probes()
        self.scrollback_probe()
        self.pager_probe()
        for rows, cols in [*RESIZES, case.size]:
            self.resize(rows, cols)
            self.size_probe(f"size after resize to {rows}x{cols}", rows, cols)
        return pid

    def size_probe(self, name: str, rows: int, cols: int):
        n = self.next_id()
        match = self.run(f'echo "SIZE$(({n}))=[$(stty size)|$COLUMNS]"', rf"SIZE{n}=\[(\d+) (\d+)\|(\d*)\]")
        if not match:
            self.check(name, False, "no answer to stty size")
            return
        got = (int(match.group(1)), int(match.group(2)))
        self.check(name + " (tty)", got == (rows, cols), f"expected {rows} {cols}, observed {got[0]} {got[1]}")
        self.check(name + " ($COLUMNS)", match.group(3) == str(cols),
                   f"expected {cols}, observed {match.group(3) or 'unset'}")

    def interrupt_probes(self):
        n = self.next_id()
        start = len(self.raw)
        self.send(f'echo "abandoned-$((1+{n}))"')
        self.pump(0.4)
        self.send(b"\x03")
        self.pump(0.4)
        if self.ready("after Ctrl-C on a typed line"):
            ran = re.search(rf"abandoned-{n + 1}\b", self.stripped(start))
            self.check("Ctrl-C discards the typed line", not ran,
                       "the line ran anyway" if ran else "line discarded")
        self.send("sleep 30\r")
        self.pump(1.0)
        self.send(b"\x03")
        self.pump(0.3)
        self.ready("after Ctrl-C on a running command", timeout=8.0)

    def scrollback_probe(self):
        """Earlier command output must still be on screen or in scrollback, in order."""
        if self.case.wrapper == "zellij":
            self.checks.append(Check("scrollback keeps earlier output", "skip",
                                     "Zellij keeps scrollback internally; the outer screen is not comparable"))
            return
        text = self.wrapper_text() if self.case.wrapper == "tmux" else self.screen_text()
        position, lost = 0, []
        for token in self.seen:
            found = text.find(token, position)
            if found < 0:
                lost.append(token)
            else:
                position = found + len(token)
        self.check("scrollback keeps earlier output", not lost,
                   f"{len(self.seen)} outputs in order" if not lost
                   else "missing or out of order: " + ", ".join(lost[:6]))

    def pager_probe(self):
        if self.case.term in ("dumb", "lab-unknown-term") or (
                self.case.term == "xterm-kitty" and not has_terminfo("xterm-kitty")):
            self.checks.append(Check("full-screen pager", "skip",
                                     f"less needs terminfo cursor movement; TERM={self.case.term} has none"))
            return
        if not shutil.which("less", path=self.lab.path_value):
            self.checks.append(Check("full-screen pager", "skip", "less not on the lab PATH"))
            return
        start = len(self.raw)
        self.send('less "$HOME/.lab/pager.txt"\r')
        shown = self.wait_for(r"PAGER-TOP", start, 10.0)
        self.check("full-screen pager opens", bool(shown), "less drew the file" if shown else "less never drew")
        self.send("q")
        self.pump(0.4)
        self.ready("after quitting less")

    def finish(self) -> None:
        if self.proc is None or self.proc.poll() is not None:
            return
        start = len(self.raw)
        self.send("exit\r")
        end = time.monotonic() + 10
        while time.monotonic() < end and self.proc.poll() is None:
            if not self.pump(0.2):
                break
        try:
            self.exit_code = self.proc.wait(timeout=max(0.1, end - time.monotonic()))
        except subprocess.TimeoutExpired:
            self.exit_code = None
        tail = self.stripped(start)[-400:].strip().replace("\n", " | ")
        self.check("exits on `exit`", self.exit_code is not None,
                   f"exit code {self.exit_code}" if self.exit_code is not None
                   else f"still running 10s after `exit`; last output: {tail!r}")
        if self.exit_code is not None:
            self.check("exit code", self.exit_code == 0, f"expected 0, observed {self.exit_code}")

    def teardown(self):
        if self.case.wrapper == "tmux" and self.socket.exists():
            subprocess.run([self.lab.tools["tmux"], "-S", str(self.socket), "kill-server"],
                           capture_output=True, timeout=5)
        if self.proc is not None and self.proc.poll() is None:
            for sig in (signal.SIGHUP, signal.SIGKILL):
                try:
                    os.killpg(self.proc.pid, sig)
                except ProcessLookupError:
                    break
                try:
                    self.proc.wait(timeout=3)
                    break
                except subprocess.TimeoutExpired:
                    continue
        if self.fd >= 0:
            # Drain what is left so the transcript is complete.
            try:
                while select.select([self.fd], [], [], 0.05)[0]:
                    data = os.read(self.fd, 65536)
                    if not data:
                        break
                    self.raw += data
                    self.stream.feed(data)
            except OSError:
                pass
            os.close(self.fd)
            self.fd = -1
        time.sleep(0.3)
        orphans = find_processes(self.token)
        for pid, _ in orphans:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        self.check("no processes left behind", not orphans,
                   "none" if not orphans else "killed: " + ", ".join(f"{p} {c}" for p, c in orphans))


def hooks_ok(value: str) -> bool:
    """precmd ran (count > 0) and preexec saw the last command (set)"""
    count, _, seen = value.partition("|")
    return count.isdigit() and int(count) > 0 and seen == "set"


def bash_hooks_ok(value: str) -> bool:
    """PROMPT_COMMAND ran (count > 0) and the user's EXIT trap is still installed (1)"""
    count, _, trap = value.partition("|")
    return count.isdigit() and int(count) > 0 and trap == "1"


def heavy_bash_ok(value: str) -> bool:
    """vi mode on, user DEBUG trap installed, PROMPT_COMMAND array entry ran: vi|1|>0"""
    parts = value.split("|")
    return len(parts) == 3 and parts[0] == "vi" and parts[1] == "1" and parts[2].isdigit() and int(parts[2]) > 0


def fw_expect(frameworks: tuple[str, ...]):
    def check(value: str) -> bool:
        ok, _, missing = value.partition(" missing:")
        return set(ok.removeprefix("ok:").split(",")) == set(frameworks) and not missing
    check.__doc__ = f"ok:{','.join(frameworks)} missing:(none)"
    return check


def has_terminfo(term: str) -> bool:
    return subprocess.run(["infocmp", term], capture_output=True).returncode == 0 \
        if shutil.which("infocmp") else False


def find_processes(token: str) -> list[tuple[int, str]]:
    needle = f"LAB_RUN_TOKEN={token}".encode() + b"\0"
    found = []
    for entry in Path("/proc").iterdir() if Path("/proc").is_dir() else []:
        if not entry.name.isdigit():
            continue
        try:
            if needle in (entry / "environ").read_bytes() + b"\0":
                found.append((int(entry.name), (entry / "comm").read_text().strip()))
        except OSError:
            continue
    return found


# --------------------------------------------------------------------------- analysis


def mode_checks(raw: bytes) -> list[Check]:
    """Terminal modes the outer terminal is left in after the session ends."""
    state: dict[int, str] = {}
    for match in re.finditer(rb"\x1b\[\?([0-9;]+)([hl])", raw):
        for param in match.group(1).split(b";"):
            if param.isdigit():
                state[int(param)] = match.group(2).decode()
    checks = []
    names = {1049: "alternate screen (1049)", 1047: "alternate screen (1047)", 47: "alternate screen (47)",
             2004: "bracketed paste (2004)", 1000: "mouse (1000)", 1002: "mouse (1002)",
             1003: "mouse (1003)", 1006: "SGR mouse (1006)", 1004: "focus events (1004)",
             2026: "synchronized output (2026)", 1: "application cursor keys (1)"}
    for mode, label in names.items():
        if mode in state:
            checks.append(Check(f"terminal restored: {label}", "pass" if state[mode] == "l" else "fail",
                                f"last set {'on' if state[mode] == 'h' else 'off'}"))
    if 25 in state:
        checks.append(Check("terminal restored: cursor visible", "pass" if state[25] == "h" else "fail",
                            f"last set {'visible' if state[25] == 'h' else 'hidden'}"))
    pushes = len(re.findall(rb"\x1b\[>[0-9]*u", raw))
    pops = len(re.findall(rb"\x1b\[<[0-9]*u", raw))
    if pushes:
        checks.append(Check("terminal restored: kitty keyboard flags", "pass" if pops >= pushes else "fail",
                            f"{pushes} pushed, {pops} popped"))
    other = re.findall(rb"\x1b\[>4(?:;([0-9]+))?m", raw)
    if other:
        last = other[-1].decode() or "0"
        checks.append(Check("terminal restored: modifyOtherKeys", "pass" if last == "0" else "fail",
                            f"last set to {last}"))
    return checks


def color_check(raw: bytes) -> Check:
    hits = []
    for match in re.finditer(rb"\x1b\[([0-9;:]*)m", raw):
        params = [int(p) for p in re.split(rb"[;:]", match.group(1)) if p.isdigit()]
        if any(p in COLOR_SGR for p in params):
            hits.append(match.group(0))
    sample = ", ".join(sorted({repr(h)[2:-1] for h in hits})[:6])
    return Check("NO_COLOR: no color escape codes", "fail" if hits else "pass",
                 f"{len(hits)} color sequences, e.g. {sample}" if hits else "monochrome")


def error_check(text: str) -> Check:
    lines = sorted({line.strip() for line in text.splitlines() if ERROR_PATTERNS.search(line)})
    return Check("no error output", "fail" if lines else "pass",
                 " | ".join(lines[:8]) + (f" (+{len(lines) - 8} more)" if len(lines) > 8 else "") or "clean")


def startup_checks(log: str, pid: int | None, case: Case) -> list[Check]:
    entries = [line.split(" pid=") for line in log.splitlines() if " pid=" in line]
    if pid is None:
        return [Check("startup files", "fail", "shell PID unknown; startup.log: " + log.replace("\n", "; "))]
    mine = [name for name, rest in entries if rest.split()[0] == str(pid)]
    others = [f"{name}@{rest.split()[0]}" for name, rest in entries if rest.split()[0] != str(pid)]
    exit_names = set(exit_hooks(case.shell, True))
    start = [name for name in mine if name not in exit_names]
    leaving = [name for name in mine if name in exit_names]
    checks = [Check("startup files read in order", "pass" if tuple(start) == case.expect_startup else "fail",
                    f"expected {', '.join(case.expect_startup)}; observed {', '.join(start) or 'none'}")]
    missing = set(case.expect_exit) - set(leaving)
    checks.append(Check("exit hooks and logout files ran", "fail" if missing else "pass",
                        f"expected {', '.join(case.expect_exit)}; observed {', '.join(leaving) or 'none'}"))
    checks.append(Check("startup files read by other shell processes", "info", ", ".join(others) or "none"))
    return checks


# --------------------------------------------------------------------------- running


@dataclasses.dataclass
class Result:
    case: Case
    status: str
    seconds: float
    checks: list[Check]
    reason: str = ""
    artifacts: str = ""


def requirements(case: Case, lab: Lab) -> str:
    missing = []
    if case.shell not in lab.shells:
        missing.append(f"{case.shell} not on the lab PATH ({lab.path_value})")
    if case.wrapper and case.wrapper not in lab.tools:
        missing.append(f"{case.wrapper} not on the lab PATH ({lab.path_value})")
    if case.term not in ("dumb", "lab-unknown-term", "xterm-kitty") and not has_terminfo(case.term):
        missing.append(f"no terminfo entry for TERM={case.term}")
    absent = [n for n in case.frameworks if n not in lab.frameworks]
    if case.stack and len(case.frameworks) - len(absent) >= 2:
        absent = []
    for name in absent:
        missing.append(f"{name}: {lab.framework_missing.get(name, 'unknown framework')}")
    return "; ".join(missing)


def run_case(case: Case, lab: Lab) -> Result:
    began = time.monotonic()
    reason = requirements(case, lab)
    if reason:
        return Result(case, "skip", 0.0, [], reason)
    notes = []
    if case.stack:
        left_out = [n for n in case.frameworks if n not in lab.frameworks]
        if left_out:
            notes.append(Check("stack members not installed", "info", ", ".join(
                f"{n} ({lab.framework_missing.get(n, '?')})" for n in left_out)))
        case = dataclasses.replace(case, frameworks=tuple(n for n in case.frameworks if n in lab.frameworks))
    session = Session(lab, case)
    session.checks.extend(notes)
    pid, error = None, ""
    try:
        session.prepare_home()
        session.spawn()
        session.settle()
        if session.ready("first prompt", timeout=20.0):
            pid = session.run_probes()
            session.finish()
    except Timeout as exc:
        error = str(exc)
    except Exception as exc:  # noqa: BLE001 - report any harness problem as an error result
        error = f"{type(exc).__name__}: {exc}"
    finally:
        try:
            session.teardown()
        except Exception as exc:  # noqa: BLE001
            error = error or f"teardown: {type(exc).__name__}: {exc}"
    raw = bytes(session.raw)
    log = (session.home / ".lab" / "startup.log").read_text(errors="replace") \
        if (session.home / ".lab" / "startup.log").exists() else ""
    checks = session.checks
    if session.exit_code is not None:
        checks += startup_checks(log, pid, case)
        if not case.wrapper:
            checks += mode_checks(raw)
    elif pid is not None:
        checks += startup_checks(log, pid, case)[:1]
    if case.no_color:
        checks.append(color_check(raw))
    checks.append(error_check(session.stripped() + "\n" + session.wrapper_text()))

    folder = lab.out / "cases" / case.id
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "output.raw").write_bytes(raw)
    (folder / "transcript.txt").write_text(session.stripped())
    (folder / "screen.txt").write_text(session.screen_text() + "\n")
    (folder / "startup.log").write_text(log)
    (folder / "command.txt").write_text(" ".join(session.command()) + "\n")
    if not lab.keep:
        shutil.rmtree(session.home, ignore_errors=True)

    failed = any(c.status == "fail" for c in checks)
    status = "error" if error else "fail" if failed else "pass"
    return Result(case, status, time.monotonic() - began, checks, error, str(folder))


def doctor_reports(lab: Lab) -> dict[str, object]:
    reports = {}
    for shell in sorted(lab.shells):
        home = Path(tempfile.mkdtemp(prefix=f"doctor-{shell}-", dir=lab.work))
        for sub in (".config", ".cache", ".local/state", "run"):
            (home / sub).mkdir(parents=True, exist_ok=True)
        (home / "run").chmod(0o700)
        env = {"HOME": str(home), "PATH": lab.path_value, "TERM": "xterm-256color", "LANG": "C.UTF-8",
               "XDG_CONFIG_HOME": f"{home}/.config", "XDG_CACHE_HOME": f"{home}/.cache",
               "XDG_STATE_HOME": f"{home}/.local/state", "XDG_RUNTIME_DIR": f"{home}/run",
               "ZDECK_NO_SETUP": "1", "SHELL": lab.shells[shell]}
        try:
            out = subprocess.run([*lab.netns, str(lab.zdeck), "doctor", "--json", "--shell", lab.shells[shell]],
                                 capture_output=True, text=True, timeout=60, env=env, cwd=home)
            try:
                reports[shell] = json.loads(out.stdout)
            except json.JSONDecodeError:
                reports[shell] = {"exit": out.returncode, "stdout": out.stdout[-4000:], "stderr": out.stderr[-2000:]}
        except (OSError, subprocess.TimeoutExpired) as exc:
            reports[shell] = {"error": str(exc)}
        shutil.rmtree(home, ignore_errors=True)
    return reports


def write_reports(lab: Lab, results: list[Result], meta: dict) -> None:
    data = {**meta, "cases": [{
        "id": r.case.id, "group": r.case.group, "shell": r.case.shell, "summary": r.case.summary,
        "status": r.status, "seconds": round(r.seconds, 1), "reason": r.reason, "artifacts": r.artifacts,
        "control": r.case.control, "term": r.case.term, "wrapper": r.case.wrapper,
        "frameworks": list(r.case.frameworks),
        "checks": [dataclasses.asdict(c) for c in r.checks]} for r in results]}
    (lab.out / "report.json").write_text(json.dumps(data, indent=2) + "\n")

    counts = {s: sum(r.status == s for r in results) for s in ("pass", "fail", "error", "skip")}
    lines = ["# zdeck compatibility report", "",
             f"- zdeck: `{meta['zdeck']}` ({meta['zdeck_version']})",
             f"- started: {meta['started']} on {meta['platform']}",
             f"- network isolation: {meta['network_isolation']}",
             f"- lab PATH: `{meta['path']}`",
             f"- result: {counts['pass']} passed, {counts['fail']} failed, {counts['error']} errors, "
             f"{counts['skip']} skipped", "", "## Tools", ""]
    lines += [f"- {k}: {v}" for k, v in meta["tools"].items()]
    lines += ["", "## Cases", "", "| Case | Group | Status | Warnings | Notes |", "| --- | --- | --- | --- | --- |"]
    for r in results:
        warns = sum(c.status == "warn" for c in r.checks)
        bad = [c for c in r.checks if c.status == "fail"]
        note = r.reason or "; ".join(f"{c.name}: {c.detail}" for c in bad[:3])
        lines.append(f"| {r.case.id} | {r.case.group} | {r.status.upper()} | {warns or ''} | "
                     f"{note.replace('|', '/')} |")
    lines += ["", "## Failures and warnings", ""]
    for r in results:
        noted = [c for c in r.checks if c.status in ("fail", "warn")]
        if r.status == "error" or noted:
            lines.append(f"### {r.case.id} ({r.case.summary})")
            if r.reason and r.status == "error":
                lines.append(f"- harness error: {r.reason}")
            lines += [f"- {c.status.upper()} {c.name}: {c.detail}" for c in noted]
            lines += [f"- artifacts: `{r.artifacts}`", ""]
    lines += ["## zdeck doctor (isolated home)", ""]
    for shell, report in meta.get("doctor", {}).items():
        checks = report.get("checks", []) if isinstance(report, dict) else []
        flagged = [f"{c.get('name')}: {c.get('status')} ({c.get('detail')})" for c in checks
                   if c.get("status") != "ok"]
        if not checks:
            flagged = [json.dumps(report)[:300]]
        lines.append(f"- {shell}: " + ("; ".join(flagged) if flagged else "all checks ok"))
    if "doctor" not in meta:
        lines.append("- not run (--no-doctor)")
    lines += ["", "## Skips", ""]
    lines += [f"- {r.case.id}: {r.reason}" for r in results if r.status == "skip"] or ["- none"]
    (lab.out / "report.md").write_text("\n".join(lines) + "\n")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--zdeck", default=shutil.which("zdeck") or "", help="zdeck binary (default: zdeck on PATH)")
    parser.add_argument("--only", help="run cases whose id matches this regular expression")
    parser.add_argument("--skip", help="leave out cases whose id matches this regular expression")
    parser.add_argument("--list", action="store_true", help="print the case matrix and exit")
    parser.add_argument("-j", "--jobs", type=int, default=min(4, os.cpu_count() or 1))
    parser.add_argument("--out", type=Path, help="report folder (default: target/compatibility/<version>-<time>)")
    parser.add_argument("--timeout", type=float, default=150.0, help="seconds allowed per case")
    parser.add_argument("--extra-path", action="append", default=[], help="prepend a directory to the lab PATH")
    parser.add_argument("--framework-path", action="append", default=[], metavar="NAME=PATH",
                        help="use this file or checkout for a framework")
    parser.add_argument("--no-netns", action="store_true",
                        help="run without an empty network namespace (only where namespaces are unavailable)")
    parser.add_argument("--keep-homes", action="store_true", help="keep each case's temporary $HOME")
    parser.add_argument("--no-doctor", action="store_true", help="skip the zdeck doctor snapshot")
    opts = parser.parse_args()

    cases = build_cases()
    if opts.only:
        cases = [c for c in cases if re.search(opts.only, c.id)]
    if opts.skip:
        cases = [c for c in cases if not re.search(opts.skip, c.id)]
    if opts.list:
        for c in cases:
            print(f"{c.id:32} {c.group:12} {c.summary}")
        return 0
    if not cases:
        print("No cases match.", file=sys.stderr)
        return 2
    if not opts.zdeck or not os.access(opts.zdeck, os.X_OK):
        print(f"zdeck executable not found: {opts.zdeck or '(none on PATH)'}; pass --zdeck PATH", file=sys.stderr)
        return 2
    zdeck = Path(opts.zdeck).resolve()
    netns, why = network_isolation(opts.no_netns)
    if not netns and not opts.no_netns:
        print(f"Network isolation is unavailable: {why}. Re-run with --no-netns to accept that.",
              file=sys.stderr)
        return 2
    version = subprocess.run([str(zdeck), "--version"], capture_output=True, text=True,
                             timeout=10).stdout.strip() or "unknown"
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    out = (opts.out or ROOT / "target" / "compatibility" / f"{version.split()[-1]}-{stamp}").resolve()
    if out.exists() and any(out.iterdir()):
        print(f"Report folder is not empty: {out}", file=sys.stderr)
        return 2
    out.mkdir(parents=True, exist_ok=True)
    path = lab_path(zdeck, opts.extra_path)
    overrides = dict(item.split("=", 1) for item in opts.framework_path)
    frameworks, framework_missing = detect_frameworks(":".join(path), overrides)
    shells = {s: p for s in ("zsh", "bash") if (p := shutil.which(s, path=":".join(path)))}
    tools = {t: p for t in ("tmux", "zellij") if (p := shutil.which(t, path=":".join(path)))}
    work = Path(tempfile.mkdtemp(prefix="zdeck-compat-"))
    lab = Lab(zdeck, path, shells, netns, frameworks, framework_missing, tools, out, work,
              opts.keep_homes, opts.timeout, f"{os.getpid()}{stamp}")
    meta = {"zdeck": str(zdeck), "zdeck_version": version, "started": stamp,
            "platform": f"{platform.system()} {platform.release()} {platform.machine()}",
            "network_isolation": "empty user+network namespace" if netns else f"off ({why})",
            "path": lab.path_value, "tools": tool_versions(lab.path_value),
            "frameworks_found": frameworks, "frameworks_missing": framework_missing}

    print(f"zdeck compatibility lab: {version} at {zdeck}")
    print(f"{len(cases)} cases, {opts.jobs} at a time; network isolation: {meta['network_isolation']}")
    lock = threading.Lock()
    results: dict[str, Result] = {}

    def one(case: Case) -> Result:
        result = run_case(case, lab)
        with lock:
            results[case.id] = result
            bad = [c for c in result.checks if c.status == "fail"]
            warn = sum(c.status == "warn" for c in result.checks)
            detail = result.reason or "; ".join(f"{c.name}: {c.detail}" for c in bad[:2])
            extra = f" ({warn} warning{'s' * (warn != 1)})" if warn else ""
            print(f"{result.status.upper():5} {case.id:32} {result.seconds:5.1f}s{extra}"
                  + (f"  {detail}" if detail else ""), flush=True)
        return result

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, opts.jobs)) as pool:
            list(pool.map(one, cases))
        if not opts.no_doctor:
            meta["doctor"] = doctor_reports(lab)
    finally:
        if not opts.keep_homes:
            shutil.rmtree(work, ignore_errors=True)
    ordered = [results[c.id] for c in cases]
    write_reports(lab, ordered, meta)
    counts = {s: sum(r.status == s for r in ordered) for s in ("pass", "fail", "error", "skip")}
    print(f"\n{counts['pass']} passed, {counts['fail']} failed, {counts['error']} errors, "
          f"{counts['skip']} skipped")
    print(f"Report: {out / 'report.md'}")
    if opts.keep_homes:
        print(f"Kept homes: {work}")
    return 1 if counts["fail"] or counts["error"] else 0


if __name__ == "__main__":
    sys.exit(main())
