//! Coalescing background worker for status widgets. The reactor only compares
//! shell snapshots and applies stamped updates. No VM, process or file access
//! runs on the input/render path.

mod facts;
mod starship;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock, PoisonError,
    mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
};
use std::time::Duration;

use zdeck_core::{Deck, Mode, Seq, StatusPosition, StatusSegment};
use zdeck_providers::{
    CancelToken,
    knowledge::shared_path::{PathSnapshot, SharedPath},
    plugin::fs_safe::{Probe, open_confined_regular, open_dir, read_capped_text},
    widgets::{MAX_SOURCE_BYTES, Widget, WidgetContext, WidgetSegment},
};

use crate::config::{FileConfig, StatusBarConfig};

const REFRESH: Duration = Duration::from_secs(1);

/// Diagnose an edited file with predictable input and no live collectors.
pub fn check_widget(path: &Path) -> Result<WidgetSegment, String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("expected a widget file")?;
    let file = widget_file(dir, name).ok_or("expected a readable regular widget file")?;
    let source = read_capped_text(&file, u64::try_from(MAX_SOURCE_BYTES).unwrap_or_default())
        .ok_or("expected UTF-8 widget source up to 64 KiB")?;
    Widget::compile(&source)?.render(&WidgetContext {
        shell: "zsh".into(),
        cwd: "/sample/project".into(),
        branch: "main".into(),
        duration_ms: 2500,
        jobs: 1,
        clock: "14:32".into(),
        project: "cargo mise".into(),
        languages: "rust 1.90".into(),
        starship: "project on main".into(),
        ..WidgetContext::default()
    })
}

fn widget_file(dir: &Path, file: &str) -> Option<std::fs::File> {
    match open_confined_regular(&open_dir(dir)?, &[file]) {
        Probe::Found(fd) => Some(fd),
        Probe::Missing | Probe::Rejected => None,
    }
}

/// One bounded outstanding value. Replacing it supersedes work even if
/// Starship or a widget is still busy with the previous prompt.
type Latest = Arc<Mutex<Option<Arc<Request>>>>;

struct Request {
    seq: Seq,
    cols: u16,
    position: StatusPosition,
    context: WidgetContext,
    names: Vec<String>,
    /// Shell environment the external prompt is rendered in.
    path: Arc<PathSnapshot>,
    cancel: CancelToken,
    prompt: Arc<OnceLock<Option<String>>>,
}

impl Request {
    fn matches(&self, deck: &Deck, path: &PathSnapshot) -> bool {
        let v = &deck.view().status;
        let m = deck.last_meta();
        self.seq == m.seq
            && same_path(&self.path, path)
            && self.context.cwd == m.cwd
            && self.cols == deck.size().cols
            && self.position == v.bar.position
            && self.context.branch == v.git.as_ref().map_or("", |git| git.branch.as_str())
            && self.context.exit_code == v.last_exit
            && self.context.jobs == v.jobs
            && self.context.duration_ms == deck.last_duration_ms().unwrap_or_default()
            && self.context.venv == v.venv.as_deref().unwrap_or_default()
    }

    fn from_deck(deck: &Deck, path: Arc<PathSnapshot>) -> Option<Self> {
        let v = &deck.view().status;
        let bar = &v.bar;
        let m = deck.last_meta();
        let names: Vec<_> = bar
            .left
            .iter()
            .chain(&bar.center)
            .chain(&bar.right)
            .filter(|s| {
                !matches!(
                    s.as_str(),
                    "directory" | "git" | "venv" | "ssh" | "jobs" | "shell" | "exit" | "duration"
                )
            })
            .cloned()
            .collect();
        if names.is_empty() {
            return None;
        }
        Some(Self {
            seq: m.seq,
            cols: deck.size().cols,
            position: bar.position,
            names,
            path,
            cancel: CancelToken::new(),
            prompt: Arc::default(),
            context: WidgetContext {
                shell: bar.shell.clone(),
                cwd: m.cwd.clone(),
                branch: v.git.as_ref().map(|g| g.branch.clone()).unwrap_or_default(),
                duration_ms: deck.last_duration_ms().unwrap_or_default(),
                exit_code: v.last_exit,
                is_ssh: v.is_ssh,
                jobs: v.jobs,
                venv: v.venv.clone().unwrap_or_default(),
                ..WidgetContext::default()
            },
        })
    }
}

/// Whether both snapshots hold the same `PATH`.
///
/// The generation alone is too coarse: it also grows with `MANPATH` and with the
/// shell's first report, which usually repeats the `PATH` `zdeck` started with.
fn same_path(a: &PathSnapshot, b: &PathSnapshot) -> bool {
    a.generation() == b.generation() || a.path_env() == b.path_env()
}

/// A reply is valid only for the same live request, including its placement.
#[derive(Debug)]
pub struct Update {
    request: std::sync::Weak<Request>,
    pub segments: Vec<StatusSegment>,
}

pub struct Controller {
    latest: Latest,
    active: Option<Arc<Request>>,
    wake: SyncSender<()>,
    shared_path: SharedPath,
}

impl Controller {
    pub fn new(
        file: &FileConfig,
        config_path: Option<&Path>,
        shared_path: SharedPath,
        send: impl Fn(Update) -> bool + Send + 'static,
    ) -> Self {
        let (wake, rx) = mpsc::sync_channel(1);
        let latest = Latest::default();
        let pending = latest.clone();
        let config = file.statusbar.clone();
        let dir = config_path
            .filter(|_| file.plugins.enabled != Some(false))
            .and_then(Path::parent)
            .map(|p| p.join("widgets"));
        let _ = std::thread::Builder::new()
            .name("zdeck-status".into())
            .spawn(move || {
                Worker::new(config, dir).run(&rx, &pending, send);
            });
        Self {
            latest,
            active: None,
            wake,
            shared_path,
        }
    }

    pub fn sync(&mut self, deck: &Deck) {
        let bar = &deck.view().status.bar;
        let active = deck.mode() == Mode::Prompt
            && bar.position != StatusPosition::Hidden
            && !deck.last_meta().cwd.is_empty()
            && !(bar.left.is_empty() && bar.center.is_empty() && bar.right.is_empty());
        let path = self.shared_path.snapshot();
        if active
            && self
                .active
                .as_ref()
                .is_some_and(|req| req.matches(deck, &path))
        {
            return;
        }
        let mut next = if active {
            Request::from_deck(deck, path)
        } else {
            None
        };
        if let Some(old) = self.active.take() {
            // Git replies and resizes update the snapshot without launching
            // Starship's external commands twice for the same prompt. A new
            // `PATH` does: it may provide Starship or change what it reports.
            if let Some(req) = next.as_mut()
                && old.seq == req.seq
                && old.context.cwd == req.context.cwd
                && same_path(&old.path, &req.path)
            {
                req.cancel = old.cancel.clone();
                req.prompt = old.prompt.clone();
            } else {
                old.cancel.cancel();
            }
        } else if next.is_none() {
            return;
        }
        let next = next.map(Arc::new);
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&next);
        self.active = next;
        let _ = self.wake.try_send(());
    }

    pub fn apply(&self, update: Update, deck: &mut Deck, effects: &mut Vec<zdeck_core::Effect>) {
        if let Some(req) = &self.active
            && update.request.ptr_eq(&Arc::downgrade(req))
        {
            deck.update_status(req.seq, &req.context.cwd, update.segments, effects);
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        if let Some(req) = &self.active {
            req.cancel.cancel();
        }
    }
}

#[derive(Default)]
struct CacheEntry {
    source: Option<String>,
    widget: Option<Widget>,
    broken: bool,
}

impl CacheEntry {
    /// Never reuse a previous prompt's text. A broken edit keeps the old
    /// program, which renders against the current context until fixed.
    fn render(&mut self, dir: &Path, name: &str, ctx: &WidgetContext) -> Option<StatusSegment> {
        let Some(fd) = widget_file(dir, &format!("{name}.mr")) else {
            *self = Self::default();
            return None;
        };
        let source = read_capped_text(&fd, u64::try_from(MAX_SOURCE_BYTES).ok()?);
        if self.source != source {
            self.source = source;
            self.broken = true;
            if let Some(src) = self.source.as_deref()
                && let Ok(next) = Widget::compile(src)
                && next.render(ctx).is_ok()
            {
                self.widget = Some(next);
                self.broken = false;
            }
        }
        let Some(WidgetSegment {
            text,
            style,
            priority,
            icon,
        }) = self.widget.as_ref().and_then(|w| w.render(ctx).ok())
        else {
            return Some(segment(name, &format!("{name} !"), "warning", 30));
        };
        if self.broken {
            return Some(segment(name, &format!("{text} !"), "warning", priority));
        }
        Some(StatusSegment {
            name: name.to_owned(),
            text,
            style,
            priority,
            icon,
        })
    }
}

fn segment(name: &str, text: &str, style: &str, priority: u8) -> StatusSegment {
    StatusSegment {
        name: name.to_owned(),
        text: text.to_owned(),
        style: style.to_owned(),
        priority,
        icon: String::new(),
    }
}

struct Worker {
    config: StatusBarConfig,
    dir: Option<PathBuf>,
    facts: facts::Facts,
    widgets: BTreeMap<String, CacheEntry>,
}

impl Worker {
    fn new(config: StatusBarConfig, dir: Option<PathBuf>) -> Self {
        Self {
            config,
            dir,
            facts: facts::Facts::default(),
            widgets: BTreeMap::new(),
        }
    }

    fn run(&mut self, rx: &Receiver<()>, latest: &Latest, send: impl Fn(Update) -> bool) {
        let mut current: Option<Arc<Request>> = None;
        let mut previous = None;
        loop {
            let poll = current.as_ref().is_some_and(|req| {
                req.names.iter().any(|name| name != "starship")
                    || (self.dir.is_some() && matches!(req.prompt.get(), Some(Some(_))))
            });
            let changed = if poll {
                match rx.recv_timeout(REFRESH) {
                    Ok(()) => true,
                    Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else if rx.recv().is_ok() {
                true
            } else {
                break;
            };
            if changed {
                current.clone_from(&latest.lock().unwrap_or_else(PoisonError::into_inner));
                previous = None;
            }
            let Some(req) = &current else {
                continue;
            };
            if req.cancel.is_cancelled() {
                continue;
            }
            if changed && self.config.allow_starship && req.names.iter().any(|s| s == "starship") {
                req.prompt.get_or_init(|| {
                    starship::prompt(&req.path, &req.context, req.cols, &req.cancel)
                });
            }
            let segments = self.sample(req);
            if req.cancel.is_cancelled() || previous.as_ref() == Some(&segments) {
                continue;
            }
            previous = Some(segments.clone());
            if !send(Update {
                request: Arc::downgrade(req),
                segments,
            }) {
                break;
            }
        }
    }

    fn sample(&mut self, req: &Request) -> Vec<StatusSegment> {
        let mut ctx = req.context.clone();
        let requested = |key: &str| req.names.iter().any(|name| name == key);
        let custom = self.dir.is_some()
            && req.names.iter().any(|name| {
                !matches!(
                    name.as_str(),
                    "clock" | "project" | "languages" | "kubernetes" | "cpu" | "memory"
                )
            });
        let config = StatusBarConfig {
            allow_kubernetes: self.config.allow_kubernetes && (custom || requested("kubernetes")),
            allow_resources: self.config.allow_resources
                && (custom || requested("cpu") || requested("memory")),
            ..StatusBarConfig::default()
        };
        let cwd = if custom || requested("project") || requested("languages") {
            &ctx.cwd
        } else {
            ""
        };
        let data = self.facts.sample(cwd, &config);
        ctx.clock = data.clock;
        ctx.languages = data.languages;
        ctx.project = data.project;
        ctx.kubernetes = data.kubernetes;
        ctx.cpu = data.cpu;
        ctx.memory = data.memory;
        if let Some(Some(line)) = req.prompt.get() {
            ctx.starship.clone_from(line);
        }
        let mut out = Vec::new();
        for name in &req.names {
            if req.cancel.is_cancelled() {
                break;
            }
            let item = match name.as_str() {
                "clock" => segment(name, &ctx.clock, "muted", 15),
                "project" => segment(name, &ctx.project, "accent", 35),
                "languages" => segment(name, &ctx.languages, "normal", 30),
                "kubernetes" => segment(name, &ctx.kubernetes, "warning", 85),
                "cpu" => segment(name, &ctx.cpu, "muted", 10),
                "memory" => segment(name, &ctx.memory, "muted", 10),
                "starship" if !ctx.starship.is_empty() => {
                    if let Some(dir) = &self.dir
                        && let Some(item) = self
                            .widgets
                            .entry(name.clone())
                            .or_default()
                            .render(dir, name, &ctx)
                    {
                        item
                    } else {
                        segment(name, &ctx.starship, "normal", 65)
                    }
                }
                "starship" => continue,
                _ => {
                    if let Some(dir) = &self.dir
                        && let Some(item) = self
                            .widgets
                            .entry(name.clone())
                            .or_default()
                            .render(dir, name, &ctx)
                        && !item.text.trim().is_empty()
                    {
                        out.push(item);
                    }
                    continue;
                }
            };
            if !item.text.trim().is_empty() {
                out.push(item);
            }
        }
        out
    }
}
