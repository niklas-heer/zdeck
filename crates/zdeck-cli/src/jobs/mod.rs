//! `zdeck jobs`: long-running commands that keep going after the prompt
//! returns, with bounded private logs and safe cancellation.
//!
//! Only commands started with `zdeck jobs run` are recorded. Nothing else
//! typed at the prompt is logged. See `docs/jobs.md` for the user guide and
//! [`store`] for the on-disk layout and its safety rules.

mod logs;
mod store;
mod supervisor;

use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use zdeck_core::ProjectTask;
use zdeck_core::output::{quote_literal_word, sensitive_script};

use store::{Job, Spec, State};

const USAGE: &str = "\
usage: zdeck jobs [list]
       zdeck jobs run [--name NAME] -- PROGRAM [ARGS...]
       zdeck jobs logs [--follow] [--tail N | --all] JOB
       zdeck jobs stop [--grace SECONDS] JOB
       zdeck jobs clear [JOB]

JOB is a job number or name. Jobs run in the background with input from
/dev/null; their output is kept privately, at most 1 MiB per job.
";
/// Hidden subcommand that runs a job; started by `jobs run` only.
const SUPERVISE: &str = "__supervise";
/// Most F4 actions offered from jobs.
const MAX_ACTIONS: usize = 12;
/// Lines shown by `jobs logs` without `--tail` or `--all`.
const DEFAULT_TAIL: usize = 200;
/// How long `jobs run` waits for the program to start.
const START_WAIT: Duration = Duration::from_secs(5);
/// Longest command shown in lists and notices, in characters.
const MAX_SHOWN_CHARS: usize = 80;

/// Runs `zdeck jobs ...`. `args` are the words after `jobs`.
///
/// # Errors
///
/// Returns a message for invalid usage or a failed operation.
pub fn run(args: &[String]) -> Result<(), String> {
    let mut words = args.iter().map(String::as_str);
    match words.next() {
        None | Some("list" | "ls") => {
            no_more(words)?;
            list()
        }
        Some("run") => start(args.get(1..).unwrap_or_default()),
        Some("logs" | "log") => logs_command(words),
        Some("stop") => stop(words),
        Some("clear") => clear(words),
        Some("help" | "--help" | "-h") => write(USAGE),
        Some(SUPERVISE) => {
            let id = words.next().ok_or("missing job id")?;
            no_more(words)?;
            supervisor::supervise(id)
        }
        Some(other) => Err(format!(
            "unknown jobs command {}; use run, list, logs, stop or clear",
            shown_word(other)
        )),
    }
}

/// Editable F4 commands for jobs started in `cwd`, newest first. Nothing is
/// run; each command is placed in the editor for review. Errors yield none.
#[must_use]
pub fn actions(cwd: &str) -> Vec<ProjectTask> {
    let Ok(root) = store::root() else {
        return Vec::new();
    };
    let physical = Path::new(cwd)
        .canonicalize()
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok());
    let jobs: Vec<Job> = store::load_all(&root)
        .into_iter()
        .filter(|job| job.spec.cwd == cwd || physical.as_deref() == Some(job.spec.cwd.as_str()))
        .collect();
    actions_for(&jobs, store::now_secs())
}

fn actions_for(jobs: &[Job], now: u64) -> Vec<ProjectTask> {
    let mut tasks: Vec<ProjectTask> = Vec::new();
    let mut push = |badge: String, command: String, description: String| {
        if tasks.len() < MAX_ACTIONS && !tasks.iter().any(|task| task.command == command) {
            tasks.push(ProjectTask {
                workspace: Some(badge),
                command,
                preview: None,
                description: Some(description),
            });
        }
    };
    for job in jobs {
        let id = job.spec.id;
        let badge = format!("job {id}");
        let what = shown_command(&job.spec);
        let state = state_text(&job.state, now);
        if job.state.is_final() {
            push(
                badge.clone(),
                format!("zdeck jobs logs {id}"),
                format!("{state} · {what}"),
            );
            if let Some(again) = rerun_command(&job.spec) {
                push(badge.clone(), again, format!("run again · {what}"));
            }
            push(
                badge,
                format!("zdeck jobs clear {id}"),
                "remove this job and its output".to_owned(),
            );
        } else {
            push(
                badge.clone(),
                format!("zdeck jobs logs --follow {id}"),
                format!("{state} · {what}"),
            );
            push(
                badge,
                format!("zdeck jobs stop {id}"),
                format!("stop · {what}"),
            );
        }
    }
    tasks
}

/// A one-line notice for jobs that ended since the last notice, consumed
/// once across all zdeck sessions. Never blocks: it reads a few small files
/// and takes no lock. `cwd` names jobs from other directories.
#[must_use]
pub fn notice(cwd: &str) -> Option<String> {
    let root = store::root().ok()?;
    let root_fd = store::open_root(&root, false).ok().flatten()?;
    let mut ids = store::existing_ids(&root_fd);
    ids.sort_unstable();
    let mut ended = Vec::new();
    for id in ids {
        let Ok(Some(job_fd)) = store::open_job(&root, id) else {
            continue;
        };
        if store::is_notified(&job_fd) {
            continue;
        }
        let state = store::state(&job_fd);
        if !state.is_final() {
            continue;
        }
        let Ok(spec) = store::read_spec(&job_fd) else {
            continue;
        };
        if store::claim_notice(&job_fd) {
            ended.push(Job { spec, state });
        }
    }
    notice_text(&ended, cwd)
}

fn notice_text(ended: &[Job], cwd: &str) -> Option<String> {
    match ended {
        [] => None,
        [job] => {
            let id = job.spec.id;
            let verb = if job.state.is_failure() {
                "failed"
            } else {
                "finished"
            };
            let hint = if job.spec.cwd == cwd {
                "F4 jobs"
            } else {
                "zdeck jobs"
            };
            Some(format!("job {id} {verb} · {hint}"))
        }
        many => {
            let failed = many.iter().filter(|job| job.state.is_failure()).count();
            let failed = if failed == 0 {
                String::new()
            } else {
                format!(", {failed} failed")
            };
            Some(format!("{} jobs ended{failed} · zdeck jobs", many.len()))
        }
    }
}

// ---------------------------------------------------------------------------
// Subcommands
// ---------------------------------------------------------------------------

fn list() -> Result<(), String> {
    let root = store::root()?;
    let jobs = store::load_all(&root);
    if jobs.is_empty() {
        return write("no jobs; start one with zdeck jobs run -- PROGRAM [ARGS...]\n");
    }
    let here = std::env::current_dir()
        .ok()
        .and_then(|dir| dir.into_os_string().into_string().ok());
    let now = store::now_secs();
    let mut out = String::new();
    for job in &jobs {
        let name = job
            .spec
            .name
            .as_ref()
            .map_or_else(String::new, |name| format!(" [{name}]"));
        let place = if here.as_deref() == Some(job.spec.cwd.as_str()) {
            String::new()
        } else {
            format!("  in {}", clip(&job.spec.cwd, 60))
        };
        let _ = writeln!(
            out,
            "{:>4}  {:<24} {}{name}{place}",
            job.spec.id,
            state_text(&job.state, now),
            shown_command(&job.spec),
        );
    }
    write(&out)
}

fn start(words: &[String]) -> Result<(), String> {
    let mut label = None;
    let mut rest = words;
    loop {
        match rest.split_first() {
            Some((flag, tail)) if flag == "--name" => {
                let (value, tail) = tail.split_first().ok_or("--name needs a value")?;
                store::check_name(value)?;
                label = Some(value.clone());
                rest = tail;
            }
            Some((flag, tail)) if flag == "--" => {
                rest = tail;
                break;
            }
            Some((flag, _)) if flag.starts_with('-') => {
                return Err(format!(
                    "unknown option {}; put the program after --",
                    shown_word(flag)
                ));
            }
            _ => break,
        }
    }
    let argv = rest.to_vec();
    store::check_argv(&argv)?;
    let cwd = std::env::current_dir()
        .map_err(|err| format!("cannot read the current directory: {err}"))?
        .into_os_string()
        .into_string()
        .map_err(|_| "the current directory isn't valid UTF-8".to_owned())?;
    let exe = std::env::current_exe().map_err(|err| format!("cannot locate zdeck: {err}"))?;

    let root = store::root()?;
    let root_fd = store::open_root(&root, true)
        .map_err(|err| format!("cannot open job state: {err}"))?
        .ok_or("cannot open job state")?;
    let guard = store::lock(&root_fd).map_err(|err| err.to_string())?;
    store::make_room(&root_fd, &root)?;
    let id = store::next_id(&root_fd).map_err(|err| format!("cannot allocate a job: {err}"))?;
    let spec = Spec {
        id,
        name: label,
        argv,
        cwd,
        created: store::now_secs(),
    };
    spec.validate()?;
    let job_fd = store::create(&root, &spec).map_err(|err| format!("cannot save job: {err}"))?;
    // Lock alive.lock before the supervisor exists and hand the open file to
    // it as standard input, so there is no moment where the job looks lost.
    let alive = crate::history_store::open_file(
        &job_fd,
        store::ALIVE,
        rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CREATE,
    )
    .ok()
    .flatten()
    .filter(|file| file.try_lock().is_ok());
    let Some(alive) = alive else {
        drop(store::remove_job(&root_fd, &root, id));
        return Err("cannot lock the new job".into());
    };
    drop(guard);

    let spawned = Command::new(exe)
        .args(["jobs", SUPERVISE, &id.to_string()])
        .current_dir("/")
        .stdin(Stdio::from(alive))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut supervisor = match spawned {
        Ok(child) => child,
        Err(err) => {
            if let Ok(_guard) = store::lock(&root_fd) {
                drop(store::remove_job(&root_fd, &root, id));
            }
            return Err(format!("cannot start the job supervisor: {err}"));
        }
    };

    let what = shown_command(&spec);
    await_start(&job_fd, id, &what, &mut supervisor)?;
    write(&format!(
        "started job {id}: {what}\n  output: zdeck jobs logs --follow {id}\n  stop:   zdeck jobs stop {id}\n"
    ))
}

/// Waits until the supervisor started the program or gave up. A start that
/// takes longer than [`START_WAIT`] is reported as started.
fn await_start(
    job_fd: &std::os::fd::OwnedFd,
    id: u64,
    what: &str,
    supervisor: &mut std::process::Child,
) -> Result<(), String> {
    let deadline = Instant::now().checked_add(START_WAIT);
    loop {
        match store::state(job_fd) {
            State::Starting => {}
            State::Failed { error } => {
                // Reported here, so the prompt doesn't announce it again.
                store::claim_notice(job_fd);
                return Err(format!("job {id} failed to start: {error}"));
            }
            State::Lost => {
                store::claim_notice(job_fd);
                // Reap the supervisor so it doesn't linger as a zombie.
                drop(supervisor.try_wait());
                return Err(format!(
                    "job {id}: the supervisor exited before starting {what}"
                ));
            }
            _ => break,
        }
        if deadline.is_none_or(|end| Instant::now() >= end) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn logs_command<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut follow = false;
    let mut tail = Some(DEFAULT_TAIL);
    let mut target = None;
    while let Some(word) = words.next() {
        match word {
            "-f" | "--follow" => follow = true,
            "--all" => tail = None,
            "-n" | "--tail" => {
                let value = words.next().ok_or("--tail needs a number")?;
                tail = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| "--tail needs a number".to_owned())?,
                );
            }
            _ if target.is_none() && !word.starts_with('-') => target = Some(word),
            _ => return Err(format!("unexpected {}", shown_word(word))),
        }
    }
    let root = store::root()?;
    let id = resolve(&root, target.ok_or("which job? use zdeck jobs logs JOB")?)?;
    logs::show(&root, id, tail, follow)
}

fn stop<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut grace = store::DEFAULT_GRACE_SECS;
    let mut target = None;
    while let Some(word) = words.next() {
        match word {
            "--grace" => {
                let value = words.next().ok_or("--grace needs seconds")?;
                grace = value
                    .parse::<u64>()
                    .ok()
                    .filter(|secs| *secs <= store::MAX_GRACE_SECS)
                    .ok_or_else(|| {
                        format!("--grace takes 0 to {} seconds", store::MAX_GRACE_SECS)
                    })?;
            }
            _ if target.is_none() && !word.starts_with('-') => target = Some(word),
            _ => return Err(format!("unexpected {}", shown_word(word))),
        }
    }
    let root = store::root()?;
    let id = resolve(&root, target.ok_or("which job? use zdeck jobs stop JOB")?)?;
    let job_fd = store::open_job(&root, id)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("no job {id}"))?;
    match store::state(&job_fd) {
        State::Lost => {
            return Err(format!(
                "job {id} lost its supervisor; zdeck won't signal a process it no longer tracks"
            ));
        }
        state if state.is_final() => {
            return write(&format!("job {id} already ended\n"));
        }
        _ => {}
    }
    store::request_stop(&job_fd, grace).map_err(|err| format!("cannot stop job {id}: {err}"))?;
    let deadline = Instant::now().checked_add(Duration::from_secs(grace.saturating_add(3)));
    loop {
        if store::state(&job_fd).is_final() {
            return write(&format!("stopped job {id}\n"));
        }
        if deadline.is_none_or(|end| Instant::now() >= end) {
            return write(&format!(
                "asked job {id} to stop; it is still shutting down\n"
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn clear<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let target = words.next();
    no_more(words)?;
    let root = store::root()?;
    let Some(root_fd) = store::open_root(&root, false).map_err(|err| err.to_string())? else {
        return write("no finished jobs\n");
    };
    let _guard = store::lock(&root_fd).map_err(|err| err.to_string())?;
    let ids = match target {
        Some(target) => {
            let id = resolve(&root, target)?;
            let final_ = store::open_job(&root, id)
                .ok()
                .flatten()
                .is_none_or(|fd| store::state(&fd).is_final());
            if !final_ {
                return Err(format!("job {id} is still running; stop it first"));
            }
            vec![id]
        }
        None => store::existing_ids(&root_fd)
            .into_iter()
            .filter(|id| {
                store::open_job(&root, *id)
                    .ok()
                    .flatten()
                    .is_none_or(|fd| store::state(&fd).is_final())
            })
            .collect(),
    };
    for id in &ids {
        store::remove_job(&root_fd, &root, *id)
            .map_err(|err| format!("cannot remove job {id}: {err}"))?;
    }
    match ids.len() {
        0 => write("no finished jobs\n"),
        1 => write("removed 1 job\n"),
        count => write(&format!("removed {count} jobs\n")),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Finds a job by number, or the newest job with that name.
fn resolve(root: &Path, target: &str) -> Result<u64, String> {
    if let Ok(id) = target.parse::<u64>() {
        return store::load(root, id)
            .map(|job| job.spec.id)
            .ok_or_else(|| format!("no job {id}"));
    }
    store::load_all(root)
        .into_iter()
        .find(|job| job.spec.name.as_deref() == Some(target))
        .map(|job| job.spec.id)
        .ok_or_else(|| format!("no job named {}", shown_word(target)))
}

/// Display text for a job's state, such as `running 2m 05s`.
fn state_text(state: &State, now: u64) -> String {
    match state {
        State::Starting => "starting".to_owned(),
        State::Running { started } => format!("running {}", duration(now.saturating_sub(*started))),
        State::Exited {
            code,
            started,
            ended,
        } => {
            format!("exit {code}, {}", duration(ended.saturating_sub(*started)))
        }
        State::Signaled {
            signal,
            started,
            ended,
        } => {
            format!(
                "signal {signal}, {}",
                duration(ended.saturating_sub(*started))
            )
        }
        State::Stopped { started, ended } => {
            format!("stopped, {}", duration(ended.saturating_sub(*started)))
        }
        State::Failed { error } => format!("failed: {}", clip(error, 60)),
        State::Lost => "lost (supervisor gone)".to_owned(),
    }
}

fn duration(secs: u64) -> String {
    let (hours, rest) = (secs / 3600, secs % 3600);
    let (mins, secs) = (rest / 60, rest % 60);
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

/// The command for display: quoted where needed, control and invisible
/// characters escaped, and arguments hidden when they look like secrets.
fn shown_command(spec: &Spec) -> String {
    let joined = spec.argv.join(" ");
    let Some((program, rest)) = spec.argv.split_first() else {
        return String::new();
    };
    let text = if sensitive_script(&joined) {
        format!("{} …(arguments hidden)", shown_word(program))
    } else {
        let words: Vec<String> = std::iter::once(program)
            .chain(rest)
            .map(|word| shown_word(word))
            .collect();
        words.join(" ")
    };
    clip(&text, MAX_SHOWN_CHARS)
}

/// One word, shell-quoted when safe, otherwise with unsafe characters escaped.
fn shown_word(word: &str) -> String {
    quote_literal_word(word).unwrap_or_else(|| {
        word.chars()
            .map(|ch| {
                if store::safe_char(ch) {
                    ch.to_string()
                } else {
                    ch.escape_unicode().to_string()
                }
            })
            .collect()
    })
}

/// A rerun command for the editor, when every word quotes safely and
/// nothing looks like a secret.
fn rerun_command(spec: &Spec) -> Option<String> {
    if sensitive_script(&spec.argv.join(" ")) {
        return None;
    }
    let mut words = vec!["zdeck jobs run".to_owned()];
    if let Some(name) = &spec.name {
        words.push(format!("--name {name}"));
    }
    words.push("--".to_owned());
    for arg in &spec.argv {
        words.push(quote_literal_word(arg)?);
    }
    Some(words.join(" "))
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().nth(max).is_none() {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn no_more<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<(), String> {
    words.next().map_or(Ok(()), |word| {
        Err(format!("unexpected {}", shown_word(word)))
    })
}

fn write(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(err) if err.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(format!("cannot write output: {err}"))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: u64, argv: &[&str], state: State) -> Job {
        Job {
            spec: Spec {
                id,
                name: None,
                argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: "/p".into(),
                created: 0,
            },
            state,
        }
    }

    #[test]
    fn running_jobs_offer_follow_and_stop() {
        let tasks = actions_for(
            &[job(3, &["cargo", "build"], State::Running { started: 0 })],
            65,
        );
        let commands: Vec<&str> = tasks.iter().map(|task| task.command.as_str()).collect();
        assert_eq!(
            commands,
            ["zdeck jobs logs --follow 3", "zdeck jobs stop 3"]
        );
        assert!(
            tasks[0]
                .description
                .as_deref()
                .unwrap()
                .contains("running 1m 05s")
        );
    }

    #[test]
    fn finished_jobs_offer_logs_rerun_and_clear() {
        let done = State::Exited {
            code: 0,
            started: 0,
            ended: 3,
        };
        let tasks = actions_for(&[job(4, &["npm", "run", "dev server"], done)], 9);
        let commands: Vec<&str> = tasks.iter().map(|task| task.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "zdeck jobs logs 4",
                "zdeck jobs run -- npm run 'dev server'",
                "zdeck jobs clear 4"
            ]
        );
    }

    #[test]
    fn secrets_and_control_characters_are_never_offered_or_shown() {
        let done = State::Exited {
            code: 0,
            started: 0,
            ended: 3,
        };
        let secret = job(
            5,
            &[
                "curl",
                "-H",
                "Authorization: Bearer abcdefghijklmnop0123456789",
            ],
            done.clone(),
        );
        assert!(rerun_command(&secret.spec).is_none());
        assert!(shown_command(&secret.spec).contains("arguments hidden"));
        let escape = job(6, &["echo", "\u{1b}]52;c;x\u{7}"], done);
        assert!(rerun_command(&escape.spec).is_none());
        assert!(!shown_command(&escape.spec).contains('\u{1b}'));
    }

    #[test]
    fn notices_summarize() {
        let ok = job(
            1,
            &["make"],
            State::Exited {
                code: 0,
                started: 0,
                ended: 2,
            },
        );
        let bad = job(
            2,
            &["make", "test"],
            State::Exited {
                code: 2,
                started: 0,
                ended: 2,
            },
        );
        assert_eq!(notice_text(&[], "/p"), None);
        assert_eq!(
            notice_text(std::slice::from_ref(&ok), "/p").unwrap(),
            "job 1 finished · F4 jobs"
        );
        assert_eq!(
            notice_text(std::slice::from_ref(&bad), "/q").unwrap(),
            "job 2 failed · zdeck jobs"
        );
        assert_eq!(
            notice_text(&[ok, bad], "/p").unwrap(),
            "2 jobs ended, 1 failed · zdeck jobs"
        );
    }

    #[test]
    fn durations() {
        assert_eq!(duration(5), "5s");
        assert_eq!(duration(65), "1m 05s");
        assert_eq!(duration(3_725), "1h 02m");
    }
}
