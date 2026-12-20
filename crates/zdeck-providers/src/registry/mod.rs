//! Offline registry of Morrow plugin bundles shipped inside the `zdeck` binary.
//!
//! Each [`RegistryEntry`] groups the Morrow files one workflow needs: a
//! completer plugin (command help in its menu descriptions, and optionally
//! `Alt-T` tasks through `TASK_PREFIX`), status bar widgets, and diagnostic
//! parsers ([`crate::diagnostics`]). Every file uses an existing zdeck
//! interface, so an installed file behaves exactly like one the user wrote.
//!
//! This module is offline and side-effect free: it never downloads, writes,
//! or reads files. [`preview`] compiles and statically audits every file of an
//! entry so a caller can show what it may do before asking for consent; the
//! CLI owns the actual install.

use morrow::{FuzzOptions, SourceId, TestReport};
use morrow_syntax::TokenKind;

use crate::diagnostics::{DiagnosticParser, test_parser_source};
use crate::plugin::{
    Capability, CapabilityPolicy, PluginLimits, check_plugin_source_with_origin, test_plugin_source,
};
use crate::widgets::{Widget, test_widget_run};

/// What one bundled file plugs into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComponentKind {
    /// Completer plugin: menu rows with help text, optionally `Alt-T` tasks.
    Completer,
    /// Pure status bar widget.
    Widget,
    /// Pure diagnostic parser for command output.
    DiagnosticParser,
}

impl ComponentKind {
    /// Lowercase label used in reports and JSON: `completer`, `widget`, `diagnostics`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Completer => "completer",
            Self::Widget => "widget",
            Self::DiagnosticParser => "diagnostics",
        }
    }

    /// Directory name, relative to the zdeck config directory, this kind installs into.
    #[must_use]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Completer => "plugins",
            Self::Widget => "widgets",
            Self::DiagnosticParser => "diagnostics",
        }
    }

    /// Every kind, in label order.
    pub const ALL: [Self; 3] = [Self::Completer, Self::Widget, Self::DiagnosticParser];

    /// Kind named by `label`: `completer`, `widget`, or `diagnostics`.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.label() == label)
    }

    /// Function this kind's interface requires a file to export.
    #[must_use]
    pub const fn export(self) -> &'static str {
        match self {
            Self::Completer => "complete",
            Self::Widget => "status",
            Self::DiagnosticParser => "diagnose",
        }
    }

    /// Kind of a Morrow source, from the one required export it defines.
    ///
    /// Reads Morrow tokens, so strings and comments never count, and looks
    /// for a top-level `pub fn complete`, `pub fn status`, or `pub fn
    /// diagnose` (`pub pure fn` counts too). Returns `None` when the source
    /// defines none or more than one of them.
    #[must_use]
    pub fn detect(source: &str) -> Option<Self> {
        let exports = top_level_pub_fns(source);
        let mut found = Self::ALL
            .into_iter()
            .filter(|kind| exports.iter().any(|name| name == kind.export()));
        let kind = found.next()?;
        found.next().is_none().then_some(kind)
    }
}

/// Names of the public functions `source` declares outside any block.
///
/// `expect pub fn` lines declare an interface, not an export, so they are
/// skipped. Lexer errors are ignored: the compiler reports them later.
fn top_level_pub_fns(source: &str) -> Vec<String> {
    let mut diagnostics = Vec::new();
    let tokens = morrow_syntax::lex(SourceId(0), source, &mut diagnostics);
    let kinds: Vec<&TokenKind> = tokens
        .iter()
        .map(|token| &token.kind)
        .filter(|kind| !matches!(kind, TokenKind::Newline | TokenKind::Comment(_)))
        .collect();
    let mut names = Vec::new();
    let mut depth = 0_usize;
    let mut previous: Option<&TokenKind> = None;
    for (at, kind) in kinds.iter().enumerate() {
        match kind {
            TokenKind::LBrace => depth = depth.saturating_add(1),
            TokenKind::RBrace => depth = depth.saturating_sub(1),
            TokenKind::Pub if depth == 0 && !is_ident(previous, "expect") => {
                let rest = kinds.get(at.saturating_add(1)..).unwrap_or_default();
                let rest = match rest {
                    [TokenKind::Ident(word), tail @ ..] if word == "pure" => tail,
                    _ => rest,
                };
                if let [TokenKind::Fn, TokenKind::Ident(name), ..] = rest {
                    names.push(name.clone());
                }
            }
            _ => {}
        }
        previous = Some(kind);
    }
    names
}

fn is_ident(kind: Option<&TokenKind>, word: &str) -> bool {
    matches!(kind, Some(TokenKind::Ident(name)) if name == word)
}

/// One Morrow file in a registry entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Component {
    /// What the file plugs into.
    pub kind: ComponentKind,
    /// File name written on install, such as `kubernetes.mr`. Its stem is the
    /// plugin or widget name zdeck uses.
    pub file: &'static str,
    /// One-line description of what the file adds.
    pub summary: &'static str,
    /// Morrow source.
    pub source: &'static str,
}

impl Component {
    /// File stem, such as `kube_context` for `kube_context.mr`.
    #[must_use]
    pub fn stem(&self) -> &'static str {
        self.file.strip_suffix(".mr").unwrap_or(self.file)
    }
}

/// One installable bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryEntry {
    /// Install name, such as `kubernetes`.
    pub name: &'static str,
    /// Bundle version. Bumped when any file changes.
    pub version: &'static str,
    /// One-line summary shown by `zdeck plugins browse`.
    pub summary: &'static str,
    /// Search keywords.
    pub tags: &'static [&'static str],
    /// Files in install order.
    pub components: &'static [Component],
}

impl RegistryEntry {
    /// Files of `kind`.
    pub fn components_of(&self, kind: ComponentKind) -> impl Iterator<Item = &Component> {
        self.components.iter().filter(move |c| c.kind == kind)
    }

    /// Whether `query` (lowercased) appears in the name, summary, or a tag.
    #[must_use]
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_ascii_lowercase();
        query.is_empty()
            || self.name.contains(&query)
            || self.summary.to_ascii_lowercase().contains(&query)
            || self.tags.iter().any(|tag| tag.contains(&query))
    }
}

/// Every bundled entry, sorted by name.
pub const REGISTRY: &[RegistryEntry] = &[
    RegistryEntry {
        name: "docker",
        version: "1.0.0",
        summary: "Docker command help, Compose service tasks, and Dockerfile build errors",
        tags: &["docker", "compose", "containers", "podman", "dockerfile"],
        components: &[
            Component {
                kind: ComponentKind::Completer,
                file: "docker_tasks.mr",
                summary: "explains docker subcommands and run/build/exec/logs flags; adds `docker compose up <service>` tasks to Alt-T",
                source: include_str!("../../registry/plugins/docker_tasks.mr"),
            },
            Component {
                kind: ComponentKind::DiagnosticParser,
                file: "docker_build.mr",
                summary: "points BuildKit failures, parse errors, and build-check warnings at Dockerfile lines",
                source: include_str!("../../registry/diagnostics/docker_build.mr"),
            },
        ],
    },
    RegistryEntry {
        name: "git-workflows",
        version: "1.0.0",
        summary: "Git branch workflow help, a protected-branch status widget, and conflict diagnostics",
        tags: &["git", "branch", "rebase", "merge", "conflict", "vcs"],
        components: &[
            Component {
                kind: ComponentKind::Completer,
                file: "git_workflows.mr",
                summary: "explains rebase/stash/worktree/bisect workflows and safer flags; completes branches and remotes",
                source: include_str!("../../registry/plugins/git_workflows.mr"),
            },
            Component {
                kind: ComponentKind::Widget,
                file: "git_branch_guard.mr",
                summary: "shows the branch and warns on main, master, trunk, develop, or release/*",
                source: include_str!("../../registry/widgets/git_branch_guard.mr"),
            },
            Component {
                kind: ComponentKind::DiagnosticParser,
                file: "git_conflicts.mr",
                summary: "finds merge conflicts, rejected pushes, and fatal errors with the file to fix",
                source: include_str!("../../registry/diagnostics/git_conflicts.mr"),
            },
        ],
    },
    RegistryEntry {
        name: "kubernetes",
        version: "1.0.0",
        summary: "kubectl help, resource types, output formats, and a context warning widget",
        tags: &["kubernetes", "k8s", "kubectl", "cluster", "helm"],
        components: &[
            Component {
                kind: ComponentKind::Completer,
                file: "kubernetes.mr",
                summary: "explains kubectl subcommands; completes resource types, -o formats, and common flags (pure)",
                source: include_str!("../../registry/plugins/kubernetes.mr"),
            },
            Component {
                kind: ComponentKind::Widget,
                file: "kube_context.mr",
                summary: "shows the active context and warns when it looks like production",
                source: include_str!("../../registry/widgets/kube_context.mr"),
            },
        ],
    },
];

/// Entry named exactly `name`.
#[must_use]
pub fn find(name: &str) -> Option<&'static RegistryEntry> {
    REGISTRY.iter().find(|entry| entry.name == name)
}

/// Entries whose name, summary, or tags contain `query`; all entries for an empty query.
#[must_use]
pub fn search(query: &str) -> Vec<&'static RegistryEntry> {
    REGISTRY
        .iter()
        .filter(|entry| entry.matches(query))
        .collect()
}

/// Bundled diagnostic parser whose file stem or file name is `name`, such as `git_conflicts`.
#[must_use]
pub fn find_diagnostic_parser(name: &str) -> Option<&'static Component> {
    REGISTRY
        .iter()
        .flat_map(|entry| entry.components_of(ComponentKind::DiagnosticParser))
        .find(|component| component.stem() == name || component.file == name)
}

/// What one file may do, from static analysis only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentPreview {
    /// What the file plugs into.
    pub kind: ComponentKind,
    /// File name written on install.
    pub file: &'static str,
    /// One-line description.
    pub summary: &'static str,
    /// Host functions the file can reach, such as `zdeck.git_branches`. Empty means pure.
    pub may_call: Vec<String>,
    /// Reachable capabilities the given policy does not allow. The file would
    /// install but fail to load until the user allows them.
    pub needs_opt_in: Vec<Capability>,
    /// Declared `COMMANDS` routing list, if any.
    pub commands: Option<Vec<String>>,
    /// Declared `READS` project files.
    pub reads: Vec<String>,
    /// Declared `TASK_PREFIX`, when the file adds `Alt-T` tasks.
    pub task_prefix: Option<Vec<String>>,
}

impl ComponentPreview {
    /// Whether the file can call no host function at all.
    #[must_use]
    pub const fn is_pure(&self) -> bool {
        self.may_call.is_empty()
    }
}

/// Policy allowing every capability, so a preview reports what a file *can*
/// reach rather than failing on the first denial.
fn audit_everything() -> CapabilityPolicy {
    CapabilityPolicy {
        allowed: [
            Capability::GitBranches,
            Capability::GitRemotes,
            Capability::Env,
            Capability::ReadProjectFile,
            Capability::SshHosts,
        ]
        .into_iter()
        .collect(),
        allowed_env: std::collections::BTreeSet::new(),
        require_declared_reads: true,
    }
}

/// Compiles and statically audits every file of `entry` without running it.
///
/// `policy` is the user's configured plugin policy; capabilities it does not
/// allow are reported in [`ComponentPreview::needs_opt_in`].
///
/// # Errors
///
/// Returns a message naming the file when a bundled file fails to compile or
/// breaks its interface contract. That is a zdeck bug, and installing must
/// stop.
pub fn preview(
    entry: &RegistryEntry,
    policy: &CapabilityPolicy,
    limits: &PluginLimits,
) -> Result<Vec<ComponentPreview>, String> {
    entry
        .components
        .iter()
        .map(|component| preview_component(component, policy, limits))
        .collect()
}

fn preview_component(
    component: &Component,
    policy: &CapabilityPolicy,
    limits: &PluginLimits,
) -> Result<ComponentPreview, String> {
    let mut out = ComponentPreview {
        kind: component.kind,
        file: component.file,
        summary: component.summary,
        may_call: Vec::new(),
        needs_opt_in: Vec::new(),
        commands: None,
        reads: Vec::new(),
        task_prefix: None,
    };
    let fail = |err: String| format!("bundled {} is broken: {err}", component.file);
    match component.kind {
        ComponentKind::Completer => {
            let audit = check_plugin_source_with_origin(
                component.stem(),
                component.source,
                None,
                &audit_everything(),
                limits,
            )
            .map_err(|err| fail(err.human_message()))?;
            out.needs_opt_in = audit
                .capabilities
                .iter()
                .copied()
                .filter(|cap| !policy.allowed.contains(cap))
                .collect();
            out.may_call = audit.may_call;
            out.commands = audit.commands;
            out.reads = audit.reads;
            out.task_prefix = audit.task_prefix;
        }
        ComponentKind::Widget => {
            Widget::compile(component.source).map_err(fail)?;
        }
        ComponentKind::DiagnosticParser => {
            let parser =
                DiagnosticParser::compile(component.stem(), component.source).map_err(fail)?;
            out.commands = parser.commands().map(<[String]>::to_vec);
        }
    }
    Ok(out)
}

/// Runs the Morrow `test` blocks of a bundled file.
///
/// # Errors
///
/// Returns a message when the file fails to compile.
pub fn run_component_tests(
    component: &Component,
    limits: &PluginLimits,
) -> Result<TestReport, String> {
    match component.kind {
        ComponentKind::Completer => test_plugin_source(component.stem(), component.source, limits)
            .map_err(|err| err.human_message()),
        ComponentKind::DiagnosticParser => test_parser_source(component.source),
        ComponentKind::Widget => {
            test_widget_run(component.source, None, &FuzzOptions::sample()).map(|run| run.report)
        }
    }
}
