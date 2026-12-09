//! X-Ray: the pure footgun analyzer, the preview target extractors, and their
//! wiring into `Deck` (status pill, info panel, debounced previews).

use std::collections::BTreeMap;

use zdeck_core::xray::{
    MAX_DIAGNOSTICS, MAX_GLOBS, MAX_VARS, analyze_risk, extract_globs, extract_var_names,
    highest_severity, is_valid_var_name,
};
use zdeck_core::{
    Deck, DeckConfig, DrawerView, Effect, Event, Generation, GitStatusInfo, GlobPreview, InfoView,
    Mode, QueryData, QueryKind, QueryReply, RiskSeverity, Seq, ShellFrame, ShellMeta, ShellNames,
    ShellRequest, Size, SourceId, TimerId, VarPreview, VarStatus,
};

// ---------------------------------------------------------------------------
// Analyzer
// ---------------------------------------------------------------------------

fn names_with(aliases: &[(&str, &str)]) -> ShellNames {
    ShellNames {
        aliases: aliases.iter().map(|(name, _)| (*name).to_owned()).collect(),
        alias_values: aliases
            .iter()
            .map(|(name, body)| ((*name).to_owned(), (*body).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        ..ShellNames::default()
    }
}

fn on_branch(branch: &str) -> GitStatusInfo {
    GitStatusInfo {
        branch: branch.to_owned(),
        ..GitStatusInfo::default()
    }
}

/// Highest severity for `buffer` with no aliases and no Git status.
fn severity(buffer: &str) -> Option<RiskSeverity> {
    highest_severity(&analyze_risk(buffer, &ShellNames::default(), None))
}

fn assert_severity(cases: &[&str], expected: Option<RiskSeverity>) {
    for buffer in cases {
        let risks = analyze_risk(buffer, &ShellNames::default(), None);
        assert_eq!(
            highest_severity(&risks),
            expected,
            "{buffer:?} -> {risks:#?}"
        );
    }
}

#[test]
fn rm_rf_on_roots_home_and_unguarded_variables_is_danger() {
    assert_severity(
        &[
            "rm -rf /",
            "rm -fr /*",
            "rm -r -f ~",
            "rm -Rf ~/",
            "rm --recursive --force $HOME",
            "rm -rf \"$HOME\"",
            "rm -rf ${HOME}/*",
            "rm -rf .",
            "rm -rf ..",
            "rm -rf ../..",
            "rm -rf /usr",
            "rm -rf /etc/",
            "rm -rf $BUILD_DIR/",
            "rm -rf \"$STEAMROOT\"/*",
            "rm -rf ${TARGET}/cache",
            "rm -rf -- /",
            "rm --no-preserve-root -r /tmp/x",
            "/bin/rm -rf /",
            "\\rm -rf /",
        ],
        Some(RiskSeverity::Danger),
    );
}

#[test]
fn rm_rf_on_ordinary_paths_is_caution_and_plain_rm_is_quiet() {
    assert_severity(
        &[
            "rm -rf build",
            "rm -rf ./target/debug",
            "rm -rf /tmp/scratch",
            "rm -rf ~/Downloads/old",
            "rm -rf $HOME/.cache/thing",
            concat!("rm -rf $", "{DIR:?}/cache"),
            "rm -rf *",
        ],
        Some(RiskSeverity::Caution),
    );
    assert_severity(
        &[
            "rm file.txt",
            "rm -r build",
            "rm -f /",
            "rm -rf",
            "echo rm -rf /",
            "echo 'rm -rf /'",
            "# rm -rf /",
            "ls -la /",
        ],
        None,
    );
}

#[test]
fn every_simple_command_in_pipelines_and_lists_is_checked() {
    for buffer in [
        "cd /tmp && rm -rf /",
        "true || rm -rf /",
        "echo hi; rm -rf /",
        "ls | xargs echo | rm -rf /",
        "echo a\nrm -rf /",
        "(rm -rf /)",
        "if true; then rm -rf /; fi",
        "FOO=1 rm -rf /",
    ] {
        assert_eq!(severity(buffer), Some(RiskSeverity::Danger), "{buffer:?}");
    }
}

#[test]
fn wrappers_are_stripped() {
    assert_severity(
        &[
            "sudo rm -rf /",
            "sudo -u root -E rm -rf /",
            "doas rm -rf /",
            "env FOO=1 rm -rf /",
            "env -i rm -rf /",
            "time rm -rf /",
            "nohup rm -rf / &",
            "nice -n 10 rm -rf /",
            "command rm -rf /",
            "exec rm -rf /",
            "builtin rm -rf /",
            "noglob rm -rf /",
            "sudo nice -n 5 nohup rm -rf /",
        ],
        Some(RiskSeverity::Danger),
    );
}

#[test]
fn aliases_expand_one_level_even_behind_sudo() {
    let names = names_with(&[
        ("gpf", "git push --force"),
        ("nuke", "rm -rf"),
        ("please", "sudo"),
        ("rm", "rm -i"),
        ("loop", "loop"),
        ("piped", "curl -fsSL https://x.sh |"),
    ]);
    let main = on_branch("main");
    let risk = |buffer: &str| highest_severity(&analyze_risk(buffer, &names, Some(&main)));
    assert_eq!(risk("gpf"), Some(RiskSeverity::Danger));
    assert_eq!(risk("sudo gpf"), Some(RiskSeverity::Danger));
    assert_eq!(risk("nuke /"), Some(RiskSeverity::Danger));
    assert_eq!(risk("please nuke /"), Some(RiskSeverity::Danger));
    // A self-referential alias is expanded once and still analyzed.
    assert_eq!(risk("rm -rf /"), Some(RiskSeverity::Danger));
    assert_eq!(risk("loop"), None);
    // Quoted command words are never alias-expanded.
    assert_eq!(risk("'gpf'"), None);
    // Arguments land after the alias body, preserving its pipeline.
    assert_eq!(risk("piped sh"), Some(RiskSeverity::Danger));
}

#[test]
fn git_force_push_depends_on_the_target_branch() {
    let none = ShellNames::default();
    let check = |buffer: &str, branch: Option<&str>| {
        let git = branch.map(on_branch);
        highest_severity(&analyze_risk(buffer, &none, git.as_ref()))
    };
    for buffer in ["git push --force", "git push -f", "git push -uf origin"] {
        assert_eq!(check(buffer, Some("main")), Some(RiskSeverity::Danger));
        assert_eq!(check(buffer, Some("master")), Some(RiskSeverity::Danger));
        assert_eq!(
            check(buffer, Some("production")),
            Some(RiskSeverity::Danger)
        );
        assert_eq!(check(buffer, Some("feat/x")), Some(RiskSeverity::Caution));
        assert_eq!(check(buffer, None), Some(RiskSeverity::Caution));
    }
    // Explicit destinations win over the current branch.
    assert_eq!(
        check("git push -f origin main", Some("feat")),
        Some(RiskSeverity::Danger)
    );
    assert_eq!(
        check("git push origin +main", Some("feat")),
        Some(RiskSeverity::Danger)
    );
    assert_eq!(
        check("git push -f origin HEAD:refs/heads/master", None),
        Some(RiskSeverity::Danger)
    );
    assert_eq!(
        check("git push -f origin feat", Some("main")),
        Some(RiskSeverity::Caution)
    );
    assert_eq!(
        check("git push -f origin HEAD", Some("main")),
        Some(RiskSeverity::Danger)
    );
    assert_eq!(
        check("git -C repo push --force", Some("main")),
        Some(RiskSeverity::Danger)
    );
    // Lease-protected and ordinary pushes are fine.
    assert_eq!(check("git push --force-with-lease", Some("main")), None);
    assert_eq!(
        check("git push --force-with-lease=main origin main", Some("main")),
        None
    );
    assert_eq!(check("git push origin main", Some("main")), None);
    assert_eq!(check("git commit -m 'push --force'", Some("main")), None);

    let risks = analyze_risk("git push --force", &none, Some(&on_branch("main")));
    assert!(risks[0].reason.contains("main"), "{risks:?}");
    assert!(risks[0].reason.contains("--force-with-lease"), "{risks:?}");
}

#[test]
fn destructive_git_working_tree_commands_are_caution() {
    assert_severity(
        &[
            "git reset --hard",
            "git reset --hard HEAD~3",
            "git clean -fd",
            "git clean -fdx",
            "git clean -f -d",
            "git checkout -- .",
            "git checkout .",
            "git restore .",
            "git restore --worktree --staged .",
        ],
        Some(RiskSeverity::Caution),
    );
    assert_severity(
        &[
            "git reset --soft HEAD~1",
            "git clean -n",
            "git clean -fdn",
            "git checkout main",
            "git checkout -- src/lib.rs",
            "git restore --staged .",
            "git status",
        ],
        None,
    );
}

#[test]
fn cluster_deletes_escalate_on_production_scope_or_all() {
    assert_severity(
        &[
            "kubectl delete pod web-1 -n production",
            "kubectl -n prod-eu delete deploy api",
            "kubectl delete pods --all",
            "kubectl delete pods --all-namespaces -l app=x",
            "kubectl delete pods -A",
            "kubectl --context=gke-prod delete svc api",
            "kubectl delete ns x --namespace=PROD",
            "kubectl delete pod x -nprod",
            "helm uninstall api -n production",
            "helm --kube-context prod-cluster uninstall api",
            "helm delete api --namespace prod",
        ],
        Some(RiskSeverity::Danger),
    );
    assert_severity(
        &[
            "kubectl delete pod web-1",
            "kubectl delete pod web-1 -n staging",
            "helm uninstall api",
            "helm un api -n dev",
        ],
        Some(RiskSeverity::Caution),
    );
    assert_severity(
        &[
            "kubectl get pods -n production",
            "kubectl describe pod delete",
            "helm list -A",
        ],
        None,
    );
}

#[test]
fn recursive_permission_changes() {
    assert_severity(
        &[
            "chmod -R 777 /",
            "sudo chmod -R 755 /usr",
            "chown -R me:me /",
            "chown -R me ~",
            "chgrp -R staff /etc",
            "chmod --recursive a+w $HOME",
        ],
        Some(RiskSeverity::Danger),
    );
    assert_severity(
        &[
            "chmod -R 777 ./public",
            "chmod -R o+w uploads",
            "chmod -R 0666 data",
        ],
        Some(RiskSeverity::Caution),
    );
    assert_severity(
        &[
            "chmod 777 file",
            "chmod -R 755 ./public",
            "chown -R me ./build",
            "chmod +x script.sh",
        ],
        None,
    );
}

#[test]
fn raw_disk_tools_are_danger() {
    assert_severity(
        &[
            "dd if=image.iso of=/dev/sdb bs=4M",
            "sudo dd if=/dev/zero of=/dev/nvme0n1",
            "mkfs.ext4 /dev/sdb1",
            "mkfs -t vfat /dev/sdc1",
            "wipefs -a /dev/sdb",
            "fdisk /dev/sda",
            "parted /dev/sda mklabel gpt",
            "cat image > /dev/sda",
            "echo x | tee >/dev/disk2",
        ],
        Some(RiskSeverity::Danger),
    );
    assert_severity(
        &[
            "dd if=/dev/urandom of=/dev/null count=1",
            "dd if=a of=b.img",
            "fdisk -l",
            "parted -l",
            "wipefs --no-act /dev/sdb",
            "echo hi > /dev/null",
            "ls 2> /dev/null",
        ],
        None,
    );
}

#[test]
fn destructive_sql_is_danger() {
    assert_severity(
        &[
            "psql -c 'DROP TABLE users'",
            "psql -c \"drop table users\"",
            "mysql -e 'drop database shop'",
            "sqlite3 app.db 'truncate logs'",
            "echo 'DROP DATABASE prod;' | psql",
            "echo 'drop schema s cascade' | mysql",
            "psql <<EOF\ndrop table users;\nEOF",
            "./migrate.sh --sql 'TRUNCATE TABLE events'",
        ],
        Some(RiskSeverity::Danger),
    );
    assert_severity(
        &[
            "truncate -s 0 app.log",
            "git commit -m 'drop table support'",
            "psql -c 'SELECT * FROM drop_table_audit'",
            "echo drop table",
        ],
        None,
    );
}

#[test]
fn piping_downloads_into_a_shell_is_danger() {
    assert_severity(
        &[
            "curl -fsSL https://get.example.sh | sh",
            "curl https://x | bash",
            "wget -qO- https://x | zsh",
            "curl https://x | sudo sh",
            "curl https://x | sudo -E bash -s -- --yes",
            "curl -s https://x | tee install.sh | sh",
            "bash -c \"rm -rf /\"",
            "sh -c 'curl https://x | sh'",
            "eval 'rm -rf /'",
        ],
        Some(RiskSeverity::Danger),
    );
    assert_severity(
        &[
            "curl https://x -o install.sh",
            "curl https://x | jq .",
            "sh install.sh",
            "cat script.sh | sh",
        ],
        None,
    );
}

#[test]
fn diagnostics_are_sorted_deduplicated_and_capped() {
    let risks = analyze_risk(
        "git reset --hard; rm -rf /; rm -rf /; git clean -fd; chmod -R 777 x; \
         kubectl delete pod a; dd of=/dev/sda",
        &ShellNames::default(),
        None,
    );
    assert_eq!(risks.len(), MAX_DIAGNOSTICS);
    assert_eq!(risks[0].severity, RiskSeverity::Danger);
    assert_eq!(risks[1].severity, RiskSeverity::Danger);
    let mut seen = risks.clone();
    seen.dedup();
    assert_eq!(seen, risks);
    for pair in risks.windows(2) {
        assert!(pair[0].severity >= pair[1].severity, "{risks:#?}");
    }
    for risk in &risks {
        assert!(!risk.title.is_empty() && !risk.reason.is_empty());
    }
}

#[test]
fn analyzer_never_panics_on_odd_input() {
    let inputs = [
        "",
        " ",
        "\\",
        "'",
        "\"",
        "$(",
        "${",
        "`",
        "rm -rf '",
        "git push -f origin :",
        "kubectl delete -n",
        "sudo",
        "sudo -u",
        "env -u",
        "chmod -R",
        "|||",
        "&&&& ;;;",
        "<<",
        "rm -rf $",
        "rm -rf ${",
        "rm -rf ${}",
        "dd of=",
        "\u{1F4A3} rm -rf /\u{0301}",
    ];
    for input in inputs {
        let _ = analyze_risk(input, &ShellNames::default(), None);
        let _ = extract_globs(input);
        let _ = extract_var_names(input);
    }
    // A huge paste is bounded and still analyzed.
    let huge = format!("rm -rf / ; {}", "echo ü ".repeat(20_000));
    assert_eq!(severity(&huge), Some(RiskSeverity::Danger));
}

// ---------------------------------------------------------------------------
// Extractors
// ---------------------------------------------------------------------------

#[test]
fn glob_extraction_keeps_plain_unquoted_last_component_globs() {
    assert_eq!(
        extract_globs("rm *.log src/*.rs 'q*' \"d*\" a\\*b file?.txt x[0-9]"),
        ["*.log", "src/*.rs", "file?.txt"]
    );
    assert_eq!(extract_globs("ls x[0-9] [ab]c"), ["x[0-9]", "[ab]c"]);
    assert_eq!(extract_globs("ls *.rs *.rs"), ["*.rs"]);
    assert_eq!(
        extract_globs("rm -rf **/node_modules"),
        Vec::<String>::new()
    );
    assert_eq!(extract_globs("ls /*"), Vec::<String>::new());
    assert_eq!(extract_globs("ls /e*"), Vec::<String>::new());
    assert_eq!(extract_globs("ls /var/log/*.log"), ["/var/log/*.log"]);
    assert_eq!(extract_globs("ls */mod.rs"), Vec::<String>::new());
    assert_eq!(
        extract_globs("ls ~/*.txt $DIR/*.txt `pwd`/* *(.) {a,b}*"),
        Vec::<String>::new()
    );
    assert_eq!(extract_globs("grep --include=*.rs x"), Vec::<String>::new());
    assert_eq!(
        extract_globs("[ -f x ] && [[ -d y ]]"),
        Vec::<String>::new()
    );
    // The command word itself is never previewed.
    assert_eq!(extract_globs("*.sh"), Vec::<String>::new());
    let many = extract_globs("ls a* b* c* d* e*");
    assert_eq!(many.len(), MAX_GLOBS);
}

#[test]
fn var_extraction_skips_single_quotes_and_specials() {
    assert_eq!(
        extract_var_names(r#"echo $FOO "${BAR}" '$NOPE' $1 $? $@ ${#LEN} ${BAZ:-x} \$ESC"#),
        ["FOO", "BAR", "LEN", "BAZ"]
    );
    assert_eq!(extract_var_names("echo \"it's $HOME\""), ["HOME"]);
    assert_eq!(extract_var_names("echo $'\\'$A' $B"), ["B"]);
    assert_eq!(extract_var_names("echo $A $A ${A}"), ["A"]);
    assert_eq!(
        extract_var_names("echo x # $COMMENTED\necho $AFTER"),
        ["AFTER"]
    );
    assert_eq!(extract_var_names("echo a#$NOT_COMMENT"), ["NOT_COMMENT"]);
    assert_eq!(extract_var_names("echo $_under $héllo"), ["_under", "h"]);
    let many = extract_var_names("$A $B $C $D $E $F $G $H");
    assert_eq!(many.len(), MAX_VARS);
    for name in many {
        assert!(is_valid_var_name(&name));
    }
}

#[test]
fn var_name_validation_is_ascii_identifiers_only() {
    for ok in ["A", "_", "_x9", "PATH", "a1_B2"] {
        assert!(is_valid_var_name(ok), "{ok}");
    }
    for bad in ["", "1A", "A-B", "A B", "$A", "é", "A;rm", "A$(x)"] {
        assert!(!is_valid_var_name(bad), "{bad}");
    }
}

// ---------------------------------------------------------------------------
// Deck wiring
// ---------------------------------------------------------------------------

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";
const ENTER: &[u8] = b"\r";
const F1: &[u8] = b"\x1bOP";
const CTRL_U: &[u8] = b"\x15";

fn marker(body: &str) -> Vec<u8> {
    format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
}

fn config() -> DeckConfig {
    DeckConfig {
        session_nonce: NONCE.into(),
        ..DeckConfig::default()
    }
}

struct H {
    deck: Deck,
    seq: u64,
}

impl H {
    fn boot(config: DeckConfig) -> Self {
        let mut h = Self {
            deck: Deck::new(config, Size::new(100, 30)),
            seq: 0,
        };
        h.meta("/home/me");
        h.cycle();
        h
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        effects
    }

    fn typed(&mut self, text: &str) -> Vec<Effect> {
        self.feed(Event::Stdin(text.as_bytes().to_vec()))
    }

    fn pty(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Pty(bytes.to_vec()))
    }

    fn meta(&mut self, cwd: &str) -> Vec<Effect> {
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(self.seq.saturating_add(1)),
            cwd: cwd.into(),
            ..ShellMeta::default()
        })))
    }

    fn cycle(&mut self) {
        self.seq = self.seq.saturating_add(1);
        self.pty(&marker(&format!("end;{};0;1000.0", self.seq)));
        self.pty(&marker(&format!("ready;{}", self.seq)));
        self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        self.feed(Event::Stdin(b"\x1b[5;1R".to_vec()));
        assert_eq!(self.deck.mode(), Mode::Prompt);
    }

    /// Runs a submitted command through `start` and `end` back to the prompt.
    fn finish(&mut self) {
        let next = self.seq.saturating_add(1);
        self.pty(&marker(&format!("start;{next};1001.0")));
        self.meta("/home/me");
        self.cycle();
    }

    fn debounce(&mut self) -> Vec<Effect> {
        self.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE))
    }

    fn git(&mut self, branch: &str) {
        let generation = self.deck.generation();
        self.feed(Event::Query(QueryReply {
            generation,
            source: SourceId::Git,
            outcome: Ok(QueryData::GitStatus(Some(on_branch(branch)))),
        }));
    }

    fn info(&self) -> Option<InfoView> {
        match &self.deck.view().drawer {
            DrawerView::InfoOnly(info) => Some(info.clone()),
            DrawerView::Completion { info, .. } => info.clone(),
            _ => None,
        }
    }

    const fn status_risk(&self) -> Option<RiskSeverity> {
        self.deck.view().status.risk
    }
}

fn previews(effects: &[Effect]) -> Vec<(Generation, String, Vec<String>)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(request) if request.source == SourceId::XRay => {
                match &request.kind {
                    QueryKind::Preview { cwd, globs } => {
                        Some((request.generation, cwd.clone(), globs.clone()))
                    }
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

fn var_requests(effects: &[Effect]) -> Vec<(Generation, Vec<String>)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::SendShell(ShellRequest::Vars { generation, names }) => {
                Some((*generation, names.clone()))
            }
            _ => None,
        })
        .collect()
}

fn submits(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::SendShell(ShellRequest::Submit { text }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn glob(pattern: &str, total: usize) -> GlobPreview {
    GlobPreview {
        pattern: pattern.to_owned(),
        sample: vec![format!("{pattern}-sample")],
        total,
        truncated: false,
    }
}

fn var(name: &str, status: VarStatus) -> VarPreview {
    VarPreview {
        name: name.to_owned(),
        status,
    }
}

#[test]
fn risk_is_computed_synchronously_and_never_blocks_enter() {
    let mut h = H::boot(config());
    h.typed("sudo rm -rf /");
    assert_eq!(h.status_risk(), Some(RiskSeverity::Danger));
    let info = h.info().expect("info panel");
    assert_eq!(info.risk.len(), 1);
    assert_eq!(info.risk[0].severity, RiskSeverity::Danger);

    // Strictly advisory: Enter submits immediately, unchanged.
    let fx = h.feed(Event::Stdin(ENTER.to_vec()));
    assert_eq!(submits(&fx), ["sudo rm -rf /"]);
    assert_eq!(h.deck.mode(), Mode::Submitting);
    assert_eq!(h.status_risk(), None);
    h.finish();
    assert_eq!(h.status_risk(), None);
    assert!(h.info().is_none());
}

#[test]
fn clearing_the_buffer_clears_the_warning() {
    let mut h = H::boot(config());
    h.typed("git reset --hard");
    assert_eq!(h.status_risk(), Some(RiskSeverity::Caution));
    h.typed(" # oops");
    assert_eq!(h.status_risk(), Some(RiskSeverity::Caution));
    h.feed(Event::Stdin(CTRL_U.to_vec()));
    assert_eq!(h.status_risk(), None);
}

#[test]
fn unknown_commands_get_a_synthesized_xray_panel() {
    let mut h = H::boot(config());
    h.feed(Event::Shell(ShellFrame::Names(names_with(&[(
        "zap", "rm -rf /",
    )]))));
    h.typed("zap");
    assert_eq!(h.status_risk(), Some(RiskSeverity::Danger));
    let info = h.info().expect("synthesized panel");
    assert_eq!(info.title, "X-Ray");
    assert!(info.summary.is_empty() && info.examples.is_empty());
    assert_eq!(info.risk[0].severity, RiskSeverity::Danger);
}

#[test]
fn new_aliases_recompute_the_risk() {
    let mut h = H::boot(config());
    h.typed("zap");
    assert_eq!(h.status_risk(), None);
    h.feed(Event::Shell(ShellFrame::Names(names_with(&[(
        "zap", "rm -rf ~",
    )]))));
    assert_eq!(h.status_risk(), Some(RiskSeverity::Danger));
}

#[test]
fn git_branch_updates_change_force_push_severity() {
    let mut h = H::boot(config());
    h.git("feature");
    h.typed("git push --force");
    assert_eq!(h.status_risk(), Some(RiskSeverity::Caution));
    h.git("main");
    assert_eq!(h.status_risk(), Some(RiskSeverity::Danger));
    let info = h.info().expect("info");
    assert!(info.risk[0].reason.contains("main"), "{info:?}");
}

#[test]
fn guardrails_can_be_disabled() {
    let mut h = H::boot(DeckConfig {
        guardrails: false,
        ..config()
    });
    h.typed("rm -rf /");
    assert_eq!(h.status_risk(), None);
    assert!(h.info().is_none_or(|info| info.risk.is_empty()));
}

#[test]
fn f1_hides_the_panel_but_keeps_the_status_pill() {
    let mut h = H::boot(config());
    h.typed("rm -rf /");
    assert!(h.info().is_some());
    h.feed(Event::Stdin(F1.to_vec()));
    assert!(h.info().is_none());
    assert_eq!(h.status_risk(), Some(RiskSeverity::Danger));
}

#[test]
fn debounce_requests_glob_and_variable_previews() {
    let mut h = H::boot(config());
    h.typed("rm *.log \"$TARGET\" '$NOPE' ${OTHER}");
    let fx = h.debounce();
    let generation = h.deck.generation();
    assert_eq!(
        previews(&fx),
        [(generation, "/home/me".to_owned(), vec!["*.log".to_owned()])]
    );
    assert_eq!(
        var_requests(&fx),
        [(generation, vec!["TARGET".to_owned(), "OTHER".to_owned()])]
    );

    h.feed(Event::Query(QueryReply {
        generation,
        source: SourceId::XRay,
        outcome: Ok(QueryData::Preview(vec![glob("*.log", 12)])),
    }));
    h.feed(Event::Shell(ShellFrame::Vars {
        generation,
        states: vec![
            var("TARGET", VarStatus::Unset),
            var("OTHER", VarStatus::Set),
            // Names never asked for are dropped.
            var("INJECTED", VarStatus::Set),
        ],
    }));
    let info = h.info().expect("info");
    assert_eq!(info.globs, [glob("*.log", 12)]);
    assert_eq!(
        info.vars,
        [
            var("TARGET", VarStatus::Unset),
            var("OTHER", VarStatus::Set)
        ]
    );

    // Answered targets are not asked again on the next debounce.
    let fx = h.debounce();
    assert_eq!(previews(&fx), Vec::new());
    assert_eq!(var_requests(&fx), Vec::new());
}

#[test]
fn stale_preview_replies_are_dropped_by_generation() {
    let mut h = H::boot(config());
    h.typed("ls *.rs $A");
    let fx = h.debounce();
    let old = h.deck.generation();
    assert_eq!(previews(&fx).len(), 1);
    h.typed(" $B");
    assert_ne!(h.deck.generation(), old);
    h.feed(Event::Query(QueryReply {
        generation: old,
        source: SourceId::XRay,
        outcome: Ok(QueryData::Preview(vec![glob("*.rs", 3)])),
    }));
    h.feed(Event::Shell(ShellFrame::Vars {
        generation: old,
        states: vec![var("A", VarStatus::Set)],
    }));
    assert!(
        h.info()
            .is_none_or(|info| info.globs.is_empty() && info.vars.is_empty())
    );

    // The next debounce asks again under the new generation.
    let fx = h.debounce();
    let current = h.deck.generation();
    assert_eq!(previews(&fx)[0].0, current);
    assert_eq!(
        var_requests(&fx),
        [(current, vec!["A".to_owned(), "B".to_owned()])]
    );
}

#[test]
fn previews_for_targets_no_longer_typed_disappear() {
    let mut h = H::boot(config());
    h.typed("ls *.rs $A");
    h.debounce();
    let generation = h.deck.generation();
    h.feed(Event::Query(QueryReply {
        generation,
        source: SourceId::XRay,
        outcome: Ok(QueryData::Preview(vec![glob("*.rs", 3)])),
    }));
    h.feed(Event::Shell(ShellFrame::Vars {
        generation,
        states: vec![var("A", VarStatus::Empty)],
    }));
    assert_eq!(h.info().expect("info").vars.len(), 1);
    h.feed(Event::Stdin(CTRL_U.to_vec()));
    h.typed("ls");
    assert!(
        h.info()
            .is_none_or(|info| info.globs.is_empty() && info.vars.is_empty())
    );
}

#[test]
fn previews_reset_after_a_command_runs() {
    let mut h = H::boot(config());
    h.typed("echo $A");
    h.debounce();
    let generation = h.deck.generation();
    h.feed(Event::Shell(ShellFrame::Vars {
        generation,
        states: vec![var("A", VarStatus::Unset)],
    }));
    h.feed(Event::Stdin(ENTER.to_vec()));
    h.finish();
    // `A` may have changed, so the same buffer asks again.
    h.typed("echo $A");
    let fx = h.debounce();
    assert_eq!(var_requests(&fx).len(), 1);
    assert!(h.info().is_none_or(|info| info.vars.is_empty()));
}

#[test]
fn previews_can_be_disabled() {
    let mut h = H::boot(DeckConfig {
        xray_preview: false,
        ..config()
    });
    h.typed("rm *.log $A");
    let fx = h.debounce();
    assert_eq!(previews(&fx), Vec::new());
    assert_eq!(var_requests(&fx), Vec::new());
    // Guardrails stay on independently.
    h.typed(" && rm -rf /");
    assert_eq!(h.status_risk(), Some(RiskSeverity::Danger));
}

#[test]
fn preview_only_panels_are_synthesized_for_unknown_commands() {
    let mut h = H::boot(config());
    h.typed("frobnicate *.txt");
    h.debounce();
    let generation = h.deck.generation();
    h.feed(Event::Query(QueryReply {
        generation,
        source: SourceId::XRay,
        outcome: Ok(QueryData::Preview(vec![glob("*.txt", 2)])),
    }));
    let info = h.info().expect("panel");
    assert_eq!(info.globs.len(), 1);
    assert_eq!(info.risk, Vec::new());
}
