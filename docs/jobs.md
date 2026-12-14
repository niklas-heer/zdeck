# Background jobs

Use a job for a command that takes a while, such as a build, a test run or a dev server. The prompt comes back right away. zdeck keeps the job's output, tells you when it ends, and can stop it safely.

```sh
zdeck jobs run -- cargo build --release
```

```text
started job 1: cargo build --release
  output: zdeck jobs logs --follow 1
  stop:   zdeck jobs stop 1
```

Put the program and its arguments after `--`. zdeck runs the program directly, without a shell. To use pipes, `&&` or redirects, run a shell yourself:

```sh
zdeck jobs run --name api -- sh -c 'npm run build && npm start'
```

## Commands

`JOB` is a job number, or the name you gave with `--name`. A name refers to the newest job with that name.

| Command | What it does |
| --- | --- |
| `zdeck jobs run [--name NAME] -- PROGRAM [ARGS...]` | Starts a job in the current directory. |
| `zdeck jobs` or `zdeck jobs list` | Lists jobs, newest first, with their state and run time. |
| `zdeck jobs logs [--tail N \| --all] JOB` | Prints the last 200 lines of output, or `N` lines, or all of it. |
| `zdeck jobs logs --follow JOB` | Prints new output as it arrives and returns when the job ends. |
| `zdeck jobs stop [--grace SECONDS] JOB` | Stops a running job. The default grace period is 5 seconds. |
| `zdeck jobs clear [JOB]` | Deletes one finished job, or all finished jobs, with their output. |

Names use up to 32 letters, digits, `.`, `_` or `-`, and can't be only digits.

## States

| State | Meaning |
| --- | --- |
| `starting` | zdeck is starting the program. |
| `running` | The program is running. |
| `exit N` | The program ended with exit code `N`. |
| `signal N` | A signal from outside zdeck ended the program. |
| `stopped` | `zdeck jobs stop` ended the program. |
| `failed` | The program could not start, for example because it doesn't exist. |
| `lost` | The process that watches the job was killed, for example by a reboot. zdeck no longer knows how the job ended. |

## In the prompt

When a job ends, the next prompt shows one notice, such as:

```text
job 1 finished · F4 jobs
```

The first visible, non-private session to reach a prompt claims the notice. Narrow layouts may omit it. Run `zdeck jobs` for results across directories. A job that fails to start shows its error right away and gets no notice.

F4 lists commands for the jobs you started in the current directory: follow or stop a running job, read the output of a finished job, run a finished job again, and clear a finished job. Like every F4 action, the command lands in the editor for you to check. zdeck doesn't run it until you press Enter.

## How jobs run

- **Detached from the terminal.** Each job runs in its own session and process group. Closing the terminal, exiting zdeck or pressing Ctrl-C at the prompt doesn't stop it.
- **No terminal input.** The program reads from `/dev/null`. A program that asks a question gets end of input instead of waiting forever. Run interactive programs in the foreground.
- **Same environment.** The program gets the environment and the current directory of the `zdeck jobs run` command.
- **Combined output.** Standard output and standard error go to one log, in the order the program wrote them.

### Stopping

`zdeck jobs stop` asks the job's supervisor (the small zdeck process that started the program and waits for it) to stop the program. The supervisor sends `SIGTERM` to the program's whole process group, so helper processes stop too. If the program is still running after the grace period, the supervisor sends `SIGKILL`.

zdeck never stops a job by a saved process ID. Process IDs are reused after a process ends, so a saved number could belong to an unrelated program later. Only the supervisor sends signals, and only while the program is still its unreaped child, so the process ID can't have been reused. If the supervisor is gone (state `lost`), `zdeck jobs stop` refuses. Use `ps` to find and stop the program yourself.

### Safe output

Logs keep the program's raw output. `zdeck jobs logs` and the notices never pass it to your terminal unfiltered. They remove escape sequences (colors, cursor moves, window titles, clipboard writes, hyperlinks), control characters, and invisible or bidirectional characters. A carriage return starts the line again, so a progress bar shows only its final state. Lines are cut after 4,096 characters.

## Privacy and storage

zdeck records only the commands you start with `zdeck jobs run`. It doesn't record anything else you type.

Jobs live in `$XDG_STATE_HOME/zdeck/jobs/`, or `~/.local/state/zdeck/jobs/` when `XDG_STATE_HOME` is unset. Each job has its own directory with:

- `job.json`: the program, its arguments, the directory, the start time and the name.
- `status.json`: the state, the program's process ID while it runs, and the exit code.
- `output.log` and `output.old.log`: the program's output.
- Small marker files for the supervisor lock, stop requests and notices.

The storage follows the same rules as zdeck's history:

- Directories are private (`0700`) and files are private (`0600`). zdeck removes extra permission bits it finds.
- zdeck refuses symlinks, files owned by another user, and files with more than one hard link.
- Output is limited to 1 MiB per job. When the log reaches 512 KiB, zdeck renames it to `output.old.log`, replacing the previous one, and starts a new log. The oldest output is lost first.
- zdeck keeps at most 32 jobs. Starting a new job deletes the oldest finished jobs to make room. If 32 jobs are still running, zdeck refuses to start another.
- Job numbers are never reused, so `zdeck jobs logs 3` can't show a newer, different job.

Arguments and output are stored as plain text, readable only by your user account. Don't pass passwords or tokens as arguments. Use environment variables or files instead; zdeck doesn't store the environment. When the arguments look like a secret, lists and notices hide them, and F4 doesn't offer to run the job again. Output can contain secrets too. Use `zdeck jobs clear` to delete finished jobs and their output, or delete the `jobs` directory.

## Limits

- Jobs need a Unix system (Linux, macOS or BSD).
- The arguments can hold at most 256 words and 16 KiB.
- When zdeck's supervisor is killed, the job shows as `lost`, and its program may still be running. zdeck can't tell how it ended.
- A program that starts helpers and exits leaves those helpers running. zdeck waits up to 2 seconds for their output, then finishes the job. `zdeck jobs stop` reaches helpers only while the main program is still running.
