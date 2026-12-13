//! Saved named workflows and explicit project sessions.
//!
//! `zdeck workflow ...` keeps command templates with safely quoted parameters.
//! `zdeck session ...` keeps a directory, an editor draft, an optional context
//! label and filtered recent commands. Nothing saved here ever runs on its
//! own: [`saved_actions`] offers the commands to the F4 picker for review, and
//! `zdeck session resume` only places the draft in the editor.

pub mod model;
pub mod store;

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use zdeck_core::ProjectTask;
use zdeck_core::output::quote_literal_word;

use model::{MAX_RECENT, Param, SavedSession, Workflow};
use store::Saved;

/// Most F4 actions offered from saved workflows and sessions.
const MAX_ACTIONS: usize = 64;

/// Parsed `zdeck workflow ...` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowCommand {
    /// List saved workflows.
    List { json: bool },
    /// Print one workflow rendered with optional parameter values.
    Show {
        name: String,
        values: Vec<(String, String)>,
        json: bool,
    },
    /// Save a new workflow, or replace one with `force`.
    Save {
        workflow: Workflow,
        scope: Scope,
        force: bool,
    },
    /// Change saved parameter defaults.
    Set {
        name: String,
        values: Vec<(String, String)>,
    },
    /// Delete a workflow.
    Forget { name: String },
}

/// Where a saved workflow applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Every directory.
    Global,
    /// The current directory and below.
    Here,
    /// This directory and below.
    Dir(PathBuf),
}

/// Parsed `zdeck session ...` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    /// List saved sessions.
    List { json: bool },
    /// Print one session.
    Show { name: String, json: bool },
    /// Save the current (or given) directory with an optional draft.
    Save {
        name: String,
        dir: Option<PathBuf>,
        draft: Option<String>,
        context: Option<String>,
        recent: usize,
        force: bool,
    },
    /// Delete a session.
    Forget { name: String },
    /// Start zdeck in the saved directory with the draft in the editor.
    Resume {
        name: String,
        /// Remaining session options, parsed like `zdeck [options]`.
        args: Vec<String>,
    },
}

fn take_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    rest: &mut impl Iterator<Item = &'a str>,
) -> Result<&'a str, String> {
    inline
        .or_else(|| rest.next())
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (arg, None),
    }
}

fn key_value(raw: &str) -> Result<(String, String), String> {
    raw.split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| format!("expected NAME=VALUE, got '{}'", raw.escape_default()))
}

fn need_name<'a>(what: &str, rest: &mut impl Iterator<Item = &'a str>) -> Result<String, String> {
    let name = rest.next().ok_or_else(|| format!("{what} needs a name"))?;
    model::check_name(name)?;
    Ok(name.to_owned())
}

fn only_json<'a>(what: &str, rest: impl Iterator<Item = &'a str>) -> Result<bool, String> {
    let mut json = false;
    for arg in rest {
        if arg == "--json" {
            json = true;
        } else {
            return Err(format!("unknown {what} argument '{arg}'"));
        }
    }
    Ok(json)
}

/// Parses the arguments after `workflow`.
///
/// # Errors
///
/// Returns a usage message for unknown subcommands, flags or bad values.
pub fn parse_workflow<'a>(
    mut rest: impl Iterator<Item = &'a str>,
) -> Result<WorkflowCommand, String> {
    match rest.next() {
        None | Some("list") => Ok(WorkflowCommand::List {
            json: only_json("workflow list", rest)?,
        }),
        Some("show") => {
            let name = need_name("workflow show", &mut rest)?;
            let mut values = Vec::new();
            let mut json = false;
            while let Some(arg) = rest.next() {
                let (flag, inline) = split_flag(arg);
                match flag {
                    "--json" if inline.is_none() => json = true,
                    "--param" | "-p" => {
                        values.push(key_value(take_value(flag, inline, &mut rest)?)?);
                    }
                    _ => return Err(format!("unknown workflow show argument '{arg}'")),
                }
            }
            Ok(WorkflowCommand::Show { name, values, json })
        }
        Some("save") => parse_workflow_save(rest),
        Some("set") => {
            let name = need_name("workflow set", &mut rest)?;
            let values = rest.map(key_value).collect::<Result<Vec<_>, _>>()?;
            if values.is_empty() {
                return Err("workflow set needs at least one NAME=VALUE".to_owned());
            }
            Ok(WorkflowCommand::Set { name, values })
        }
        Some("forget") => {
            let name = need_name("workflow forget", &mut rest)?;
            no_more(rest)?;
            Ok(WorkflowCommand::Forget { name })
        }
        Some(other) => Err(format!(
            "unknown workflow subcommand '{other}' (expected list, show, save, set or forget)"
        )),
    }
}

fn parse_workflow_save<'a>(
    mut rest: impl Iterator<Item = &'a str>,
) -> Result<WorkflowCommand, String> {
    let name = need_name("workflow save", &mut rest)?;
    let mut template: Option<String> = None;
    let mut params: Vec<Param> = Vec::new();
    let mut description = None;
    let mut scope = Scope::Global;
    let mut force = false;
    while let Some(arg) = rest.next() {
        let (flag, inline) = split_flag(arg);
        match flag {
            "--force" if inline.is_none() => force = true,
            "--here" if inline.is_none() => scope = Scope::Here,
            "--dir" => scope = Scope::Dir(PathBuf::from(take_value(flag, inline, &mut rest)?)),
            "--description" | "-d" => {
                description = Some(take_value(flag, inline, &mut rest)?.to_owned());
            }
            "--param" | "-p" => {
                let raw = take_value(flag, inline, &mut rest)?;
                let (name, default) = raw
                    .split_once('=')
                    .map_or((raw, None), |(name, value)| (name, Some(value.to_owned())));
                params.push(Param {
                    name: name.to_owned(),
                    default,
                });
            }
            "--" if inline.is_none() => {
                if template.is_some() {
                    return Err("workflow save takes one quoted template".to_owned());
                }
                template = Some(
                    rest.next()
                        .ok_or("workflow save needs a template after --")?
                        .to_owned(),
                );
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown workflow save option '{arg}'"));
            }
            _ if template.is_some() => {
                return Err(format!(
                    "unexpected argument '{arg}'; quote the whole template as one argument"
                ));
            }
            _ => template = Some(arg.to_owned()),
        }
    }
    let template = template.ok_or("workflow save needs a quoted command template")?;
    let workflow = Workflow {
        name,
        template,
        params,
        description,
        dir: None,
    };
    workflow.validate()?;
    Ok(WorkflowCommand::Save {
        workflow,
        scope,
        force,
    })
}

/// Parses the arguments after `session`.
///
/// # Errors
///
/// Returns a usage message for unknown subcommands, flags or bad values.
pub fn parse_session<'a>(
    mut rest: impl Iterator<Item = &'a str>,
) -> Result<SessionCommand, String> {
    match rest.next() {
        None | Some("list") => Ok(SessionCommand::List {
            json: only_json("session list", rest)?,
        }),
        Some("show") => {
            let name = need_name("session show", &mut rest)?;
            Ok(SessionCommand::Show {
                name,
                json: only_json("session show", rest)?,
            })
        }
        Some("forget") => {
            let name = need_name("session forget", &mut rest)?;
            no_more(rest)?;
            Ok(SessionCommand::Forget { name })
        }
        Some("resume") => {
            let name = need_name("session resume", &mut rest)?;
            Ok(SessionCommand::Resume {
                name,
                args: rest.map(str::to_owned).collect(),
            })
        }
        Some("save") => {
            let name = need_name("session save", &mut rest)?;
            let mut dir = None;
            let mut draft = None;
            let mut context = None;
            let mut recent = 0;
            let mut force = false;
            while let Some(arg) = rest.next() {
                let (flag, inline) = split_flag(arg);
                match flag {
                    "--force" if inline.is_none() => force = true,
                    "--dir" => dir = Some(PathBuf::from(take_value(flag, inline, &mut rest)?)),
                    "--draft" => draft = Some(take_value(flag, inline, &mut rest)?.to_owned()),
                    "--context" => context = Some(take_value(flag, inline, &mut rest)?.to_owned()),
                    "--recent" => {
                        let raw = take_value(flag, inline, &mut rest)?;
                        recent = raw
                            .parse::<usize>()
                            .ok()
                            .filter(|n| *n <= MAX_RECENT)
                            .ok_or_else(|| {
                                format!("--recent expects 0 to {MAX_RECENT}, got '{raw}'")
                            })?;
                    }
                    _ => return Err(format!("unknown session save argument '{arg}'")),
                }
            }
            Ok(SessionCommand::Save {
                name,
                dir,
                draft,
                context,
                recent,
                force,
            })
        }
        Some(other) => Err(format!(
            "unknown session subcommand '{other}' (expected list, show, save, forget or resume)"
        )),
    }
}

fn no_more<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<(), String> {
    rest.next().map_or(Ok(()), |extra| {
        Err(format!("unexpected argument '{extra}'"))
    })
}

fn require_dir() -> io::Result<PathBuf> {
    store::default_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "cannot locate saved workflows: set HOME or XDG_STATE_HOME",
        )
    })
}

fn load_saved() -> io::Result<Saved> {
    store::default_dir().map_or_else(|| Ok(Saved::default()), |dir| store::load(&dir))
}

/// Resolves a user-given directory to an absolute, existing, UTF-8 path.
fn resolve_dir(path: Option<&Path>) -> io::Result<String> {
    let path = match path {
        Some(path) => path.canonicalize()?,
        None => std::env::current_dir()?,
    };
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "not a directory",
        ));
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "directory is not valid UTF-8"))
}

fn report(result: io::Result<String>) -> ExitCode {
    match result {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("zdeck: {err}");
            ExitCode::FAILURE
        }
    }
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn to_json(value: &impl serde::Serialize) -> io::Result<String> {
    let mut text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    text.push('\n');
    Ok(text)
}

/// Runs a `zdeck workflow` command.
pub fn run_workflow(command: WorkflowCommand) -> ExitCode {
    report(workflow_output(command))
}

fn workflow_output(command: WorkflowCommand) -> io::Result<String> {
    match command {
        WorkflowCommand::List { json } => {
            let saved = load_saved()?;
            if json {
                return to_json(&saved.workflows);
            }
            Ok(list_workflows(&saved))
        }
        WorkflowCommand::Show { name, values, json } => {
            let saved = load_saved()?;
            let flow = saved
                .workflow(&name)
                .ok_or_else(|| invalid(format!("no workflow named '{name}'")))?;
            let command = flow.render(&values).map_err(invalid)?;
            if json {
                return to_json(&serde_json::json!({ "workflow": flow, "command": command }));
            }
            Ok(format!("{command}\n"))
        }
        WorkflowCommand::Save {
            mut workflow,
            scope,
            force,
        } => {
            workflow.dir = match scope {
                Scope::Global => None,
                Scope::Here => Some(resolve_dir(None)?),
                Scope::Dir(path) => Some(resolve_dir(Some(&path))?),
            };
            workflow.validate().map_err(invalid)?;
            let preview = workflow.render(&[]).map_err(invalid)?;
            let name = workflow.name.clone();
            store::update(&require_dir()?, move |saved| {
                upsert_workflow(saved, workflow, force)
            })?;
            Ok(format!(
                "Saved workflow '{name}'. It inserts:\n  {preview}\n"
            ))
        }
        WorkflowCommand::Set { name, values } => {
            let preview =
                store::update(&require_dir()?, |saved| set_defaults(saved, &name, &values))?;
            Ok(format!(
                "Updated workflow '{name}'. It inserts:\n  {preview}\n"
            ))
        }
        WorkflowCommand::Forget { name } => {
            store::update(&require_dir()?, |saved| {
                let before = saved.workflows.len();
                saved.workflows.retain(|flow| flow.name != name);
                if saved.workflows.len() == before {
                    Err(format!("no workflow named '{name}'"))
                } else {
                    Ok(())
                }
            })?;
            Ok(format!("Forgot workflow '{name}'.\n"))
        }
    }
}

fn list_workflows(saved: &Saved) -> String {
    if saved.workflows.is_empty() {
        return "No saved workflows. Save one with: zdeck workflow save NAME 'COMMAND' --param NAME=DEFAULT\n".to_owned();
    }
    let mut out = String::new();
    for flow in &saved.workflows {
        let _ = writeln!(out, "{}  {}", flow.name, flow.template);
        if let Some(description) = &flow.description {
            let _ = writeln!(out, "    {description}");
        }
        for param in &flow.params {
            let _ = writeln!(
                out,
                "    {{{}}} = {}",
                param.name,
                param.default.as_deref().unwrap_or("(fill in)")
            );
        }
        if let Some(dir) = &flow.dir {
            let _ = writeln!(out, "    only in {dir}");
        }
    }
    out
}

fn upsert_workflow(saved: &mut Saved, workflow: Workflow, force: bool) -> Result<(), String> {
    if let Some(existing) = saved
        .workflows
        .iter_mut()
        .find(|flow| flow.name == workflow.name)
    {
        if !force {
            return Err(format!(
                "workflow '{}' already exists; add --force to replace it",
                workflow.name
            ));
        }
        *existing = workflow;
        return Ok(());
    }
    if saved.workflows.len() >= model::MAX_WORKFLOWS {
        return Err(format!(
            "already {} saved workflows; forget one first",
            model::MAX_WORKFLOWS
        ));
    }
    saved.workflows.push(workflow);
    Ok(())
}

fn set_defaults(
    saved: &mut Saved,
    name: &str,
    values: &[(String, String)],
) -> Result<String, String> {
    let flow = saved
        .workflows
        .iter_mut()
        .find(|flow| flow.name == name)
        .ok_or_else(|| format!("no workflow named '{name}'"))?;
    let mut updated = flow.clone();
    for (key, value) in values {
        let param = updated
            .params
            .iter_mut()
            .find(|param| &param.name == key)
            .ok_or_else(|| {
                format!(
                    "workflow '{name}' has no parameter '{}'",
                    key.escape_default()
                )
            })?;
        // An empty value clears the default back to a fill-in marker.
        param.default = (!value.is_empty()).then(|| value.clone());
    }
    updated.validate()?;
    let preview = updated.render(&[])?;
    *flow = updated;
    Ok(preview)
}

/// Runs every `zdeck session` command except `resume`, which `main` starts.
pub fn run_session(command: SessionCommand) -> ExitCode {
    report(session_output(command))
}

fn session_output(command: SessionCommand) -> io::Result<String> {
    match command {
        SessionCommand::List { json } => {
            let saved = load_saved()?;
            if json {
                return to_json(&saved.sessions);
            }
            if saved.sessions.is_empty() {
                return Ok(
                    "No saved sessions. Save one with: zdeck session save NAME --draft 'COMMAND'\n"
                        .to_owned(),
                );
            }
            let mut out = String::new();
            for session in &saved.sessions {
                let _ = write!(out, "{}  {}", session.name, session.cwd);
                if let Some(context) = &session.context {
                    let _ = write!(out, "  ({context})");
                }
                out.push('\n');
            }
            Ok(out)
        }
        SessionCommand::Show { name, json } => {
            let saved = load_saved()?;
            let session = saved
                .session(&name)
                .ok_or_else(|| invalid(format!("no session named '{name}'")))?;
            if json {
                return to_json(session);
            }
            Ok(describe_session(session))
        }
        SessionCommand::Save {
            name,
            dir,
            draft,
            context,
            recent,
            force,
        } => {
            let cwd = resolve_dir(dir.as_deref())?;
            let session = SavedSession {
                recent: recent_commands(&cwd, recent),
                name: name.clone(),
                cwd,
                draft,
                context,
                saved_at: now_secs(),
            };
            session.validate().map_err(invalid)?;
            let summary = describe_session(&session);
            store::update(&require_dir()?, move |saved| {
                upsert_session(saved, session, force)
            })?;
            Ok(format!(
                "Saved session '{name}'.\n{summary}Resume it with: zdeck session resume {name}\n"
            ))
        }
        SessionCommand::Forget { name } => {
            store::update(&require_dir()?, |saved| {
                let before = saved.sessions.len();
                saved.sessions.retain(|session| session.name != name);
                if saved.sessions.len() == before {
                    Err(format!("no session named '{name}'"))
                } else {
                    Ok(())
                }
            })?;
            Ok(format!("Forgot session '{name}'.\n"))
        }
        SessionCommand::Resume { .. } => Err(invalid("session resume starts zdeck".to_owned())),
    }
}

fn describe_session(session: &SavedSession) -> String {
    let mut out = format!("  directory  {}\n", session.cwd);
    if let Some(context) = &session.context {
        let _ = writeln!(out, "  context    {context}");
    }
    if let Some(draft) = &session.draft {
        let _ = writeln!(
            out,
            "  draft      {}",
            draft.replace('\n', "\n             ")
        );
    }
    for (index, command) in session.recent.iter().enumerate() {
        let label = if index == 0 { "recent" } else { "" };
        let _ = writeln!(out, "  {label:<10} {command}");
    }
    out
}

fn upsert_session(saved: &mut Saved, session: SavedSession, force: bool) -> Result<(), String> {
    if let Some(existing) = saved
        .sessions
        .iter_mut()
        .find(|other| other.name == session.name)
    {
        if !force {
            return Err(format!(
                "session '{}' already exists; add --force to replace it",
                session.name
            ));
        }
        *existing = session;
        return Ok(());
    }
    if saved.sessions.len() >= model::MAX_SESSIONS {
        return Err(format!(
            "already {} saved sessions; forget one first",
            model::MAX_SESSIONS
        ));
    }
    saved.sessions.push(session);
    Ok(())
}

/// Newest distinct commands from opt-in local history that ran in `cwd`,
/// minus anything matching `history_exclude` or looking like a secret.
fn recent_commands(cwd: &str, count: usize) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }
    let (config, _) = crate::config::FileConfig::load_default();
    let runs =
        crate::history_store::load(zdeck_core::session::MAX_LOCAL_HISTORY).unwrap_or_default();
    pick_recent(
        runs.iter()
            .rev()
            .filter(|entry| entry.cwd.as_deref() == Some(cwd))
            .map(|entry| entry.command.as_str()),
        &config.history_exclude,
        count,
    )
}

/// Keeps up to `count` distinct safe commands, in the order given.
fn pick_recent<'a>(
    commands: impl Iterator<Item = &'a str>,
    exclude: &[String],
    count: usize,
) -> Vec<String> {
    let mut picked: Vec<String> = Vec::new();
    for command in commands {
        if picked.len() >= count.min(MAX_RECENT) {
            break;
        }
        let excluded = exclude
            .iter()
            .any(|part| !part.is_empty() && command.contains(part.as_str()));
        if !excluded && model::safe_recent(command) && !picked.iter().any(|seen| seen == command) {
            picked.push(command.to_owned());
        }
    }
    picked
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A saved session ready to resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resume {
    /// Directory to start in.
    pub cwd: PathBuf,
    /// Draft to place in the editor, never run.
    pub draft: Option<String>,
    /// Message for stderr before the deck starts.
    pub notice: String,
}

/// Loads session `name` and checks its directory still exists.
///
/// # Errors
///
/// Fails when the session is missing or its directory is gone.
pub fn prepare_resume(name: &str) -> io::Result<Resume> {
    let saved = load_saved()?;
    let session = saved
        .session(name)
        .ok_or_else(|| invalid(format!("no session named '{name}'")))?;
    let cwd = PathBuf::from(&session.cwd);
    if !cwd.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "session '{name}' directory {} no longer exists",
                session.cwd
            ),
        ));
    }
    let mut notice = format!("zdeck: resuming '{name}' in {}", session.cwd);
    if let Some(context) = &session.context {
        let _ = write!(notice, " ({context})");
    }
    if session.draft.is_some() {
        notice.push_str(". The draft is in the editor; nothing has run");
    }
    if !session.recent.is_empty() {
        notice.push_str(". Press F4 for its recent commands");
    }
    notice.push('.');
    Ok(Resume {
        cwd,
        draft: session.draft.clone(),
        notice,
    })
}

/// F4 actions from saved workflows and sessions for `cwd`, read when the picker opens. Every command is placed in the editor for review, never run.
///
/// - Workflows that apply in `cwd` insert their command with saved defaults
///   (or quoted `<name>` fill-in markers). Badge: `workflow <name>`.
/// - Sessions saved for another directory insert `cd -- <dir>`, which avoids
///   nesting a second zdeck. Sessions saved for `cwd` offer their draft and
///   recent commands instead. Badge: `session <name>`.
///
/// Errors (no state directory, unsafe or unreadable file) yield no actions.
pub fn saved_actions(cwd: &str) -> Vec<ProjectTask> {
    let Ok(saved) = load_saved() else {
        return Vec::new();
    };
    let physical = Path::new(cwd)
        .canonicalize()
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok());
    actions_for(&saved, cwd, physical.as_deref())
}

fn actions_for(saved: &Saved, cwd: &str, physical: Option<&str>) -> Vec<ProjectTask> {
    let here = |dir: &str| dir == cwd || physical == Some(dir);
    let mut actions: Vec<ProjectTask> = Vec::new();
    let mut push = |workspace: String, command: String, description: Option<String>| {
        if actions.len() < MAX_ACTIONS && !actions.iter().any(|task| task.command == command) {
            actions.push(ProjectTask {
                workspace: Some(workspace),
                command,
                preview: None,
                description,
            });
        }
    };
    for flow in &saved.workflows {
        let applies = flow.applies_in(cwd) || physical.is_some_and(|path| flow.applies_in(path));
        if let (true, Ok(command)) = (applies, flow.render(&[])) {
            push(
                format!("workflow {}", flow.name),
                command,
                flow.description.clone(),
            );
        }
    }
    for session in &saved.sessions {
        let badge = format!("session {}", session.name);
        if here(&session.cwd) {
            if let Some(draft) = &session.draft {
                let label = session.context.as_ref().map_or_else(
                    || "saved draft".to_owned(),
                    |context| format!("saved draft: {context}"),
                );
                push(badge.clone(), draft.clone(), Some(label));
            }
            for command in &session.recent {
                push(
                    badge.clone(),
                    command.clone(),
                    Some("recent in this session".to_owned()),
                );
            }
        } else if let Some(dir) = quote_literal_word(&session.cwd) {
            let label = session.context.as_ref().map_or_else(
                || "go to this session's directory".to_owned(),
                |context| format!("go to session: {context}"),
            );
            push(badge, format!("cd -- {dir}"), Some(label));
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &[&str]) -> Vec<String> {
        line.iter().map(|arg| (*arg).to_owned()).collect()
    }

    fn workflow(list: &[&str]) -> Result<WorkflowCommand, String> {
        let owned = args(list);
        parse_workflow(owned.iter().map(String::as_str))
    }

    fn session(list: &[&str]) -> Result<SessionCommand, String> {
        let owned = args(list);
        parse_session(owned.iter().map(String::as_str))
    }

    #[test]
    fn parses_workflow_save_with_params_and_scope() {
        let parsed = workflow(&[
            "save",
            "deploy",
            "kubectl -n {ns} rollout restart {app}",
            "--param",
            "ns=prod",
            "-p",
            "app",
            "--description",
            "Restart one app",
            "--here",
        ])
        .expect("parse");
        let WorkflowCommand::Save {
            workflow,
            scope,
            force,
        } = parsed
        else {
            panic!("not a save: {parsed:?}");
        };
        assert_eq!(scope, Scope::Here);
        assert!(!force);
        assert_eq!(workflow.params.len(), 2);
        assert_eq!(
            workflow.params.first().and_then(|p| p.default.as_deref()),
            Some("prod")
        );
        assert_eq!(
            workflow.params.get(1).and_then(|p| p.default.as_deref()),
            None
        );
        assert_eq!(
            workflow.render(&[]).as_deref(),
            Ok("kubectl -n prod rollout restart '<app>'")
        );
    }

    #[test]
    fn workflow_parse_errors_are_specific() {
        assert!(workflow(&["save", "x"]).is_err());
        assert!(workflow(&["save", "x", "echo", "extra"]).is_err());
        assert!(workflow(&["save", "x", "echo {a}", "--param", "b=1"]).is_err());
        assert!(workflow(&["save", "bad/name", "echo"]).is_err());
        assert!(workflow(&["set", "x"]).is_err());
        assert!(workflow(&["frob"]).is_err());
        assert_eq!(workflow(&[]), Ok(WorkflowCommand::List { json: false }));
        assert_eq!(
            workflow(&["show", "x", "-p", "a=b c", "--json"]),
            Ok(WorkflowCommand::Show {
                name: "x".into(),
                values: vec![("a".into(), "b c".into())],
                json: true
            })
        );
    }

    #[test]
    fn parses_session_commands() {
        assert_eq!(
            session(&[
                "save",
                "bug",
                "--draft=cargo test",
                "--context",
                "login",
                "--recent",
                "3"
            ]),
            Ok(SessionCommand::Save {
                name: "bug".into(),
                dir: None,
                draft: Some("cargo test".into()),
                context: Some("login".into()),
                recent: 3,
                force: false,
            })
        );
        assert!(session(&["save", "bug", "--recent", "99"]).is_err());
        assert_eq!(
            session(&["resume", "bug", "--private"]),
            Ok(SessionCommand::Resume {
                name: "bug".into(),
                args: vec!["--private".into()],
            })
        );
        assert!(session(&["resume"]).is_err());
        assert!(session(&["forget", "bug", "extra"]).is_err());
    }

    #[test]
    fn set_defaults_edits_and_clears_values() {
        let mut saved = Saved::default();
        let WorkflowCommand::Save { workflow: flow, .. } =
            workflow(&["save", "w", "echo {a} {b}", "-p", "a=1", "-p", "b"]).expect("parse")
        else {
            panic!("not a save");
        };
        upsert_workflow(&mut saved, flow.clone(), false).expect("insert");
        assert!(
            upsert_workflow(&mut saved, flow, false).is_err(),
            "no silent overwrite"
        );
        let preview = set_defaults(
            &mut saved,
            "w",
            &[
                ("b".into(), "two words".into()),
                ("a".into(), String::new()),
            ],
        )
        .expect("set");
        assert_eq!(preview, "echo '<a>' 'two words'");
        assert!(set_defaults(&mut saved, "w", &[("zz".into(), "1".into())]).is_err());
        assert!(set_defaults(&mut saved, "w", &[("a".into(), "x\ny".into())]).is_err());
        assert_eq!(
            saved
                .workflow("w")
                .and_then(|f| f.render(&[]).ok())
                .as_deref(),
            Some("echo '<a>' 'two words'"),
            "failed edits leave the saved workflow unchanged"
        );
    }

    #[test]
    fn recent_commands_skip_secrets_duplicates_and_exclusions() {
        let picked = pick_recent(
            [
                "cargo test",
                "export TOKEN=ghp_abcdefghijklmnopqrstuvwxyz",
                "cargo test",
                " hidden",
                "deploy --to staging",
                "git push",
                "make",
            ]
            .into_iter(),
            &["staging".to_owned()],
            2,
        );
        assert_eq!(picked, ["cargo test", "git push"]);
    }

    fn sample() -> Saved {
        let mut saved = Saved::default();
        for (name, template, dir) in [
            ("global", "make {target}", None),
            ("scoped", "cargo run", Some("/src/app")),
            ("other", "npm test", Some("/src/web")),
        ] {
            saved.workflows.push(Workflow {
                name: name.into(),
                template: template.into(),
                params: if template.contains("{target}") {
                    vec![Param {
                        name: "target".into(),
                        default: Some("all".into()),
                    }]
                } else {
                    Vec::new()
                },
                description: None,
                dir: dir.map(str::to_owned),
            });
        }
        saved.sessions.push(SavedSession {
            name: "bug".into(),
            cwd: "/src/app".into(),
            draft: Some("cargo test login".into()),
            context: Some("login bug".into()),
            recent: vec!["git status".into(), "cargo run".into()],
            saved_at: 0,
        });
        saved.sessions.push(SavedSession {
            name: "far".into(),
            cwd: "/src/my web".into(),
            draft: None,
            context: None,
            recent: Vec::new(),
            saved_at: 0,
        });
        saved
    }

    #[test]
    fn actions_match_directory_and_never_nest_zdeck() {
        let actions = actions_for(&sample(), "/src/app/crates", None);
        let commands: Vec<&str> = actions.iter().map(|task| task.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "make all",
                "cargo run",
                "cd -- /src/app",
                "cd -- '/src/my web'"
            ]
        );
        assert!(actions.iter().all(|task| !task.command.contains("zdeck")));

        let here = actions_for(&sample(), "/elsewhere", Some("/src/app"));
        let commands: Vec<&str> = here.iter().map(|task| task.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "make all",
                "cargo run",
                "cargo test login",
                "git status",
                "cd -- '/src/my web'"
            ],
            "the physical path matches, and duplicates are dropped"
        );
        assert_eq!(
            here.get(2).and_then(|task| task.workspace.as_deref()),
            Some("session bug")
        );
    }
}
