//! Acceptance tests for the shell-trait seam in [`DeckConfig`]: the defaults
//! keep Zsh behavior, and the Bash traits change only echo stripping, sync
//! timing, and continuation aborts.

use zdeck_core::{Deck, DeckConfig, Effect, Event, Mode, ShellFrame, ShellRequest, Size};

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";
const NO_REQUESTS: [ShellRequest; 0] = [];

fn marker(body: &str) -> Vec<u8> {
    format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
}

fn end(seq: u64) -> Vec<u8> {
    marker(&format!("end;{seq};0;1000.000000"))
}

fn ready(seq: u64) -> Vec<u8> {
    marker(&format!("ready;{seq}"))
}

struct H {
    deck: Deck,
}

impl H {
    fn new(bash: bool) -> Self {
        let mut config = DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: false,
            ..DeckConfig::default()
        };
        if bash {
            config.set_bash_traits();
        }
        Self {
            deck: Deck::new(config, Size::new(80, 24)),
        }
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        effects
    }

    fn pty(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Pty(bytes.to_vec()))
    }

    fn stdin(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Stdin(bytes.to_vec()))
    }

    /// Runs `end`, `ready`, `Sync`, and the cursor report for `seq`.
    fn cycle(&mut self, seq: u64) {
        self.pty(&end(seq));
        self.pty(&ready(seq));
        self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        self.stdin(b"\x1b[5;1R");
        assert_eq!(self.deck.mode(), Mode::Prompt);
    }
}

fn requests(effects: &[Effect]) -> Vec<ShellRequest> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::SendShell(request) => Some(request.clone()),
            _ => None,
        })
        .collect()
}

fn terminal_bytes(effects: &[Effect]) -> Vec<u8> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::WriteTerminal(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn pty_bytes(effects: &[Effect]) -> Vec<u8> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::WritePty(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn seed_requests() -> Vec<ShellRequest> {
    vec![
        ShellRequest::Sync,
        ShellRequest::Names,
        ShellRequest::History { limit: 500 },
    ]
}

#[test]
fn defaults_describe_zsh() {
    let config = DeckConfig::default();
    assert!(config.strip_after_echo);
    assert!(!config.defer_sync_to_ready);
    assert!(!config.abort_via_ctrl_c);

    let mut bash = DeckConfig::default();
    bash.set_bash_traits();
    assert!(!bash.strip_after_echo);
    assert!(bash.defer_sync_to_ready);
    assert!(bash.abort_via_ctrl_c);
}

#[test]
fn zsh_requests_sync_on_end() {
    let mut h = H::new(false);
    assert_eq!(requests(&h.pty(&end(1))), seed_requests());
    assert_eq!(requests(&h.pty(&ready(1))), NO_REQUESTS);
}

#[test]
fn bash_defers_sync_until_first_ready_and_ignores_duplicates() {
    let mut h = H::new(true);
    assert_eq!(requests(&h.pty(&end(1))), NO_REQUESTS);
    assert_eq!(h.deck.mode(), Mode::Syncing);
    assert_eq!(requests(&h.pty(&ready(1))), seed_requests());
    // Bash redraws the prompt after `bind -x`, repeating `ready`.
    assert_eq!(requests(&h.pty(&ready(1))), NO_REQUESTS);
    h.feed(Event::Shell(ShellFrame::Sync {
        typeahead: Vec::new(),
    }));
    h.stdin(b"\x1b[5;1R");
    assert_eq!(h.deck.mode(), Mode::Prompt);

    // The next cycle requests `Sync` again but not the one-time history seed.
    h.stdin(b"true\r");
    h.pty(&marker("start;2;1001.0"));
    assert_eq!(requests(&h.pty(&end(2))), NO_REQUESTS);
    assert_eq!(requests(&h.pty(&ready(2))), vec![ShellRequest::Sync]);
}

#[test]
fn bash_state_frame_does_not_request_names_before_ready() {
    let mut h = H::new(true);
    h.pty(&end(1));
    let fx = h.feed(Event::Shell(ShellFrame::State(zdeck_core::ShellMeta {
        seq: zdeck_core::Seq(1),
        cwd: "/home/me".into(),
        names_stamp: 7,
        ..zdeck_core::ShellMeta::default()
    })));
    assert_eq!(requests(&fx), NO_REQUESTS);
    assert_eq!(requests(&h.pty(&ready(1))), seed_requests());
}

#[test]
fn zsh_strips_newline_after_echo_but_bash_keeps_it() {
    for (bash, expected) in [(false, &b"hi\r\n"[..]), (true, &b"\r\nhi\r\n"[..])] {
        let mut h = H::new(bash);
        h.cycle(1);
        h.stdin(b"echo; echo hi\r");
        let mut bytes = marker("echoed");
        bytes.extend_from_slice(b"\r\nhi\r\n");
        assert_eq!(terminal_bytes(&h.pty(&bytes)), expected, "bash={bash}");
    }
}

#[test]
fn continuation_abort_uses_frame_for_zsh_and_ctrl_c_for_bash() {
    let mut zsh = H::new(false);
    zsh.cycle(1);
    zsh.stdin(b"echo hi\r");
    let fx = zsh.pty(&marker("cont"));
    assert_eq!(requests(&fx), vec![ShellRequest::Abort]);
    assert_eq!(pty_bytes(&fx), b"");

    let mut bash = H::new(true);
    bash.cycle(1);
    bash.stdin(b"echo hi\r");
    let fx = bash.pty(&marker("cont"));
    assert_eq!(requests(&fx), NO_REQUESTS);
    assert_eq!(pty_bytes(&fx), b"\x03");
    assert_eq!(bash.deck.mode(), Mode::Submitting);

    // Bash then finishes the aborted cycle and restores the multiline buffer.
    bash.cycle(2);
    assert_eq!(bash.deck.editor_text(), "echo hi\n");
}
