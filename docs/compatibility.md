# Compatibility lab

The compatibility lab runs an installed or freshly built `zdeck` against realistic shell setups and reports what broke. Each case starts `zdeck` in a real pseudo-terminal (PTY), types real commands and checks what the shell reports back. It covers custom Bash and Zsh startup files, prompt and history frameworks, SSH-like environments, many `TERM` values, `NO_COLOR`, resizing, and sessions inside tmux and Zellij.

The lab never touches your own configuration. Every case gets a fresh temporary `$HOME`, a fixed `PATH` and an empty network namespace, and the lab deletes the home when the case ends.

## Run it

```sh
mise run compatibility                               # build and test zdeck
scripts/compatibility.py                              # zdeck from PATH
scripts/compatibility.py --zdeck target/release/zdeck # a local build
scripts/compatibility.py --list                       # print the case matrix
scripts/compatibility.py --only 'tmux|ssh' -j 2       # a subset, two at a time
```

The script runs with `uv`, which installs its one dependency, the [pyte](https://github.com/selectel/pyte) terminal emulator, into a cached environment. It does not build `zdeck`. The whole matrix of 74 cases takes about 90 seconds with the default four parallel jobs.

The exit code is 0 when every case passed or was skipped, 1 when a case failed or hit a harness error, and 2 for a usage problem such as a missing binary.

### Requirements

- Linux with unprivileged user namespaces, so `unshare --user --map-current-user --net` works. On other systems pass `--no-netns`. The lab then runs without network isolation and says so in the report.
- `zsh` and `bash` for the shell cases, and `less` and `infocmp` for the pager and terminal-type cases.
- Optional: `tmux`, `zellij`, and any of the frameworks listed under [Case groups](#case-groups). A missing tool turns its cases into skips with the exact path the lab looked at.

### Options

| Option | Effect |
| --- | --- |
| `--zdeck PATH` | Binary under test. Defaults to `zdeck` on `PATH`. |
| `--only REGEX`, `--skip REGEX` | Select cases by id. |
| `-j N`, `--jobs N` | Cases run at the same time (default 4). |
| `--out DIR` | Report folder. Defaults to `target/compatibility/<version>-<UTC time>`. |
| `--timeout SECONDS` | Time budget per case (default 150). A case that exceeds it is killed and reported as an error. |
| `--extra-path DIR` | Add a directory to the lab `PATH`, for example where a framework binary lives. |
| `--framework-path NAME=PATH` | Use a specific file or checkout for a script-based framework, such as `oh-my-zsh=$HOME/src/ohmyzsh`. The lab only reads it. |
| `--keep-homes` | Keep each case's temporary home for inspection. |
| `--no-doctor` | Skip the `zdeck doctor --json` snapshot. |
| `--no-netns` | Run without the empty network namespace. |

## What stays isolated

- `$HOME`, every `XDG_*` directory, `TMPDIR` and the tmux socket point into the case's temporary home. Startup files come from `scripts/compatibility/`.
- `PATH` contains the directory of the binary under test, `--extra-path` entries and the system directories (`/usr/local/bin`, `/usr/bin`, `/bin` and the `sbin` and Homebrew equivalents). It does not include `~/.local/bin`, mise shims or other per-user directories.
- Every session, including the tmux and Zellij servers, runs in a new user and network namespace with only a loopback interface that is down. Framework configs also turn off update checks and sync.
- SSH cases set `SSH_CONNECTION`, `SSH_CLIENT` and `SSH_TTY` the way `sshd` would, using the documentation address block 192.0.2.0/24. They never open a connection or log in anywhere.
- The lab tags every process it starts with a unique environment variable. After each case it looks for processes that still carry the tag, kills them and reports them as a failure.

## What a case checks

Each case runs the same sequence of probes. A probe types a command whose output contains a computed tag, such as `echo "TERM$((5))=[$TERM]"`, and waits for `TERM5=[...]`. The typed text never matches the expected output, so a probe passes only when the shell really ran the command.

| Check | Passes when |
| --- | --- |
| responsive | The shell answers a probe at the first prompt, after `Ctrl-C` and after quitting `less`. |
| shell identity | The session runs the expected shell, interactive, and a login shell exactly when the case asks for one. |
| rc function, alias, PATH entry, export | A function, an alias, a script in a `PATH` entry and an exported variable from the startup files all work. Zsh also checks a global alias. |
| startup files read in order | The interactive shell read its startup files in the order plain Zsh or Bash would. Lines from other shell processes are listed as information. |
| user hooks | Zsh `precmd`/`preexec` hooks ran. In Bash, the user's `PROMPT_COMMAND` ran and the user's `EXIT` trap is still installed. |
| TERM inside | The shell sees the expected `TERM`: the case's value, or `tmux-256color` inside tmux. |
| exit status, quoting | `$?` survives and a line with spaces and quotes reaches the shell unchanged. |
| Ctrl-C | `Ctrl-C` discards a typed line without running it and interrupts `sleep 30`. |
| scrollback keeps earlier output | Every earlier probe output is still on screen or in scrollback, in order. Inside tmux the lab reads tmux's own history. |
| full-screen pager | `less` opens and the prompt works after quitting it. |
| size after resize | `stty size` and `$COLUMNS` match the terminal at startup and after resizing to 12x50, 40x160 and back. |
| exits on `exit`, exit code | `exit` ends the session within 10 seconds with code 0. |
| exit hooks and logout files ran | `zshexit` hooks or the Bash `EXIT` trap ran, and `.zlogout` or `.bash_logout` ran for login shells. |
| terminal restored | After exit, the outer terminal is left with the alternate screen, bracketed paste, mouse reporting, synchronized output and application cursor keys off, the cursor visible, and kitty keyboard flags popped. Checked only outside multiplexers. |
| NO_COLOR | No escape sequence in the whole session sets a foreground or background color. |
| frameworks active | Every requested framework loaded and still works at the prompt. For zoxide the check also jumps to a directory. |
| no error output | The transcript contains no panic, `command not found`, unbound variable, parse error or framework load error. |
| no processes left behind | Nothing the case started is still running after cleanup. |

Some checks only produce information: the variables `zdeck` adds to the shell environment, and startup files read by helper shell processes.

The heavy profile also checks editor customizations: Zsh vi mode, a custom ZLE widget and `zle-line-init`, or Bash vi mode, a `DEBUG` trap and a `PROMPT_COMMAND` array. These count as warnings, because `zdeck` replaces the line editor on purpose. A warning shows up in the report but does not fail the run.

## Case groups

| Group | Cases |
| --- | --- |
| control | The plain shell with the same startup files and probes, without `zdeck`. If a control case fails, the fixture or the machine is the problem, not `zdeck`. |
| startup | Basic, login (`--login`), heavy (vi mode, widgets, traps, `stty`, output before the first prompt) and strict (`nounset` and `pipefail` at the end of the rc file) profiles. Shell choice from `$SHELL`. Zsh `ZDOTDIR` exported up front or set inside `~/.zshenv`. |
| environment | SSH login environment, `NO_COLOR=1`, the non-UTF-8 `C` locale, and 10x40 and 60x220 terminals. |
| terminal | `TERM` set to `xterm`, `screen-256color`, `tmux-256color`, `alacritty`, `foot`, `xterm-ghostty`, `xterm-kitty`, `linux`, `vt100`, `dumb` and a name with no terminfo entry. `xterm-kitty` without its terminfo entry is the usual state after SSH from kitty. |
| multiplexer | Zsh and Bash inside a real tmux and Zellij, a login shell, `NO_COLOR`, and the Zsh framework stack inside tmux. |
| framework | One case per framework, then a stack that loads several together the way real rc files do. Zsh: starship, oh-my-posh, atuin, zoxide, mise, fzf, zsh-autosuggestions, zsh-syntax-highlighting, zsh-autocomplete, oh-my-zsh and powerlevel10k. Bash: bash-completion, bash-preexec, starship, oh-my-posh, atuin (with bash-preexec), zoxide, mise and fzf. A stack runs with the installed members, if there are at least two, and lists the rest. |

Script-based frameworks are found in system locations such as `/usr/share/zsh/plugins` and Homebrew's `share` folder. The lab never loads them from your home directory unless you pass `--framework-path`.

## Reading a report

The run prints one line per case and writes these files to the report folder:

- `report.md`: tool versions, a table of all cases, every failure and warning with expected and observed values, a `zdeck doctor` summary and every skip with its reason.
- `report.json`: the same data, plus the full doctor output, for comparing two runs.
- `cases/<id>/`: `output.raw` (every byte `zdeck` wrote), `transcript.txt` (the same without escape sequences), `screen.txt` (the emulated screen and scrollback), `startup.log` (which startup file ran in which process) and `command.txt` (the exact command line).

A case has one of four results:

- **PASS**: every check passed. Warnings and information may still be listed.
- **FAIL**: at least one check failed. The line names the check, what it expected and what it saw.
- **ERROR**: the harness itself failed or the case ran past its time budget.
- **SKIP**: a requirement is missing. The reason names the binary, terminfo entry or file path that was not found.

To compare two versions, run the lab with each binary and diff the two `report.json` files, or compare the case tables in `report.md`.

## Fixture layout

```text
scripts/compatibility.py              the harness and the case matrix (build_cases)
scripts/compatibility/home-zsh/       ~/.zshenv, .zprofile, .zshrc, .zlogin, .zlogout
scripts/compatibility/home-zsh-zdotdir/  ~/.zshenv that moves the rest to ~/.config/zsh
scripts/compatibility/home-bash/      ~/.bashrc, .bash_profile, .bash_logout
scripts/compatibility/lab/            copied to ~/.lab in every case
  common.zsh, common.bash             the body of a realistic rc file and its LAB_* variants
  frameworks.zsh, frameworks.bash     framework loading and the lab_fw_status check
  bin/labbin                          a command found only through the rc PATH entry
  starship.toml, posh.omp.json, atuin/, tmux.conf, zellij/   offline tool configs
```

Every startup file appends a line with its name and process ID to `~/.lab/startup.log`. Variants are switched with environment variables that the case sets: `LAB_HEAVY`, `LAB_STRICT` and `LAB_FRAMEWORK`.

To add a case, append a `Case` to `build_cases()` in `scripts/compatibility.py`. Give it a unique id, a group and a short summary, then set only the fields that differ from the defaults, such as `env`, `term`, `wrapper` or `frameworks`. Add a matching `control-` case when the fixture changes, so a fixture mistake shows up as a control failure.

## Limits

- pyte does not emulate the alternate screen. The scrollback check therefore runs before `less` opens, and the alternate screen is checked through the escape sequences instead.
- The SSH cases reproduce the environment of an SSH login, not the network path. Latency and a real `sshd` are out of scope.
- The Zellij config uses options from Zellij 0.42 and later to turn off the startup tips and release notes. Older versions may reject them, which shows up as a failed first prompt with Zellij's error on screen.
- Terminal types change the `TERM` value and terminfo lookups. The emulator stays pyte, so features a real terminal answers differently, such as kitty keyboard queries, are not covered.

## What changed in 0.9

On Linux, the 0.6.0 baseline failed five cases. Login Bash skipped the logout file, including in the SSH environment. Zsh failed to start its editor with `TERM=dumb`, an unknown terminal name or a missing Kitty terminfo entry. Version 0.9 starts [a login Bash](bash.md#startup-files) and lets Zsh signal readiness even when it cannot draw a zero-width prompt.

The 0.9.0 release build passed all 74 cases with no skips on Linux x86-64. The run included tmux, Zellij 0.46.1, Oh My Zsh, Powerlevel10k and bash-preexec.

The heavy Zsh profile still reports a warning. zdeck supplies its own editor, so the shell’s vi keymap and `zle-line-init` widget do not control the prompt. Run `zdeck --native` to use the original editor.

## Typing during a workspace scan

Run `mise run bench-input` to measure the time between sending a key and seeing the updated filter in the PTY. The fixture has 2,000 packages. The Linux x86-64 release build measured a 95th percentile of 0.18 ms for Bash and 0.19 ms for Zsh over 30 keys per shell during discovery. Restricting the same test and its children to one logical CPU with `taskset -c 0 target/release/examples/task_input target/release/zdeck` gave 1.81 ms and 2.64 ms respectively. CPU affinity simulates contention on this laptop. Actual older hardware may differ.
