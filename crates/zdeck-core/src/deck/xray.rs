//! X-Ray wiring: synchronous risk diagnostics plus debounced glob and
//! variable previews, cancelled by generation like every other query.

use super::Deck;
use crate::proto::{
    Effect, Generation, GlobPreview, InfoView, Mode, QueryKind, QueryRequest, RiskDiagnostic,
    ShellRequest, SourceId, VarPreview,
};
use crate::{OverlayKind, ProjectTask, TaskPreview, xray};

/// Title of an info panel synthesized only to carry X-Ray content.
pub const XRAY_TITLE: &str = "X-Ray";

/// X-Ray state owned by [`Deck`].
#[derive(Debug, Clone, Default)]
pub(super) struct XRayState {
    /// Only valid for the exact command and directory it describes.
    task: Option<ProjectTask>,
    /// Buffer and Git branch the cached diagnostics were computed for.
    risk_key: Option<(String, Option<String>)>,
    /// Cached advisory diagnostics for the current buffer.
    risk: Vec<RiskDiagnostic>,
    /// Latest accepted glob previews.
    globs: Vec<GlobPreview>,
    /// `(cwd, patterns)` the accepted glob previews answer.
    globs_answered: Option<(String, Vec<String>)>,
    /// Outstanding glob preview query.
    globs_pending: Option<(Generation, String, Vec<String>)>,
    /// Latest accepted variable states.
    vars: Vec<VarPreview>,
    /// Names the accepted variable states answer.
    vars_answered: Option<Vec<String>>,
    /// Outstanding `vars` shell request.
    vars_pending: Option<(Generation, Vec<String>)>,
}

impl XRayState {
    pub(super) fn set_task(&mut self, task: Option<ProjectTask>) {
        self.task = task;
        self.invalidate_risk();
    }

    /// Forgets previews, which go stale once a command runs.
    pub(super) fn clear_previews(&mut self) {
        self.set_task(None);
        self.globs.clear();
        self.globs_answered = None;
        self.globs_pending = None;
        self.vars.clear();
        self.vars_answered = None;
        self.vars_pending = None;
    }

    /// Forces diagnostics to be recomputed (for example after new aliases).
    pub(super) fn invalidate_risk(&mut self) {
        self.risk_key = None;
    }

    /// Current advisory diagnostics.
    pub(super) fn risk(&self) -> &[RiskDiagnostic] {
        &self.risk
    }
}

impl Deck {
    /// Recomputes risk diagnostics when the buffer or Git branch changed.
    pub(super) fn refresh_risk(&mut self) {
        if self
            .xray
            .task
            .as_ref()
            .is_some_and(|t| t.command != self.editor.text().trim_end())
        {
            self.xray.set_task(None);
        }
        if !self.config.guardrails {
            self.xray.risk.clear();
            self.xray.risk_key = None;
            return;
        }
        let text = self.editor.text();
        let branch = self.git.as_ref().map(|git| git.branch.as_str());
        if self
            .xray
            .risk_key
            .as_ref()
            .is_some_and(|(buffer, cached)| buffer == text && cached.as_deref() == branch)
        {
            return;
        }
        self.xray.risk = xray::analyze_risk(text, &self.names, self.git.as_ref());
        if let Some(preview) = self.task_preview() {
            let mut diagnostics =
                xray::analyze_risk(&preview.script, &self.names, self.git.as_ref());
            if let Some(severity) = preview.hidden_risk {
                diagnostics.push(RiskDiagnostic {
                    severity,
                    title: "Hidden task step".into(),
                    reason: "A hidden step contains a risky command. Review the project file."
                        .into(),
                });
            }
            self.xray.risk.extend(diagnostics);
            self.xray
                .risk
                .sort_by_key(|r| std::cmp::Reverse(r.severity));
            self.xray.risk.truncate(xray::MAX_DIAGNOSTICS);
        }
        self.xray.risk_key = Some((text.to_owned(), branch.map(str::to_owned)));
    }

    fn task_preview(&self) -> Option<&TaskPreview> {
        self.xray.task.as_ref()?.preview.as_ref()
    }

    /// Inspect only exact runner invocations. The worker matches against the
    /// same quoted commands as the picker, never shell-evaluated arguments.
    fn request_task_preview(&self, effects: &mut Vec<Effect>) {
        if !self.config.task_picker_enabled
            || !self.config.plugins_enabled
            || !(self.config.guardrails || self.config.xray_preview)
            || self.task_preview().is_some()
        {
            return;
        }
        let command = self.editor.text().trim_end();
        let Some((runner, args)) = command.split_once(' ') else {
            return;
        };
        let relevant = self.config.task_prefixes.iter().any(|prefix| {
            command
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.starts_with(' '))
        }) || match runner {
            "just" | "make" => !args.is_empty(),
            "mise" | "npm" | "yarn" | "bun" | "pnpm" => args.starts_with("run "),
            _ => false,
        };
        if relevant && command.len() <= 1024 && !command.contains(['\n', '\r']) {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source: SourceId::Plugin,
                kind: QueryKind::TaskPreview {
                    cwd: self.last_meta.cwd.clone(),
                    command: command.to_owned(),
                },
            }));
        }
    }

    /// Snapshot of the highlighted task. The prompt draft underneath stays intact.
    pub(super) fn highlighted_task(&self) -> Option<&TaskPreview> {
        let picker = self.overlay.as_ref()?;
        if picker.kind() != OverlayKind::Tasks {
            return None;
        }
        picker.selected_task()?.preview.as_ref()
    }

    /// Issues glob and variable previews for the current buffer after the debounce.
    pub(super) fn start_xray_preview(&mut self, effects: &mut Vec<Effect>) {
        self.request_task_preview(effects);
        if !self.config.xray_preview {
            return;
        }
        let text = self.editor.text();
        let globs = xray::extract_globs(text);
        let names = xray::extract_var_names(text);
        let cwd = self.last_meta.cwd.clone();
        let answered = self
            .xray
            .globs_answered
            .as_ref()
            .is_some_and(|(asked_cwd, asked)| *asked_cwd == cwd && *asked == globs);
        if !globs.is_empty() && !cwd.is_empty() && !answered {
            self.xray.globs_pending = Some((self.generation, cwd.clone(), globs.clone()));
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source: SourceId::XRay,
                kind: QueryKind::Preview { cwd, globs },
            }));
        }
        if !names.is_empty() && self.xray.vars_answered.as_ref() != Some(&names) {
            self.xray.vars_pending = Some((self.generation, names.clone()));
            effects.push(Effect::SendShell(ShellRequest::Vars {
                generation: self.generation,
                names,
            }));
        }
    }

    /// Accepts glob previews answering the outstanding query.
    pub(super) fn on_glob_previews(
        &mut self,
        generation: Generation,
        previews: Vec<GlobPreview>,
        effects: &mut Vec<Effect>,
    ) {
        let Some((asked, cwd, patterns)) = self.xray.globs_pending.take() else {
            return;
        };
        if asked != generation {
            self.xray.globs_pending = Some((asked, cwd, patterns));
            return;
        }
        self.xray.globs = previews
            .into_iter()
            .filter(|preview| patterns.contains(&preview.pattern))
            .collect();
        self.xray.globs_answered = Some((cwd, patterns));
        self.redraw(effects);
    }

    /// Accepts variable states answering the outstanding `vars` request.
    ///
    /// Only names that were asked for are kept, so a confused or hostile
    /// reply cannot inject arbitrary entries.
    pub(super) fn on_var_states(
        &mut self,
        generation: Generation,
        states: Vec<VarPreview>,
        effects: &mut Vec<Effect>,
    ) {
        if generation != self.generation || self.session.mode() != Mode::Prompt {
            return;
        }
        let Some((asked, names)) = self.xray.vars_pending.take() else {
            return;
        };
        if asked != generation {
            self.xray.vars_pending = Some((asked, names));
            return;
        }
        let mut accepted: Vec<VarPreview> = Vec::with_capacity(names.len());
        for state in states {
            if names.contains(&state.name) && !accepted.iter().any(|v| v.name == state.name) {
                accepted.push(state);
            }
        }
        self.xray.vars = accepted;
        self.xray.vars_answered = Some(names);
        self.redraw(effects);
    }

    /// Adds X-Ray content to `base`, synthesizing an `X-Ray` panel when the
    /// command is unknown but there is something to show.
    pub(super) fn with_xray(&self, base: Option<InfoView>) -> Option<InfoView> {
        let text = self.editor.text();
        let risk = self.xray.risk.clone();
        let (globs, vars) = if self.config.xray_preview {
            let patterns = xray::extract_globs(text);
            let names = xray::extract_var_names(text);
            let globs: Vec<GlobPreview> = self
                .xray
                .globs
                .iter()
                .filter(|preview| patterns.contains(&preview.pattern))
                .cloned()
                .collect();
            let vars: Vec<VarPreview> = self
                .xray
                .vars
                .iter()
                .filter(|var| names.contains(&var.name))
                .cloned()
                .collect();
            (globs, vars)
        } else {
            (Vec::new(), Vec::new())
        };
        if self.config.xray_preview
            && let Some(preview) = self.task_preview()
        {
            return Some(InfoView {
                title: if preview.boundary().is_some() {
                    format!("Partial · {} · Task X-Ray", preview.source)
                } else {
                    format!("Task X-Ray · {}", preview.source)
                },
                summary: preview.script.lines().collect::<Vec<_>>().join("  →  "),
                risk,
                ..InfoView::default()
            });
        }
        if risk.is_empty() && globs.is_empty() && vars.is_empty() {
            return base;
        }
        let mut info = base.unwrap_or_else(|| InfoView {
            title: XRAY_TITLE.to_owned(),
            ..InfoView::default()
        });
        info.risk = risk;
        info.globs = globs;
        info.vars = vars;
        Some(info)
    }
}
