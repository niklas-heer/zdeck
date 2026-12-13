//! Plugin status and non-modal repository plugin trust review.
//!
//! Repository plugins awaiting review only ever surface as a status badge.
//! The `Trust` overlay opens solely on an explicit `Alt-P`, defaults to
//! `Deny`, and its `Enter` emits [`Effect::ResolvePluginTrust`] instead of
//! submitting anything to the shell. Typeahead `Enter` therefore can never
//! approve a plugin by accident.

use super::Deck;
use crate::overlay::OverlayState;
use crate::proto::{Effect, Mode, OverlayKind, PluginStatus, TrustDecision};

/// Hint shown by `Alt-P` when no repository plugin awaits review.
const NO_PENDING_HINT: &str = "no repository plugins awaiting review";

impl Deck {
    /// Update task discovery for the next picker or typed command on plugin reload.
    pub fn set_task_providers(&mut self, enabled: bool, prefixes: Vec<String>) {
        self.config.task_picker_enabled = enabled;
        self.config.task_prefixes = prefixes;
    }

    /// Applies a plugin status snapshot from the host.
    ///
    /// An open `Trust` overlay is rebuilt (selection back on `Deny`) when the
    /// pending set changed, and closed once nothing is pending. Nothing here
    /// ever opens the overlay.
    pub(super) fn on_plugins(&mut self, status: PluginStatus, effects: &mut Vec<Effect>) {
        self.config.plugins_enabled = status.active;
        self.task_manifest_cwd = status.task_manifest_cwd;
        self.plugin_notices = status.notices;
        if status.pending_trust != self.pending_trust {
            self.pending_trust = status.pending_trust;
            if self
                .overlay
                .as_ref()
                .is_some_and(|overlay| overlay.kind() == OverlayKind::Trust)
            {
                if self.pending_trust.is_empty() {
                    self.close_overlay(effects, false);
                } else {
                    self.overlay = Some(OverlayState::trust(&self.pending_trust));
                }
            }
        }
        self.redraw_if_prompt(effects);
    }

    /// Asks the host to rescan plugins once per prompt working directory.
    pub(super) fn maybe_sync_plugins(&mut self, effects: &mut Vec<Effect>) {
        if self.session.mode() != Mode::Prompt || self.last_meta.cwd.is_empty() {
            return;
        }
        if self.plugins_synced_cwd.as_deref() == Some(self.last_meta.cwd.as_str()) {
            return;
        }
        self.plugins_synced_cwd = Some(self.last_meta.cwd.clone());
        effects.push(Effect::SyncPlugins {
            cwd: self.last_meta.cwd.clone(),
        });
    }

    /// Opens the `Alt-P` trust review with `Deny` selected.
    pub(super) fn open_trust_overlay(&mut self, effects: &mut Vec<Effect>) {
        if !self.prepare_overlay(effects) {
            return;
        }
        let mut overlay = OverlayState::trust(&self.pending_trust);
        if self.pending_trust.is_empty() {
            let hint = if self.plugin_notices.is_empty() {
                NO_PENDING_HINT.to_owned()
            } else {
                self.plugin_notices.join(" · ")
            };
            overlay.set_empty_hint(Some(hint));
        }
        self.overlay = Some(overlay);
        self.bump_generation(effects);
        self.redraw(effects);
    }

    /// Forwards an accepted decision to the host and drops the plugin locally.
    pub(super) fn resolve_trust(
        &mut self,
        id: String,
        decision: TrustDecision,
        effects: &mut Vec<Effect>,
    ) {
        self.pending_trust.retain(|plugin| plugin.id != id);
        effects.push(Effect::ResolvePluginTrust { id, decision });
    }

    /// Short status badge: pending reviews first, then plugin notices.
    pub(super) fn plugin_badge(&self) -> Option<String> {
        let pending = self.pending_trust.len();
        if pending > 0 {
            let plural = if pending == 1 { "" } else { "s" };
            return Some(format!("{pending} repo plugin{plural} [Alt-P]"));
        }
        let notices = self.plugin_notices.len();
        (notices > 0).then(|| {
            let plural = if notices == 1 { "" } else { "s" };
            format!("{notices} plugin notice{plural} [Alt-P]")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::OverlayAccept;
    use crate::proto::{DeckConfig, Event, PendingTrustPlugin, Seq, ShellFrame, ShellMeta, Size};

    const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";

    fn marker(body: &str) -> Vec<u8> {
        format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
    }

    fn state(seq: u64, cwd: &str) -> Event {
        Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(seq),
            cwd: cwd.into(),
            ..ShellMeta::default()
        }))
    }

    fn booted() -> (Deck, Vec<Effect>) {
        let config = DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: false,
            home: Some("/home/me".into()),
            ..DeckConfig::default()
        };
        let mut deck = Deck::new(config, Size::new(80, 24));
        let mut fx = Vec::new();
        deck.handle(state(1, "/home/me/work"), &mut fx);
        deck.handle(Event::Pty(marker("end;1;0;1000.000000")), &mut fx);
        deck.handle(Event::Pty(marker("ready;1")), &mut fx);
        deck.handle(
            Event::Shell(ShellFrame::Sync {
                typeahead: Vec::new(),
            }),
            &mut fx,
        );
        deck.handle(Event::Stdin(b"\x1b[5;1R".to_vec()), &mut fx);
        assert_eq!(deck.mode(), Mode::Prompt);
        (deck, fx)
    }

    fn pending(name: &str) -> PendingTrustPlugin {
        PendingTrustPlugin {
            id: format!("/repo/.git::.zdeck/plugins/{name}.mr::abcdef0123456789"),
            repo_root: "/repo".into(),
            rel_path: format!(".zdeck/plugins/{name}.mr"),
            source_sha256: "abcdef0123456789".into(),
            commands: vec![name.into()],
            capabilities: vec!["git_branches".into()],
            reads: vec!["package.json".into()],
            permission_diff: None,
        }
    }

    fn with_pending(deck: &mut Deck, names: &[&str]) -> Vec<Effect> {
        let mut fx = Vec::new();
        deck.handle(
            Event::Plugins(PluginStatus {
                active: true,
                loaded_count: 0,
                task_manifest_cwd: None,
                pending_trust: names.iter().map(|name| pending(name)).collect(),
                notices: Vec::new(),
            }),
            &mut fx,
        );
        fx
    }

    fn keys(deck: &mut Deck, bytes: &[u8]) -> Vec<Effect> {
        let mut fx = Vec::new();
        deck.handle(Event::Stdin(bytes.to_vec()), &mut fx);
        fx
    }

    fn resolutions(fx: &[Effect]) -> Vec<(String, TrustDecision)> {
        fx.iter()
            .filter_map(|effect| match effect {
                Effect::ResolvePluginTrust { id, decision } => Some((id.clone(), *decision)),
                _ => None,
            })
            .collect()
    }

    fn submits_or_decides(fx: &[Effect]) -> bool {
        fx.iter().any(|effect| {
            matches!(
                effect,
                Effect::SendShell(_) | Effect::WritePty(_) | Effect::ResolvePluginTrust { .. }
            )
        })
    }

    #[test]
    fn initial_prompt_and_new_cwd_request_one_plugin_sync_each() {
        let (mut deck, fx) = booted();
        let syncs = |fx: &[Effect]| {
            fx.iter()
                .filter(|effect| matches!(effect, Effect::SyncPlugins { .. }))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            syncs(&fx),
            vec![Effect::SyncPlugins {
                cwd: "/home/me/work".into()
            }]
        );
        let mut fx = Vec::new();
        deck.handle(state(1, "/home/me/work"), &mut fx);
        assert!(syncs(&fx).is_empty(), "same cwd must not resync");
        deck.handle(state(2, "/home/me/other"), &mut fx);
        assert_eq!(
            syncs(&fx),
            vec![Effect::SyncPlugins {
                cwd: "/home/me/other".into()
            }]
        );
    }

    #[test]
    fn pending_trust_shows_badge_but_never_opens_overlay_or_steals_enter() {
        let (mut deck, _) = booted();
        keys(&mut deck, b"echo hi");
        let fx = with_pending(&mut deck, &["deploy"]);
        assert!(
            deck.overlay().is_none(),
            "plugin status must never auto-open"
        );
        assert!(!submits_or_decides(&fx));
        assert_eq!(
            deck.view().status.plugin_badge.as_deref(),
            Some("1 repo plugin [Alt-P]")
        );
        assert!(deck.config().plugins_enabled);

        let fx = keys(&mut deck, b"\r");
        assert!(resolutions(&fx).is_empty(), "Enter must not decide trust");
        assert!(
            fx.iter()
                .any(|effect| matches!(effect, Effect::SendShell(_)))
        );
        assert_eq!(deck.submitted_text(), "echo hi");
        assert_eq!(deck.pending_trust().len(), 1);
    }

    #[test]
    fn alt_p_opens_trust_review_defaulting_to_deny() {
        let (mut deck, _) = booted();
        with_pending(&mut deck, &["deploy", "lint"]);
        keys(&mut deck, b"\x1bp");
        let overlay = deck.overlay().expect("Alt-P opens the trust overlay");
        assert_eq!(overlay.kind(), OverlayKind::Trust);
        assert_eq!(overlay.visible_count(), 6);
        assert_eq!(
            overlay.accept(),
            Some(OverlayAccept::ResolveTrust {
                id: pending("deploy").id,
                decision: TrustDecision::Deny,
            })
        );
        let view = overlay.to_view(10);
        let first = view.rows.first().expect("rows");
        assert!(first.primary.starts_with("Deny · .zdeck/plugins/deploy.mr"));
        let details = first.secondary.as_deref().unwrap_or_default();
        assert!(details.contains("sha abcdef012345"));
        assert!(details.contains("cmds deploy"));
        assert!(details.contains("caps git_branches"));
        assert!(details.contains("reads package.json"));

        // Typing never edits the review or the prompt.
        keys(&mut deck, b"y");
        assert_eq!(deck.overlay().map(OverlayState::query), Some(""));
        assert_eq!(deck.editor_text(), "");
    }

    #[test]
    fn esc_dismisses_without_deciding() {
        let (mut deck, _) = booted();
        with_pending(&mut deck, &["deploy"]);
        keys(&mut deck, b"\x1bp");
        let mut fx = keys(&mut deck, b"\x1b");
        deck.handle(
            Event::Timer(crate::proto::TimerId::ESC_DISAMBIGUATE),
            &mut fx,
        );
        assert!(deck.overlay().is_none());
        assert_eq!(resolutions(&fx), Vec::new());
        assert_eq!(deck.pending_trust().len(), 1);
        assert_eq!(
            deck.view().status.plugin_badge.as_deref(),
            Some("1 repo plugin [Alt-P]")
        );
    }

    #[test]
    fn enter_resolves_selected_choice_without_submitting() {
        let (mut deck, _) = booted();
        keys(&mut deck, b"ls");
        with_pending(&mut deck, &["deploy"]);
        keys(&mut deck, b"\x1bp");
        keys(&mut deck, b"\x1b[B");
        let fx = keys(&mut deck, b"\r");
        assert_eq!(
            resolutions(&fx),
            vec![(pending("deploy").id, TrustDecision::AllowSession)]
        );
        assert!(
            !fx.iter()
                .any(|effect| matches!(effect, Effect::SendShell(_)))
        );
        assert!(deck.overlay().is_none());
        assert_eq!(deck.mode(), Mode::Prompt);
        assert_eq!(deck.editor_text(), "ls");
        assert_eq!(deck.pending_trust().len(), 0);
        assert_eq!(deck.view().status.plugin_badge, None);
    }

    #[test]
    fn enter_on_default_row_denies() {
        let (mut deck, _) = booted();
        with_pending(&mut deck, &["deploy"]);
        keys(&mut deck, b"\x1bp");
        let fx = keys(&mut deck, b"\r");
        assert_eq!(
            resolutions(&fx),
            vec![(pending("deploy").id, TrustDecision::Deny)]
        );
    }

    #[test]
    fn status_update_resets_open_review_to_deny_and_closes_when_empty() {
        let (mut deck, _) = booted();
        with_pending(&mut deck, &["deploy"]);
        keys(&mut deck, b"\x1bp\x1b[B\x1b[B");
        with_pending(&mut deck, &["deploy", "lint"]);
        let overlay = deck.overlay().expect("still open");
        assert!(matches!(
            overlay.accept(),
            Some(OverlayAccept::ResolveTrust {
                decision: TrustDecision::Deny,
                ..
            })
        ));
        with_pending(&mut deck, &[]);
        assert!(deck.overlay().is_none());
    }

    #[test]
    fn notices_show_compact_badge() {
        let (mut deck, _) = booted();
        let mut fx = Vec::new();
        deck.handle(
            Event::Plugins(PluginStatus {
                active: false,
                loaded_count: 0,
                task_manifest_cwd: None,
                pending_trust: Vec::new(),
                notices: vec!["a".into(), "b".into()],
            }),
            &mut fx,
        );
        assert_eq!(
            deck.view().status.plugin_badge.as_deref(),
            Some("2 plugin notices [Alt-P]")
        );
        assert!(!deck.config().plugins_enabled);
        keys(&mut deck, b"\x1bp");
        assert_eq!(deck.overlay().expect("opens").empty_hint(), Some("a · b"));
    }

    #[test]
    fn alt_p_without_pending_shows_hint() {
        let (mut deck, _) = booted();
        keys(&mut deck, b"\x1bp");
        let overlay = deck.overlay().expect("opens");
        assert_eq!(overlay.empty_hint(), Some(NO_PENDING_HINT));
        let fx = keys(&mut deck, b"\r");
        assert_eq!(resolutions(&fx), Vec::new());
        assert!(deck.overlay().is_none());
    }
}
