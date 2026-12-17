//! Acceptance tests for fuzzy package completion: recognizing package words,
//! vetting catalog text, score-only matching, menu behavior while a catalog
//! search is open, and the offline package manager specs.

use std::collections::BTreeMap;

use zdeck_core::complete::{
    MatchClass, ScoreMatcher, ascii_char_mask, detect_package_query, is_safe_package_name,
    match_score_only, merge_and_rank, sanitize_package_description,
};
use zdeck_core::info::builtin::lookup;
use zdeck_core::info::builtin_candidates;
use zdeck_core::syntax::cursor_context;
use zdeck_core::{
    Candidate, CandidateKind, CursorPositionKind, Deck, DeckConfig, DrawerView, Effect, Event,
    Generation, Mode, PackageManager, PackageQuery, PackageScope, QueryData, QueryError, QueryKind,
    QueryReply, Seq, ShellFrame, ShellMeta, ShellNames, ShellRequest, Size, SourceId, Suffix,
    TimerId,
};

use PackageManager as M;
use PackageScope as S;

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

fn detect_with(line: &str, names: &ShellNames) -> Option<PackageQuery> {
    detect_package_query(&cursor_context(line, line.len()), names)
}

fn detect(line: &str) -> Option<PackageQuery> {
    detect_with(line, &ShellNames::default())
}

#[track_caller]
fn assert_target(line: &str, manager: PackageManager, scope: PackageScope) {
    let query = detect(line).map(|query| (query.manager, query.scope));
    assert_eq!(query, Some((manager, scope)), "{line:?}");
}

#[track_caller]
fn assert_none(lines: &[&str]) {
    for line in lines {
        assert_eq!(detect(line), None, "{line:?}");
    }
}

fn selected(line: &str) -> Vec<String> {
    let query = detect(line);
    assert!(query.is_some(), "no package query for {line:?}");
    query
        .map(|query| query.already_selected)
        .unwrap_or_default()
}

fn aliases(entries: &[(&str, &str)]) -> ShellNames {
    ShellNames {
        aliases: entries.iter().map(|(name, _)| (*name).to_owned()).collect(),
        alias_values: entries
            .iter()
            .map(|(name, body)| ((*name).to_owned(), (*body).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        ..ShellNames::default()
    }
}

#[test]
fn every_manager_maps_its_operations_to_a_scope() {
    let cases = [
        ("brew install rip", M::Brew, S::Available),
        ("brew info rip", M::Brew, S::Available),
        ("brew install --formula rip", M::Brew, S::Formulae),
        ("brew install --cask rip", M::Brew, S::Casks),
        ("brew uninstall rip", M::Brew, S::Installed),
        ("brew upgrade --formula rip", M::Brew, S::InstalledFormulae),
        ("brew uninstall --cask fire", M::Brew, S::InstalledCasks),
        ("brew untap home", M::Brew, S::Taps),
        ("pacman -S rip", M::Pacman, S::Available),
        ("pacman -Syu rip", M::Pacman, S::Available),
        ("pacman --sync rip", M::Pacman, S::Available),
        ("pacman -Si rip", M::Pacman, S::Available),
        ("pacman -Rns rip", M::Pacman, S::Installed),
        ("pacman -Rs rip", M::Pacman, S::Installed),
        ("pacman -R rip", M::Pacman, S::Installed),
        ("pacman -Qi rip", M::Pacman, S::Installed),
        ("pacman -Ql rip", M::Pacman, S::Installed),
        ("yay -S rip", M::Yay, S::RepoAndAur),
        ("yay -S --aur rip", M::Yay, S::AurOnly),
        ("yay -Sa rip", M::Yay, S::AurOnly),
        ("yay -S --repo rip", M::Yay, S::Available),
        ("yay -Rns rip", M::Yay, S::Installed),
        ("paru -S rip", M::Paru, S::RepoAndAur),
        ("paru -S -a rip", M::Paru, S::AurOnly),
        ("paru -Qi rip", M::Paru, S::Installed),
        ("omarchy pkg add rip", M::OmarchyPkg, S::Available),
        ("omarchy pkg missing rip", M::OmarchyPkg, S::Available),
        ("omarchy pkg present rip", M::OmarchyPkg, S::Available),
        ("omarchy pkg drop rip", M::OmarchyPkg, S::Installed),
        ("omarchy pkg aur add rip", M::OmarchyPkg, S::AurOnly),
        ("omarchy-pkg-add rip", M::OmarchyPkg, S::Available),
        ("omarchy-pkg-aur-add rip", M::OmarchyPkg, S::AurOnly),
        ("omarchy-pkg-drop rip", M::OmarchyPkg, S::Installed),
        ("apt install rip", M::Apt, S::Available),
        ("apt remove rip", M::Apt, S::Installed),
        ("apt-get purge rip", M::Apt, S::Installed),
        ("apt-cache policy rip", M::Apt, S::Available),
        ("apt-mark hold rip", M::Apt, S::Installed),
        ("nala install rip", M::Apt, S::Available),
        ("dnf install rip", M::Dnf, S::Available),
        ("dnf5 remove rip", M::Dnf, S::Installed),
        ("dnf update rip", M::Dnf, S::Installed),
        ("apk add rip", M::Apk, S::Available),
        ("apk del rip", M::Apk, S::Installed),
        ("zypper in rip", M::Zypper, S::Available),
        ("zypper rm rip", M::Zypper, S::Installed),
        ("flatpak install org.moz", M::Flatpak, S::Available),
        ("flatpak install flathub org.moz", M::Flatpak, S::Available),
        ("flatpak uninstall org.moz", M::Flatpak, S::Installed),
        ("flatpak run org.moz", M::Flatpak, S::Installed),
        ("nix profile upgrade rip", M::NixProfile, S::Installed),
        ("nix profile remove rip", M::NixProfile, S::Installed),
    ];
    for (line, manager, scope) in cases {
        assert_target(line, manager, scope);
    }
}

#[test]
fn the_query_is_the_cursor_word_even_when_it_is_empty() {
    assert_eq!(detect("pacman -S ").unwrap().query, "");
    assert_eq!(detect("pacman -S rip").unwrap().query, "rip");

    // With the cursor inside a word, only the text before it counts for
    // detection of earlier operands; later words are not "already selected".
    let line = "apt install rip curl";
    let ctx = cursor_context(line, "apt install rip".len());
    let query = detect_package_query(&ctx, &ShellNames::default()).unwrap();
    assert_eq!(query.query, "rip");
    assert_eq!(query.already_selected, Vec::<String>::new());
}

#[test]
fn wrappers_with_options_and_absolute_paths_are_resolved() {
    for line in [
        "sudo pacman -S rip",
        "sudo -u root pacman -S rip",
        "sudo -uroot pacman -S rip",
        "sudo --user=root pacman -S rip",
        "sudo -E -n pacman -S rip",
        "sudo -- pacman -S rip",
        "doas -u root pacman -S rip",
        "pkexec pacman -S rip",
        "pkexec --user root pacman -S rip",
        "env LANG=C pacman -S rip",
        "LANG=C sudo pacman -S rip",
        "sudo /usr/bin/pacman -S rip",
        "echo done && sudo pacman -S rip",
    ] {
        assert_target(line, M::Pacman, S::Available);
    }
    // The wrapper's own words and other roots are not package positions.
    assert_none(&["sudo pac", "sudo -u ro", "sudo -R /mnt pacman -S rip"]);
}

#[test]
fn simple_aliases_expand_before_detection() {
    let names = aliases(&[
        ("pacs", "sudo pacman -S"),
        ("bi", "brew install --cask"),
        ("p", "pacman"),
    ]);
    let query = detect_with("pacs git rip", &names).unwrap();
    assert_eq!((query.manager, query.scope), (M::Pacman, S::Available));
    assert_eq!(query.already_selected, ["git"]);
    assert_eq!(query.query, "rip");

    assert_eq!(detect_with("bi fire", &names).unwrap().scope, S::Casks);
    assert_eq!(
        detect_with("p -Rns rip", &names).unwrap().scope,
        S::Installed
    );
    assert_eq!(detect("pacs rip"), None, "unknown alias");
}

#[test]
fn separators_and_option_values_are_not_packages() {
    for line in [
        "pacman -S -- rip",
        "pacman -S --needed rip",
        "pacman -S --ignore linux rip",
        "pacman -S --ignore=linux rip",
        "pacman -S --color never rip",
    ] {
        assert_target(line, M::Pacman, S::Available);
        assert_eq!(selected(line), Vec::<String>::new(), "{line:?}");
    }
    assert_target("apt -t stable install rip", M::Apt, S::Available);
    assert_target("apt-get -o APT::Color=0 install rip", M::Apt, S::Available);
    assert_target("dnf --enablerepo testing install rip", M::Dnf, S::Available);
    assert_target("apk add --virtual .build-deps rip", M::Apk, S::Available);
    assert_target("zypper -n in -r oss rip", M::Zypper, S::Available);

    // The cursor is on an option or on an option's value.
    assert_none(&[
        "pacman -S -",
        "pacman -S --nee",
        "pacman -S --ignore li",
        "apt install -t sta",
        "dnf install --enablerepo tes",
        "apk add -t bui",
    ]);
}

#[test]
fn operations_without_catalog_packages_are_left_to_ordinary_completion() {
    assert_none(&[
        // Local files, owners, package groups, repositories, and search text.
        "pacman -U rip",
        "pacman --upgrade rip",
        "pacman -Qo rip",
        "pacman -Qp rip",
        "pacman -Qs rip",
        "pacman -Sl ext",
        "pacman -Ss rip",
        "pacman -Sg bas",
        "pacman -Fy rip",
        "pacman -D rip",
        "pacman rip",
        "yay rip",
        "yay -G rip",
        "brew search rip",
        "brew tap home",
        "brew desc --search rip",
        "brew ins",
        "apt search rip",
        "apt ins",
        "dnf search rip",
        "apk search rip",
        "apk info --who-owns bin",
        "zypper search rip",
        "zypper in -t pattern dev",
        "flatpak search fire",
        "flatpak run org.mozilla.firefox doc",
        "nix profile install nixpkgs#rip",
        "nix run rip",
        "omarchy pkg rip",
        "omarchy pkg install rip",
        "omarchy theme set rip",
        "cargo install rip",
        "git add rip",
        "",
        "pacman",
    ]);
    assert_none(&["pacman -S rip > ou", "pacman -S $PK", "pacman -S rip | gr"]);
}

#[test]
fn other_roots_and_databases_are_not_searched() {
    assert_none(&[
        "pacman --dbpath /tmp/db -S rip",
        "pacman --dbpath=/tmp/db -S rip",
        "pacman -S -b /tmp/db rip",
        "pacman --root /mnt -S rip",
        "pacman -r /mnt -S rip",
        "pacman --sysroot /mnt -S rip",
        "pacman --config /tmp/pacman.conf -S rip",
        "apt -c /tmp/apt.conf install rip",
        "apt -o Dir::State=/tmp install rip",
        "apt-get -o RootDir=/mnt install rip",
        "dnf --installroot /mnt install rip",
        "dnf --installroot=/mnt install rip",
        "apk --root /mnt add rip",
        "apk -p /mnt add rip",
        "zypper --root /mnt in rip",
        "flatpak install --installation=extra org.moz",
        "nix profile remove --profile /tmp/p rip",
    ]);
}

#[test]
fn local_paths_and_package_files_are_not_searched() {
    for word in [
        "./rip",
        "../rip",
        "/tmp/rip",
        "~/rip",
        ".",
        "rip.pkg.tar.zst",
        "rip.deb",
        "rip.rpm",
        "rip.rb",
        "foo/../bar",
    ] {
        assert_none(&[
            &format!("pacman -S {word}"),
            &format!("apt install {word}"),
            &format!("brew install {word}"),
        ]);
    }
}

#[test]
fn already_selected_lists_earlier_packages_once() {
    assert_eq!(selected("pacman -S git curl rip"), ["git", "curl"]);
    assert_eq!(selected("pacman -S git git rip"), ["git"]);
    assert_eq!(selected("apt install git=1:2.4 rip"), ["git"]);
    assert_eq!(selected("apt install ./local.deb git rip"), ["git"]);
    assert_eq!(selected("pacman -S 'a;b' git rip"), ["git"]);
    assert_eq!(selected("omarchy pkg add git rip"), ["git"]);
    assert_eq!(selected("nix profile remove git rip"), ["git"]);
    // A remote is not a package.
    assert_eq!(
        selected("flatpak install flathub org.gimp.GIMP org.moz"),
        ["org.gimp.GIMP"]
    );
}

#[test]
fn repository_prefixes_stay_in_the_query() {
    let query = detect("pacman -S extra/foo").unwrap();
    assert_eq!((query.manager, query.scope), (M::Pacman, S::Available));
    assert_eq!(query.query, "extra/foo");

    let query = detect("yay -S aur/foo").unwrap();
    assert_eq!((query.manager, query.scope), (M::Yay, S::RepoAndAur));
    assert_eq!(query.query, "aur/foo");

    assert_eq!(selected("pacman -S extra/git foo"), ["extra/git"]);
}

// ---------------------------------------------------------------------------
// Names and descriptions
// ---------------------------------------------------------------------------

#[test]
fn real_package_names_are_safe() {
    for name in [
        "ripgrep",
        "gtk+",
        "libstdc++6",
        "g++-12",
        "lib32-glibc",
        "python@3.12",
        "extra/gcc-libs",
        "homebrew/cask/firefox",
        "org.mozilla.firefox",
        "libc6:amd64",
        "R",
        "0ad",
        "ca_root_nss",
    ] {
        assert!(is_safe_package_name(name), "{name:?}");
    }
    assert!(is_safe_package_name(&"a".repeat(128)));
}

#[test]
fn names_that_could_change_the_command_are_rejected() {
    for name in [
        "",
        "foo;reboot",
        "$(reboot)",
        "`reboot`",
        "foo bar",
        "foo\nreboot",
        "foo\treboot",
        "foo\u{1b}[31m",
        "foo|sh",
        "foo&",
        "foo>out",
        "foo*",
        "foo?",
        "[foo]",
        "{a,b}",
        "'foo'",
        "\"foo\"",
        "foo\\",
        "#foo",
        "!foo",
        "~foo",
        "=foo",
        "foo=1",
        "-foo",
        "--overwrite",
        "/etc/passwd",
        "./foo",
        "../foo",
        "foo/../bar",
        "fóo",
        "foo\u{202e}",
    ] {
        assert!(!is_safe_package_name(name), "{name:?}");
    }
    assert!(!is_safe_package_name(&"a".repeat(129)));
}

#[test]
fn descriptions_lose_escapes_controls_and_extra_whitespace() {
    for (raw, clean) in [
        ("", ""),
        ("  \n\t ", ""),
        ("Fast search", "Fast search"),
        ("  Fast\n\n search\t tool ", "Fast search tool"),
        ("\x1b[31mred\x1b[0m text", "red text"),
        ("\x1b]0;title\x07after", "after"),
        ("bell\x07 null\0", "bell null"),
        ("caf\u{e9} \u{202e}evil", "caf\u{e9} evil"),
    ] {
        assert_eq!(sanitize_package_description(raw), clean, "{raw:?}");
    }
}

#[test]
fn descriptions_are_limited_to_160_characters() {
    let exact = "é".repeat(160);
    assert_eq!(sanitize_package_description(&exact), exact);

    let long = sanitize_package_description(&"é".repeat(161));
    assert_eq!(long.chars().count(), 160);
    assert!(long.ends_with("é…"));

    let words = sanitize_package_description(&"word ".repeat(100));
    assert!(words.chars().count() <= 160);
    assert!(words.ends_with("word…") || words.ends_with("wor…"));
}

#[test]
fn sanitized_descriptions_are_stable_and_free_of_controls() {
    let mut seed = 0x9E37_79B9_u64;
    let alphabet: Vec<char> = "ab \n\t\x1b[]0;m\x07é…\u{202e}\u{9b}\\".chars().collect();
    for length in 0..400_usize {
        let raw: String = (0..length)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                alphabet[usize::try_from(seed >> 33).unwrap() % alphabet.len()]
            })
            .collect();
        let clean = sanitize_package_description(&raw);
        assert!(!clean.chars().any(char::is_control), "{raw:?}");
        assert!(!clean.contains("  ") && clean.trim() == clean, "{raw:?}");
        assert!(clean.chars().count() <= 160, "{raw:?}");
        assert_eq!(sanitize_package_description(&clean), clean, "{raw:?}");
    }
}

// ---------------------------------------------------------------------------
// Score-only matching
// ---------------------------------------------------------------------------

const MATCH_NAMES: &[&str] = &[
    "ripgrep",
    "RipGrep",
    "ripgrep-all",
    "libreoffice-fresh",
    "python-requests",
    "extra/gcc-libs",
    "org.mozilla.firefox",
    "gtk+",
    "café-tools",
    "Ünicode",
    "r",
    "",
];

#[test]
fn score_only_matching_finds_what_the_menu_shows_in_the_same_order() {
    for query in [
        "r", "R", "rip", "RIP", "rg", "rga", "pyreq", "gl", "lof", "caf", "café", "ü", "firefox",
        "gcc", "+", "zzz", "ripgrepp",
    ] {
        let mut matcher = ScoreMatcher::new(query);
        let mut scored = Vec::new();
        for name in MATCH_NAMES {
            let score = match_score_only(query, name);
            assert_eq!(matcher.score(name), score, "reused: {query:?} in {name:?}");
            scored.extend(score.map(|score| (*name, score)));
        }

        let items: Vec<Candidate> = MATCH_NAMES.iter().map(|name| package(name)).collect();
        let shown = merge_and_rank(&items, query, &CursorPositionKind::SubcommandOrArg);
        assert_eq!(shown.len(), scored.len(), "{query:?}");
        let order: Vec<(MatchClass, u32)> = shown
            .iter()
            .map(|row| {
                scored
                    .iter()
                    .find(|(name, _)| *name == row.candidate.value)
                    .map_or_else(|| panic!("{query:?} shows {row:?}"), |(_, score)| *score)
            })
            .collect();
        assert!(
            order
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0
                    || (pair[0].0 == pair[1].0 && pair[0].1 >= pair[1].1)),
            "{query:?}: {order:?}"
        );
    }
    assert_eq!(
        match_score_only("ripgrep", "ripgrep").map(|(class, _)| class),
        Some(MatchClass::Exact)
    );
}

#[test]
fn the_character_mask_never_rejects_a_match() {
    for query in ["r", "RG", "pyreq", "café", "+", "gcc-l", "fire.fox"] {
        let wanted = ascii_char_mask(query);
        for name in MATCH_NAMES {
            if match_score_only(query, name).is_some() {
                assert_eq!(
                    ascii_char_mask(name) & wanted,
                    wanted,
                    "{query:?} in {name:?}"
                );
            }
        }
    }
    assert_eq!(ascii_char_mask(""), 0);
    assert_eq!(ascii_char_mask("ABC"), ascii_char_mask("cab"));
    assert_ne!(ascii_char_mask("abc"), ascii_char_mask("abd"));
}

// ---------------------------------------------------------------------------
// Deck behavior
// ---------------------------------------------------------------------------

const NONCE: &str = "7c1d9e2f3a4b5c6d7e8f90a1b2c3d4e5";
const TAB: &[u8] = b"\t";
const BACKSPACE: &[u8] = b"\x7f";

struct H {
    deck: Deck,
    seq: u64,
}

impl H {
    fn boot() -> Self {
        let mut h = Self {
            deck: Deck::new(
                DeckConfig {
                    session_nonce: NONCE.into(),
                    show_info_panel: false,
                    plugins_enabled: true,
                    ..DeckConfig::default()
                },
                Size::new(100, 24),
            ),
            seq: 0,
        };
        h.prompt();
        h.names(ShellNames::default());
        h
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        effects
    }

    fn stdin(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Stdin(bytes.to_vec()))
    }

    /// Reports a finished command and returns to the prompt. The matching
    /// `Names` frame is still outstanding afterwards.
    fn prompt(&mut self) {
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(seq),
            cwd: "/home/me".into(),
            names_stamp: seq,
            ..ShellMeta::default()
        })));
        for body in [format!("end;{seq};0;1000.000000"), format!("ready;{seq}")] {
            self.feed(Event::Pty(
                format!("\x1b]7734;{NONCE};{body}\x07").into_bytes(),
            ));
        }
        self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        self.stdin(b"\x1b[5;1R");
        assert_eq!(self.deck.mode(), Mode::Prompt);
    }

    /// Delivers the names that belong to the latest prompt.
    fn names(&mut self, names: ShellNames) -> Vec<Effect> {
        self.feed(Event::Shell(ShellFrame::Names(names)))
    }

    fn debounce(&mut self) -> Vec<Effect> {
        self.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE))
    }

    /// Types `line` and lets the speculative completion start.
    fn complete(&mut self, line: &str) -> Vec<Effect> {
        self.stdin(line.as_bytes());
        self.debounce()
    }

    fn answer(
        &mut self,
        generation: Generation,
        source: SourceId,
        outcome: Result<QueryData, QueryError>,
    ) {
        self.feed(Event::Query(QueryReply {
            generation,
            source,
            outcome,
        }));
    }

    /// Answers the open catalog search.
    fn packages(&mut self, names: &[&str], truncated: bool) {
        let items = names.iter().map(|name| package(name)).collect();
        let generation = self.deck.generation();
        self.answer(
            generation,
            SourceId::Packages,
            Ok(QueryData::PackageCandidates { items, truncated }),
        );
    }

    fn candidates(&mut self, source: SourceId, names: &[&str]) {
        let items = names
            .iter()
            .map(|name| row(name, CandidateKind::Value, source))
            .collect();
        let generation = self.deck.generation();
        self.answer(generation, source, Ok(QueryData::Candidates(items)));
    }

    fn text(&self) -> String {
        self.deck.editor_text().to_owned()
    }

    /// Displayed completion rows, or `None` while the menu is closed.
    fn menu(&self) -> Option<Vec<String>> {
        match &self.deck.view().drawer {
            DrawerView::Completion { menu, .. } => {
                Some(menu.rows.iter().map(|row| row.display.clone()).collect())
            }
            _ => None,
        }
    }
}

fn row(name: &str, kind: CandidateKind, source: SourceId) -> Candidate {
    Candidate {
        value: name.to_owned(),
        display: name.to_owned(),
        description: None,
        tag: None,
        kind,
        source,
        weight: None,
        suffix: Suffix::Space,
    }
}

fn package(name: &str) -> Candidate {
    row(name, CandidateKind::Package, SourceId::Packages)
}

/// Completion sources queried by `effects`, in order.
fn sources(effects: &[Effect]) -> Vec<SourceId> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(request)
                if matches!(
                    request.kind,
                    QueryKind::Complete { .. } | QueryKind::Packages(_)
                ) =>
            {
                Some(request.source)
            }
            _ => None,
        })
        .collect()
}

fn asks_zsh(effects: &[Effect]) -> bool {
    effects
        .iter()
        .any(|effect| matches!(effect, Effect::SendShell(ShellRequest::Complete { .. })))
}

fn package_query(effects: &[Effect]) -> Option<PackageQuery> {
    effects.iter().find_map(|effect| match effect {
        Effect::StartQuery(request) => match &request.kind {
            QueryKind::Packages(query) => Some(query.clone()),
            _ => None,
        },
        _ => None,
    })
}

#[test]
fn package_words_query_only_the_catalog_and_plugins() {
    let mut h = H::boot();
    let fx = h.complete("sudo pacman -S git rip");
    assert_eq!(sources(&fx), [SourceId::Packages, SourceId::Plugin]);
    assert!(!asks_zsh(&fx));
    assert_eq!(
        package_query(&fx),
        Some(PackageQuery {
            manager: M::Pacman,
            scope: S::Available,
            query: "rip".into(),
            already_selected: vec!["git".into()],
        })
    );

    // An explicit Tab adds neither Zsh nor Cobra.
    let mut h = H::boot();
    h.stdin(b"pacman -S rip");
    let fx = h.stdin(TAB);
    assert_eq!(sources(&fx), [SourceId::Packages, SourceId::Plugin]);
    assert!(!asks_zsh(&fx));

    // Everything around the package word completes as before.
    for line in ["pacman -", "apt ins", "pacman -U rip", "pacman -S ./rip"] {
        let fx = H::boot().complete(line);
        assert!(package_query(&fx).is_none(), "{line:?}");
        assert!(sources(&fx).contains(&SourceId::Carapace), "{line:?}");
        assert!(sources(&fx).contains(&SourceId::Filesystem), "{line:?}");
    }
}

#[test]
fn stray_answers_from_suppressed_sources_are_dropped() {
    let mut h = H::boot();
    h.complete("pacman -S rip");
    for source in [
        SourceId::Filesystem,
        SourceId::Carapace,
        SourceId::Cobra,
        SourceId::Zsh,
        SourceId::PathCommands,
    ] {
        h.candidates(source, &["rip-stray"]);
        assert_eq!(h.menu(), None, "{source:?}");
    }
    h.candidates(SourceId::Plugin, &["rip-plugin"]);
    h.packages(&["ripgrep"], false);
    let mut rows = h.menu().unwrap();
    rows.sort();
    assert_eq!(rows, ["rip-plugin", "ripgrep"]);
}

#[test]
fn a_complete_single_result_is_accepted_by_tab() {
    let mut h = H::boot();
    h.complete("pacman -S ripg");
    h.packages(&["ripgrep"], false);
    let fx = h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S ripgrep ");
    assert!(!asks_zsh(&fx));
}

#[test]
fn a_complete_result_list_inserts_the_common_prefix() {
    let mut h = H::boot();
    h.complete("pacman -S rip");
    h.packages(&["ripgrep", "ripgrep-all"], false);
    h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S ripgrep");
}

#[test]
fn a_truncated_search_never_inserts_on_tab() {
    for names in [&["ripgrep"][..], &["ripgrep", "ripgrep-all"][..]] {
        let mut h = H::boot();
        h.complete("pacman -S rip");
        h.packages(names, true);
        for _ in 0..3 {
            let fx = h.stdin(TAB);
            assert_eq!(h.text(), "pacman -S rip", "{names:?}");
            assert!(!asks_zsh(&fx));
        }
        assert_eq!(h.menu().unwrap(), names);
    }
}

#[test]
fn a_pending_search_never_inserts_on_tab() {
    for names in [&["ripgrep"][..], &["ripgrep", "ripgrep-all"][..]] {
        // Only the plugin has answered.
        let mut h = H::boot();
        h.complete("pacman -S rip");
        h.candidates(SourceId::Plugin, names);
        h.stdin(TAB);
        assert_eq!(h.text(), "pacman -S rip", "{names:?}");

        // The catalog settles it, and the same menu can insert again.
        h.packages(names, false);
        h.stdin(TAB);
        assert!(h.text().starts_with("pacman -S ripgrep"), "{names:?}");
    }
}

#[test]
fn an_edit_makes_the_answer_pending_again() {
    let mut h = H::boot();
    h.complete("pacman -S ri");
    h.packages(&["ripgrep", "rider"], false);

    // `rip` leaves one local row, but the catalog has not seen `rip` yet.
    h.stdin(b"p");
    assert_eq!(h.menu().unwrap(), ["ripgrep"]);
    h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S rip");

    let fx = h.debounce();
    assert_eq!(package_query(&fx).unwrap().query, "rip");
    h.packages(&["ripgrep"], false);
    h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S ripgrep ");
}

#[test]
fn an_accepted_truncated_row_is_still_inserted_on_request() {
    let mut h = H::boot();
    h.complete("pacman -S rip");
    h.packages(&["ripgrep", "ripgrep-all"], true);
    h.stdin(TAB);
    h.stdin(b"\r");
    let text = h.text();
    assert!(
        text == "pacman -S ripgrep " || text == "pacman -S ripgrep-all ",
        "{text:?}"
    );
}

#[test]
fn zero_matches_clear_stale_rows() {
    let mut h = H::boot();
    h.complete("pacman -S ri");
    h.packages(&["ripgrep", "rider"], false);
    assert!(h.menu().is_some());

    h.stdin(b"p");
    h.debounce();
    h.packages(&[], false);
    assert_eq!(h.menu(), None);
    assert_eq!(h.text(), "pacman -S rip");
}

#[test]
fn a_new_answer_replaces_package_rows_but_keeps_plugin_rows() {
    let mut h = H::boot();
    h.complete("pacman -S ri");
    h.packages(&["ripgrep", "ripe"], false);
    h.stdin(b"p");
    h.debounce();
    h.candidates(SourceId::Plugin, &["rip-plugin"]);
    h.packages(&[], false);
    assert_eq!(h.menu().unwrap(), ["rip-plugin"]);
}

#[test]
fn answers_for_an_older_generation_are_ignored() {
    let mut h = H::boot();
    h.complete("pacman -S ri");
    let stale = h.deck.generation();
    h.stdin(b"p");
    h.debounce();
    assert_ne!(h.deck.generation(), stale);
    h.answer(
        stale,
        SourceId::Packages,
        Ok(QueryData::PackageCandidates {
            items: vec![package("ripgrep")],
            truncated: false,
        }),
    );
    assert_eq!(h.menu(), None);
}

#[test]
fn leaving_the_package_word_drops_its_rows() {
    let mut h = H::boot();
    h.complete("pacman -S ri");
    h.packages(&["ripgrep", "rider"], false);
    h.stdin(b" ");
    assert_eq!(h.menu(), None, "next package word");

    let mut h = H::boot();
    h.complete("pacman -S r");
    h.packages(&["ripgrep"], false);
    h.stdin(BACKSPACE);
    h.stdin(b"-");
    assert_eq!(h.menu(), None, "option instead of a package");
    let fx = h.debounce();
    assert!(package_query(&fx).is_none());
}

#[test]
fn a_failed_search_releases_plugin_rows() {
    let mut h = H::boot();
    h.complete("pacman -S ripg");
    h.candidates(SourceId::Plugin, &["ripgrep"]);
    let generation = h.deck.generation();
    h.answer(generation, SourceId::Packages, Err(QueryError::Unavailable));
    h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S ripgrep ");
}

#[test]
fn a_failed_search_keeps_old_package_rows_unproven() {
    let mut h = H::boot();
    h.complete("pacman -S ri");
    h.packages(&["ripgrep", "rider"], false);
    h.stdin(b"p");
    h.debounce();
    let generation = h.deck.generation();
    h.answer(generation, SourceId::Packages, Err(QueryError::Timeout));
    h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S rip");
}

#[test]
fn unsafe_package_names_never_reach_the_menu() {
    let mut h = H::boot();
    h.complete("pacman -S rip");
    h.packages(
        &["rip;reboot", "rip$(reboot)", "rip grep", "ripgrep"],
        false,
    );
    assert_eq!(h.menu().unwrap(), ["ripgrep"]);

    // The same holds for package rows a plugin supplies.
    let mut h = H::boot();
    h.complete("pacman -S rip");
    let generation = h.deck.generation();
    h.answer(
        generation,
        SourceId::Plugin,
        Ok(QueryData::Candidates(vec![row(
            "rip;reboot",
            CandidateKind::Package,
            SourceId::Plugin,
        )])),
    );
    h.packages(&[], false);
    assert_eq!(h.menu(), None);
    h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S rip");
}

#[test]
fn unsafe_package_rows_outside_a_package_word_are_not_inserted() {
    let mut h = H::boot();
    h.complete("cargo install rip");
    let generation = h.deck.generation();
    h.answer(
        generation,
        SourceId::Plugin,
        Ok(QueryData::Candidates(vec![row(
            "rip;reboot",
            CandidateKind::Package,
            SourceId::Plugin,
        )])),
    );
    for _ in 0..3 {
        h.stdin(TAB);
        assert!(!h.text().contains("reboot"), "{:?}", h.text());
    }
}

#[test]
fn the_search_waits_for_the_shell_names() {
    let mut h = H::boot();
    h.prompt();
    let fx = h.complete("pacman -S rip");
    assert_eq!(sources(&fx), []);
    let fx = h.names(ShellNames::default());
    assert_eq!(sources(&fx), [SourceId::Packages, SourceId::Plugin]);

    // The names reveal an alias, so ordinary completion starts over.
    let mut h = H::boot();
    h.prompt();
    let fx = h.complete("pacs rip");
    assert!(package_query(&fx).is_none());
    let fx = h.names(aliases(&[("pacs", "sudo pacman -S")]));
    assert_eq!(sources(&fx), [SourceId::Packages, SourceId::Plugin]);
    h.candidates(SourceId::Filesystem, &["rip.txt"]);
    assert_eq!(h.menu(), None);
    h.packages(&["ripgrep"], false);
    assert_eq!(h.menu().unwrap(), ["ripgrep"]);
}

// ---------------------------------------------------------------------------
// Offline specs
// ---------------------------------------------------------------------------

fn offline(line: &str) -> Vec<String> {
    builtin_candidates(&cursor_context(line, line.len()))
        .into_iter()
        .map(|candidate| candidate.value)
        .collect()
}

#[test]
fn package_managers_complete_offline_with_and_without_sudo() {
    let cases: &[(&str, &[&str])] = &[
        ("pacman -", &["-S", "-R", "-Q", "--sync", "--needed"]),
        ("pacman -S --", &["--needed", "--noconfirm", "--overwrite"]),
        ("yay -", &["-S", "--aur", "--repo", "--devel"]),
        ("paru -", &["-S", "--aur", "--skipreview"]),
        ("apt ", &["install", "remove", "purge", "update", "upgrade"]),
        ("apt install -", &["--yes", "--no-install-recommends"]),
        ("apt-get ", &["install", "dist-upgrade", "build-dep"]),
        ("dnf ", &["install", "remove", "upgrade", "provides"]),
        ("dnf install -", &["--assumeyes", "--enablerepo"]),
        ("apk ", &["add", "del", "update", "upgrade", "info"]),
        ("apk add -", &["--virtual", "--no-cache"]),
        ("zypper ", &["install", "remove", "dist-upgrade", "refresh"]),
        ("zypper install -", &["--no-recommends", "--type"]),
        ("flatpak ", &["install", "uninstall", "run", "remote-add"]),
        ("flatpak install -", &["--user", "--reinstall"]),
        ("nix ", &["profile", "flake", "develop", "shell"]),
        ("nix profile ", &["add", "remove", "upgrade", "list"]),
        ("omarchy ", &["pkg"]),
        (
            "omarchy pkg ",
            &[
                "add", "drop", "install", "remove", "aur", "missing", "present",
            ],
        ),
        ("omarchy pkg aur ", &["add", "install"]),
    ];
    for (line, expected) in cases {
        for prefix in ["", "sudo ", "sudo -u root ", "doas ", "pkexec "] {
            let line = format!("{prefix}{line}");
            let values = offline(&line);
            for value in *expected {
                assert!(
                    values.iter().any(|seen| seen == value),
                    "{line:?} misses {value:?}: {values:?}"
                );
            }
        }
    }
}

#[test]
fn package_manager_specs_are_registered_by_name_and_alias() {
    for name in [
        "pacman", "yay", "paru", "apt", "apt-get", "dnf", "apk", "zypper", "flatpak", "nix",
        "omarchy",
    ] {
        let spec = lookup(name).unwrap_or_else(|| panic!("missing spec for {name}"));
        assert_eq!(spec.name, name);
        assert!(!spec.examples.is_empty(), "{name}");
    }
    assert_eq!(lookup("dnf5").map(|spec| spec.name), Some("dnf"));
}

#[test]
fn offline_specs_appear_in_the_menu_under_sudo() {
    let mut h = H::boot();
    h.complete("sudo -u root apt ins");
    assert_eq!(h.menu().unwrap(), ["install"]);
}

#[test]
fn nix_profile_regex_takes_a_value() {
    assert_eq!(detect("nix profile remove --regex "), None);
    assert_eq!(
        detect("nix profile remove --regex '^rip' f"),
        Some(PackageQuery {
            manager: M::NixProfile,
            scope: S::Installed,
            query: "f".into(),
            already_selected: Vec::new(),
        })
    );
}

#[test]
fn deck_menu_keeps_repo_packages_ahead_of_unvetted_aur() {
    let mut h = H::boot();
    h.complete("yay -S ");
    let mut aur = package("aaa-aur");
    aur.weight = None;
    let mut repo = package("zzz-repo");
    repo.weight = Some(1);
    let generation = h.deck.generation();
    h.answer(
        generation,
        SourceId::Packages,
        Ok(QueryData::PackageCandidates {
            items: vec![aur, repo],
            truncated: false,
        }),
    );
    assert_eq!(h.menu().unwrap(), ["zzz-repo", "aaa-aur"]);

    // Local refiltering preserves the same preference when match classes tie.
    let mut h = H::boot();
    h.complete("yay -S ");
    let mut aur_a = package("alpha-aur");
    aur_a.weight = None;
    let mut repo_b = package("alpha-repo");
    repo_b.weight = Some(1);
    let generation = h.deck.generation();
    h.answer(
        generation,
        SourceId::Packages,
        Ok(QueryData::PackageCandidates {
            items: vec![aur_a, repo_b],
            truncated: false,
        }),
    );
    h.stdin(b"alpha");
    assert_eq!(h.menu().unwrap(), ["alpha-repo", "alpha-aur"]);
}

#[test]
fn quiet_focus_mode_tab_refreshes_edited_package_query() {
    let mut h = H::boot();
    // Enter quiet focus mode through the Actions overlay (`Alt-K` -> `focus` -> Enter).
    h.stdin(b"\x1bk");
    h.stdin(b"focus\r");
    // Type a package word: speculative debounce must not query in quiet mode.
    h.stdin(b"pacman -S rip");
    let fx = h.debounce();
    assert!(package_query(&fx).is_none());

    // Explicit Tab opens the menu and queries the catalog.
    let fx = h.stdin(TAB);
    assert_eq!(package_query(&fx).map(|q| q.query), Some("rip".to_owned()));
    h.packages(&["ripgrep", "ripgrep-all"], false);
    assert_eq!(h.menu().unwrap(), ["ripgrep", "ripgrep-all"]);

    // Edit the word: menu refilters locally and marks the query pending, while
    // quiet mode suppresses speculative debounce.
    h.stdin(b"grep-a");
    let fx = h.debounce();
    assert!(package_query(&fx).is_none());

    // Tab must NOT auto-accept the stale local survivor; instead it refreshes
    // the catalog query for the edited spelling.
    let fx = h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S ripgrep-a");
    assert_eq!(
        package_query(&fx).map(|q| q.query),
        Some("ripgrep-a".to_owned())
    );
    // Once the fresh answer arrives with a single complete match, Tab accepts.
    h.packages(&["ripgrep-all"], false);
    h.stdin(TAB);
    assert_eq!(h.text(), "pacman -S ripgrep-all ");
}
