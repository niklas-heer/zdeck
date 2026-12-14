#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["pyte==0.8.2", "pillow==13.0.0"]
# ///
"""Record a real Zsh session in a disposable project. Run after mise run build."""

import errno
import os
import pty
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

import pyte
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
BIN = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release/zdeck"
COLS, ROWS = 72, 13
WIDTH, HEIGHT = 1200, 628
INK, MUTED, ACCENT = "#e7ecfa", "#9aa8c3", "#58e1c4"
SHELL = "#151927"
PALETTE = dict(default=INK, black="#171924", red="#ff819a", green=ACCENT,
               yellow="#f9c573", blue="#86adff", magenta="#cfacff",
               cyan="#72d8ff", white=INK, brown="#f9c573")
MAKEFILE = """## Check the Rust source
check:
	@rustc --error-format=short --emit=metadata src/main.rs
	@echo "Build passed"
## Compile a release build
build:
	@rustc -O src/main.rs
## Run the test suite
test:
	@rustc --test src/main.rs
## Remove generated files
clean:
	@rm -rf target
"""


def font(pattern, size):
    file = subprocess.check_output(["fc-match", "-f", "%{file}", pattern], text=True)
    return ImageFont.truetype(file, size)


MONO = font("JetBrainsMono Nerd Font", 24)
SYMBOLS = font(":charset=2718", 24)
BOLD = font("JetBrainsMono Nerd Font:style=Bold", 24)
DISPLAY = font("Liberation Sans:style=Bold", 39)
SMALL = font("JetBrainsMono Nerd Font:style=Bold", 19)


def color(code, default):
    if code == "default":
        return default
    # Lift dimmed UI text so the captions stay legible at README width.
    if code in {"565f89", "414868"}:
        return "#94a0c4"
    if len(code) == 6 and all(c in "0123456789abcdefABCDEF" for c in code):
        return "#" + code
    return PALETTE.get(code.removeprefix("bright"), default)


def paint(screen, step, title, keys):
    image = Image.new("RGB", (WIDTH, HEIGHT), "#0c101c")
    draw = ImageDraw.Draw(image)
    draw.text((40, 20), "zdeck", font=BOLD, fill=ACCENT)
    draw.text((144, 23), "/  PROJECT WORKFLOW", font=SMALL, fill=MUTED)
    for i in range(5):
        x = 932 + i * 47
        draw.rounded_rectangle((x, 34, x + 37, 39), radius=3,
                               fill=ACCENT if i < step else "#333c54")
    draw.text((38, 63), title, font=DISPLAY, fill=INK)
    x = WIDTH - 40
    for key in reversed(keys):
        w = int(SMALL.getlength(key)) + 32
        draw.rounded_rectangle((x-w, 63, x, 108), radius=10, fill="#223941", outline="#41635e")
        draw.text((x-w+16, 73), key, font=SMALL, fill=ACCENT)
        x -= w + 10
    draw.rounded_rectangle((35, 136, WIDTH-35, HEIGHT-32), radius=17,
                           fill=SHELL, outline="#34405c", width=2)
    for row in range(ROWS):
        for col in range(COLS):
            char = screen.buffer[row][col]
            x, y = 60 + col * 15, 157 + row * 32
            fg = color(char.fg, INK)
            bg = color(char.bg, SHELL)
            if char.reverse:
                fg, bg = bg, fg
            if bg != SHELL:
                draw.rectangle((x, y, x+14, y+31), fill=bg)
            if char.data.strip():
                face = SYMBOLS if char.data in "✘✗⌕" else BOLD if char.bold else MONO
                draw.text((x, y), char.data, font=face, fill=fg)
            if char.underscore:
                draw.line((x, y+29, x+14, y+29), fill=fg)
    if not screen.cursor.hidden:
        x, y = 60 + screen.cursor.x * 15, 157 + screen.cursor.y * 32
        draw.rectangle((x, y+3, x+2, y+28), fill=ACCENT)
    return image


def record(home):
    if not BIN.is_file() or not os.access(BIN, os.X_OK):
        raise SystemExit(f"Build zdeck with 'mise run build' first. Missing executable: {BIN}")
    project = home / "orbit"
    (project / "src").mkdir(parents=True)
    (home / ".config/zdeck").mkdir(parents=True)
    (home / ".config/zdeck/config.toml").write_text('shell = "zsh"\n')
    (project / "Makefile").write_text(MAKEFILE)
    (project / "src/main.rs").write_text('fn main() {\n    let _answer: u32 = "42";\n}\n')
    rustc = subprocess.check_output(["rustup", "which", "rustc"], text=True).strip()
    tools = home / "bin"
    tools.mkdir()
    for name in ("make", "zsh", "nvim", "git", "stty", "uname", "mkfifo", "rm", "mkdir", "cat", "chmod", "tty"):
        tool = shutil.which(name)
        if not tool:
            raise SystemExit(f"Install {name} to record the demo.")
        (tools / name).symlink_to(tool)
    (tools / "rustc").symlink_to(rustc)
    env = dict(HOME=str(home), SHELL=str(tools / "zsh"), PATH=str(tools), LANG="C.UTF-8", TERM="xterm-256color",
               COLORTERM="truecolor", EDITOR="nvim", ZDOTDIR=str(home))
    pid, fd = pty.fork()
    if pid == 0:
        try:
            termios.tcsetwinsize(0, (ROWS, COLS))
            os.chdir(project)
            os.execve(BIN, [str(BIN), "--theme", "tokyo-night"], env)
        except OSError as exc:
            os.write(2, f"Could not start zdeck: {exc}".encode())
        finally:
            os._exit(127)
    screen = pyte.Screen(COLS, ROWS)
    screen.write_process_input = lambda data: os.write(fd, data.encode())
    # pyte does not swap screen buffers on DECSET 1049. Route the editor
    # to its own buffer so its status line cannot bleed into the shell.
    primary = pyte.ByteStream(screen)
    alternate = None
    pending = b""

    def feed(data):
        nonlocal pending, alternate
        # pyte displays device-control strings as editor text (e.g. XTGETTCAP).
        pending += re.sub(rb"\x1bP[^\x1b]*\x1b\\", b"", data)
        while pending:
            marker = b"\x1b[?1049l" if alternate else b"\x1b[?1049h"
            stream = alternate[1] if alternate else primary
            if marker not in pending:
                # A terminal control may straddle two reads.
                split = max((i for i in range(1, len(marker)) if pending.endswith(marker[:i])), default=0)
                end = len(pending) - split
                stream.feed(pending[:end])
                pending = pending[end:]
                return
            before, pending = pending.split(marker, 1)
            stream.feed(before)
            if alternate:
                alternate = None
            else:
                editor = pyte.Screen(COLS, ROWS)
                editor.write_process_input = screen.write_process_input
                alternate = (editor, pyte.ByteStream(editor))
    frames, durations = [], []

    def snap(key, match, step, title, keys, duration):
        if key:
            os.write(fd, key)
        end = time.monotonic() + 8
        text = ""
        while time.monotonic() < end:
            if select.select([fd], [], [], 0.18)[0]:
                try:
                    data = os.read(fd, 65536)
                except OSError as exc:
                    if exc.errno != errno.EIO:
                        raise
                    data = b""
                if not data:
                    raise RuntimeError(f"zdeck stopped before {match!r}\n" + "\n".join(screen.display))
                feed(data)
                continue
            active = alternate[0] if alternate else screen
            text = "\n".join(active.display)
            if match in text:
                if not step:
                    return
                assert str(home) not in text and str(Path.home()) not in text
                frames.append(paint(active, step, title, keys))
                durations.append(duration)
                return
        raise RuntimeError(f"Missing {match!r}\n{text}")

    try:
        snap(b"", "Alt-T tasks", 0, "", [], 0)
        snap(b"\x1bt", "make test", 1, "What can I run in this project?", ["Alt-T"], 2600)
        snap(b"cl", "> cl", 2, "Check the recipe before running it", ["cl"], 160)
        snap(b"ean", "CAUTION", 2, "Check the recipe before running it", ["clean"], 2550)
        snap(b"\x15ch", "> ch", 2, "Inspect the build command", ["Ctrl-U", "ch"], 200)
        snap(b"eck", "> check", 2, "Inspect the build command", ["Ctrl-U", "check"], 1800)
        snap(b"\r", "Task X-Ray", 3, "Review the command at the prompt", ["Enter"], 2300)
        snap(b"\r", "Alt-O output", 3, "Run it and see what failed", ["Enter"], 2200)
        snap(b"\x1bOS", "Problems", 4, "Find the next step after a failure", ["F4"], 2200)
        snap(b"\r", "nvim +2", 4, "Jump to the line that failed", ["Enter"], 1700)
        snap(b"\r", "nvim +2 -- src/main.rs", 4, "Review the editor command", ["Enter"], 1450)
        snap(b"\r", "_answer:", 0, "", [], 0)
        snap(b':s/"42"/42/\r\x0c', "let _answer: u32 = 42;", 4, "Fix the type in Neovim", ["Edit"], 1750)
        snap(b":wq\r", "Alt-R retry", 4, "Return to the failed build", ["Save", "Quit"], 1350)
        assert 'u32 = 42;' in (project / "src/main.rs").read_text()
        snap(b"\x1br", "make check", 5, "Retry the same build", ["Alt-R"], 1500)
        snap(b"\r", "Build passed", 5, "Check the result", ["Enter"], 1850)
        snap(b"\x1bOScompare\r", "Compare runs", 5, "See what changed between runs", ["F4", "compare", "Enter"], 3200)
    finally:
        os.close(fd)
        try:
            os.kill(pid, signal.SIGHUP)
        except ProcessLookupError:
            pass
        os.waitpid(pid, 0)
    return frames, durations


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        # A stable suffix keeps the shortened history path legible.
        images, times = record(Path(work) / "sample-repos")
    images[0].save(ROOT / "docs/assets/demo.gif", save_all=True, append_images=images[1:],
                   duration=times, loop=0, optimize=True)
