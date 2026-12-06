//! Golden corpus and property tests for the Zsh syntax layer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::missing_const_for_fn
)]

use zdeck_core::proto::{
    ByteSpan, Completeness, CursorPositionKind, HighlightSpan, IncompleteReason, QuoteState, Role,
    ShellNames, TokenKind,
};
use zdeck_core::syntax::{
    check_completeness, cursor_context, highlight, highlight_with_known, highlight_with_names,
    highlight_with_names_at, lex,
};

use IncompleteReason::{
    PendingHeredoc, TrailingBackslash, TrailingOperator, UnclosedBrace, UnclosedDoubleQuote,
    UnclosedKeyword, UnclosedSingleQuote, UnclosedSubshell,
};
use TokenKind::{
    Argument, Assignment, Command, Comment, Flag, Operator, Path, Pipe, Redirect, StringAnsi,
    StringDouble, StringSingle, Subcommand, Variable,
};

fn tokens(input: &str) -> Vec<(&str, TokenKind)> {
    lex(input)
        .into_iter()
        .map(|t| (t.span.slice(input).expect("token on char boundary"), t.kind))
        .collect()
}

fn roles(input: &str, known: &[&str]) -> Vec<(&'static str, Role)> {
    // Leak is fine in tests; keeps assertions readable.
    let input: &'static str = Box::leak(input.to_owned().into_boxed_str());
    highlight_with_known(input, |cmd| known.contains(&cmd))
        .into_iter()
        .map(|s| (s.span.slice(input).expect("span on char boundary"), s.role))
        .collect()
}

fn assert_tiles(input: &str, spans: &[HighlightSpan]) {
    let mut pos = 0;
    for span in spans {
        assert_eq!(
            span.span.start, pos,
            "gap or overlap in {input:?}: {spans:?}"
        );
        assert!(span.span.end > span.span.start, "empty span in {input:?}");
        assert!(
            span.span.slice(input).is_some(),
            "non-boundary span in {input:?}"
        );
        pos = span.span.end;
    }
    assert_eq!(pos, input.len(), "spans do not reach end of {input:?}");
}

fn assert_tokens_valid(input: &str) {
    let mut pos = 0;
    for token in lex(input) {
        assert!(token.span.start >= pos, "overlap in {input:?}");
        assert!(
            token.span.start < token.span.end,
            "empty token in {input:?}"
        );
        assert!(
            token.span.slice(input).is_some(),
            "bad token span in {input:?}"
        );
        pos = token.span.end;
    }
}

// ---------------------------------------------------------------- lexer

#[test]
fn lexes_pipeline_with_subcommand_and_flags() {
    assert_eq!(
        tokens("git log --oneline -n 5 | head"),
        [
            ("git", Command),
            ("log", Subcommand),
            ("--oneline", Flag),
            ("-n", Flag),
            ("5", Argument),
            ("|", Pipe),
            ("head", Command),
        ]
    );
}

#[test]
fn lexes_control_operators() {
    assert_eq!(
        tokens("a && b || c; d & e |& f"),
        [
            ("a", Command),
            ("&&", Operator),
            ("b", Command),
            ("||", Operator),
            ("c", Command),
            (";", Operator),
            ("d", Command),
            ("&", Operator),
            ("e", Command),
            ("|&", Pipe),
            ("f", Command),
        ]
    );
}

#[test]
fn lexes_quotes_and_expansions() {
    assert_eq!(
        tokens(r#"echo 'a b' "x $HOME y" $'\n' ${PATH} $(pwd) `id`"#),
        [
            ("echo", Command),
            ("'a b'", StringSingle),
            ("\"x ", StringDouble),
            ("$HOME", Variable),
            (" y\"", StringDouble),
            (r"$'\n'", StringAnsi),
            ("${PATH}", Variable),
            ("$(pwd)", Variable),
            ("`id`", Variable),
        ]
    );
}

#[test]
fn lexes_escapes_inside_words() {
    assert_eq!(
        tokens(r"ls my\ dir \; x"),
        [
            ("ls", Command),
            (r"my\ dir", Argument),
            (r"\;", Argument),
            ("x", Argument)
        ]
    );
    assert_eq!(
        tokens(r#"echo "a\"b""#),
        [("echo", Command), (r#""a\"b""#, StringDouble)]
    );
}

#[test]
fn lexes_assignments_before_command() {
    assert_eq!(
        tokens("FOO=bar BAZ+=./x make -j4"),
        [
            ("FOO=", Assignment),
            ("bar", Argument),
            ("BAZ+=", Assignment),
            ("./x", Path),
            ("make", Command),
            ("-j4", Flag),
        ]
    );
    assert_eq!(
        tokens("arr=(a b)"),
        [("arr=", Assignment), ("(a b)", Argument)]
    );
}

#[test]
fn lexes_redirects() {
    assert_eq!(
        tokens("cmd > out.txt 2>&1 >> log < in &> all 2> /dev/null"),
        [
            ("cmd", Command),
            (">", Redirect),
            ("out.txt", Argument),
            ("2>&1", Redirect),
            (">>", Redirect),
            ("log", Argument),
            ("<", Redirect),
            ("in", Argument),
            ("&>", Redirect),
            ("all", Argument),
            ("2>", Redirect),
            ("/dev/null", Path),
        ]
    );
    assert_eq!(
        tokens("diff <(ls a) <(ls b)"),
        [
            ("diff", Command),
            ("<(ls a)", Variable),
            ("<(ls b)", Variable)
        ]
    );
}

#[test]
fn lexes_comments_only_at_word_start() {
    assert_eq!(
        tokens("echo a#b # trailing comment"),
        [
            ("echo", Command),
            ("a#b", Argument),
            ("# trailing comment", Comment)
        ]
    );
}

#[test]
fn lexes_flags_with_values_and_paths() {
    assert_eq!(
        tokens("cargo build --target-dir=./out --release ~/x ../y /z . -- -n"),
        [
            ("cargo", Command),
            ("build", Subcommand),
            ("--target-dir=", Flag),
            ("./out", Path),
            ("--release", Flag),
            ("~/x", Path),
            ("../y", Path),
            ("/z", Path),
            (".", Path),
            ("--", Flag),
            ("-n", Argument),
        ]
    );
}

#[test]
fn lexes_keywords_and_command_positions() {
    assert_eq!(
        tokens("if true; then echo y; fi"),
        [
            ("if", Operator),
            ("true", Command),
            (";", Operator),
            ("then", Operator),
            ("echo", Command),
            ("y", Subcommand),
            (";", Operator),
            ("fi", Operator),
        ]
    );
    assert_eq!(
        tokens("for f in *.rs; do wc $f; done"),
        [
            ("for", Operator),
            ("f", Argument),
            ("in", Operator),
            ("*.rs", Argument),
            (";", Operator),
            ("do", Operator),
            ("wc", Command),
            ("$f", Variable),
            (";", Operator),
            ("done", Operator),
        ]
    );
    assert_eq!(
        tokens("(cd /tmp && ls)"),
        [
            ("(", Operator),
            ("cd", Command),
            ("/tmp", Path),
            ("&&", Operator),
            ("ls", Command),
            (")", Operator),
        ]
    );
}

#[test]
fn lexes_heredoc_bodies_as_strings() {
    let input = "cat <<EOF | wc -l\nhello $USER\nEOF\necho done";
    assert_eq!(
        tokens(input),
        [
            ("cat", Command),
            ("<<", Redirect),
            ("EOF", Argument),
            ("|", Pipe),
            ("wc", Command),
            ("-l", Flag),
            ("\n", Operator),
            ("hello $USER\n", StringDouble),
            ("EOF", Redirect),
            ("\n", Operator),
            ("echo", Command),
            ("done", Subcommand),
        ]
    );
    assert_eq!(
        tokens("cat <<-'X'\n\tbody\n\tX"),
        [
            ("cat", Command),
            ("<<-", Redirect),
            ("'X'", StringSingle),
            ("\n", Operator),
            ("\tbody\n", StringSingle),
            ("\tX", Redirect),
        ]
    );
}

#[test]
fn lexes_case_statement() {
    assert_eq!(
        tokens("case $x in a|b) ls;; *) pwd;; esac"),
        [
            ("case", Operator),
            ("$x", Variable),
            ("in", Operator),
            ("a", Argument),
            ("|", Pipe),
            ("b", Argument),
            (")", Operator),
            ("ls", Command),
            (";;", Operator),
            ("*", Argument),
            (")", Operator),
            ("pwd", Command),
            (";;", Operator),
            ("esac", Operator),
        ]
    );
}

#[test]
fn lexes_unicode_without_splitting_characters() {
    let input = "echo héllo 🦀 \"naïve 🎉\" $Ω";
    assert_tokens_valid(input);
    assert_eq!(tokens("échø 🦀")[0], ("échø", Command));
}

// ---------------------------------------------------------- completeness

#[test]
fn complete_commands() {
    for input in [
        "",
        "   ",
        "ls -la",
        "echo 'a' \"b\" $'c'",
        "echo $(date) ${HOME} `id`",
        "if true; then echo; fi",
        "for f in a b\ndo\n  echo $f\ndone",
        "while true; do sleep 1; done",
        "case $x in\n  a) echo a;;\nesac",
        "{ echo a; }",
        "(cd /tmp; ls)",
        "cat <<EOF\nbody\nEOF",
        "cat <<-EOF\n\tbody\n\tEOF\necho after",
        "cat <<'EOF' | wc\n$not $expanded\nEOF",
        "echo foo \\\nbar",
        "ls # comment with ' quote",
        "f() { echo hi; }",
        "echo }",
        "a=(1 2 3)",
        "(( x = 1 + 2 ))",
        "echo \"it's\"",
        "echo \\'",
        "echo a | grep b",
    ] {
        assert_eq!(
            check_completeness(input),
            Completeness::Complete,
            "{input:?}"
        );
    }
}

#[test]
fn incomplete_commands() {
    for (input, reason) in [
        ("echo 'abc", UnclosedSingleQuote),
        ("echo \"abc", UnclosedDoubleQuote),
        ("echo $'abc", UnclosedDoubleQuote),
        ("echo $(ls", UnclosedSubshell),
        ("echo `ls", UnclosedSubshell),
        ("(cd /tmp", UnclosedSubshell),
        ("echo ${HOME", UnclosedBrace),
        ("{ echo a", UnclosedBrace),
        ("echo foo \\", TrailingBackslash),
        ("echo foo \\\n", TrailingBackslash),
        ("ls |", TrailingOperator),
        ("ls &&", TrailingOperator),
        ("ls ||\n", TrailingOperator),
        ("ls | # comment", TrailingOperator),
        ("if true; then", UnclosedKeyword),
        ("for f in a b; do", UnclosedKeyword),
        ("while true\ndo\necho", UnclosedKeyword),
        ("until false; do x; ", UnclosedKeyword),
        ("select x in a b; do", UnclosedKeyword),
        ("case $x in", UnclosedKeyword),
        ("cat <<EOF", PendingHeredoc),
        ("cat <<EOF\nline one\n", PendingHeredoc),
        ("cat <<'END'\nEOF\n", PendingHeredoc),
        ("cat <<-EOF\n\tbody", PendingHeredoc),
        ("cat <<A <<B\na\nA\nb", PendingHeredoc),
        ("echo \"$(ls 'x", UnclosedSingleQuote),
        ("echo \"$(ls", UnclosedSubshell),
    ] {
        assert_eq!(
            check_completeness(input),
            Completeness::Incomplete(reason),
            "{input:?}"
        );
    }
}

// ------------------------------------------------------------ cursor context

#[test]
fn cursor_on_empty_buffer_is_empty() {
    for (input, cursor) in [("", 0), ("   ", 3), ("  ls", 0)] {
        let ctx = cursor_context(input, cursor);
        assert_eq!(ctx.position_kind, CursorPositionKind::Empty, "{input:?}");
        assert_eq!(
            ctx.replace_span,
            ByteSpan {
                start: cursor,
                end: cursor
            }
        );
    }
}

#[test]
fn cursor_in_command_position() {
    let ctx = cursor_context("gi", 2);
    assert_eq!(ctx.position_kind, CursorPositionKind::CommandPosition);
    assert_eq!(ctx.current_word, "gi");
    assert_eq!(ctx.command, None);
    assert_eq!(ctx.words, ["gi"]);
    assert_eq!(ctx.replace_span, ByteSpan { start: 0, end: 2 });

    let ctx = cursor_context("ls | gr", 7);
    assert_eq!(ctx.position_kind, CursorPositionKind::CommandPosition);
    assert_eq!(ctx.current_word, "gr");
    assert_eq!(ctx.replace_span, ByteSpan { start: 5, end: 7 });

    let ctx = cursor_context("FOO=1 BAR=2 ca", 14);
    assert_eq!(ctx.position_kind, CursorPositionKind::CommandPosition);
    assert_eq!(ctx.words, ["ca"]);

    let ctx = cursor_context("ls && ", 6);
    assert_eq!(ctx.position_kind, CursorPositionKind::CommandPosition);
    assert_eq!(ctx.current_word, "");
    assert_eq!(ctx.replace_span, ByteSpan { start: 6, end: 6 });
}

#[test]
fn cursor_on_subcommand_and_arguments() {
    let ctx = cursor_context("git checkout ma", 15);
    assert_eq!(ctx.command.as_deref(), Some("git"));
    assert_eq!(ctx.words, ["git", "checkout", "ma"]);
    assert_eq!(ctx.word_index, 2);
    assert_eq!(ctx.current_word, "ma");
    assert_eq!(ctx.replace_span, ByteSpan { start: 13, end: 15 });
    assert_eq!(ctx.position_kind, CursorPositionKind::SubcommandOrArg);

    // Cursor after a space starts a new empty word.
    let ctx = cursor_context("git ", 4);
    assert_eq!(ctx.words, ["git", ""]);
    assert_eq!(ctx.word_index, 1);
    assert_eq!(ctx.replace_span, ByteSpan { start: 4, end: 4 });

    // Cursor in the middle of a word replaces the whole word.
    let ctx = cursor_context("git status --short", 6);
    assert_eq!(ctx.current_word, "st");
    assert_eq!(ctx.words, ["git", "status"]);
    assert_eq!(ctx.replace_span, ByteSpan { start: 4, end: 10 });
}

#[test]
fn cursor_isolates_simple_command() {
    let ctx = cursor_context("cd /tmp && git sta; ls", 18);
    assert_eq!(ctx.command.as_deref(), Some("git"));
    assert_eq!(ctx.words, ["git", "sta"]);

    let ctx = cursor_context("echo a\nkubectl get po", 21);
    assert_eq!(ctx.command.as_deref(), Some("kubectl"));
    assert_eq!(ctx.words, ["kubectl", "get", "po"]);

    let ctx = cursor_context("ls > out -l", 11);
    assert_eq!(ctx.words, ["ls", "-l"]);
}

#[test]
fn cursor_flag_positions() {
    let ctx = cursor_context("ls --al", 7);
    assert_eq!(ctx.position_kind, CursorPositionKind::FlagName);
    assert_eq!(ctx.current_word, "--al");

    let ctx = cursor_context("cargo build --target=x86", 24);
    assert_eq!(
        ctx.position_kind,
        CursorPositionKind::FlagValue {
            flag: "--target".into()
        }
    );
    assert_eq!(ctx.current_word, "x86");
    assert_eq!(ctx.replace_span, ByteSpan { start: 21, end: 24 });

    let ctx = cursor_context("rm -- -fi", 9);
    assert_eq!(ctx.position_kind, CursorPositionKind::SubcommandOrArg);
}

#[test]
fn cursor_directory_redirect_and_variable_positions() {
    for input in ["cd ~/Proj", "pushd src", "z foo", "rmdir build"] {
        let ctx = cursor_context(input, input.len());
        assert_eq!(
            ctx.position_kind,
            CursorPositionKind::DirectoryArg,
            "{input:?}"
        );
    }

    let ctx = cursor_context("echo hi > ou", 12);
    assert_eq!(ctx.position_kind, CursorPositionKind::RedirectTarget);
    assert_eq!(ctx.current_word, "ou");
    let ctx = cursor_context("sort <", 6);
    assert_eq!(ctx.position_kind, CursorPositionKind::RedirectTarget);

    let ctx = cursor_context("echo $HO", 8);
    assert_eq!(ctx.position_kind, CursorPositionKind::VariableName);
    assert_eq!(ctx.current_word, "HO");
    assert_eq!(ctx.replace_span, ByteSpan { start: 6, end: 8 });

    let ctx = cursor_context("echo \"${PA}\"", 10);
    assert_eq!(ctx.position_kind, CursorPositionKind::VariableName);
    assert_eq!(ctx.current_word, "PA");
    assert_eq!(ctx.in_quotes, QuoteState::Double);

    let ctx = cursor_context("echo '$HO", 9);
    assert_ne!(ctx.position_kind, CursorPositionKind::VariableName);
    assert_eq!(ctx.in_quotes, QuoteState::Single);
}

#[test]
fn cursor_quote_states_and_unquoting() {
    let ctx = cursor_context("cat \"my fi", 10);
    assert_eq!(ctx.in_quotes, QuoteState::Double);
    assert_eq!(ctx.current_word, "my fi");
    assert_eq!(ctx.replace_span, ByteSpan { start: 4, end: 10 });

    let ctx = cursor_context("cat my\\ fi", 10);
    assert_eq!(ctx.in_quotes, QuoteState::None);
    assert_eq!(ctx.current_word, "my fi");

    let ctx = cursor_context("printf $'a\\tb", 13);
    assert_eq!(ctx.in_quotes, QuoteState::AnsiC);
    assert_eq!(ctx.current_word, "a\tb");
}

#[test]
fn cursor_inside_command_substitution() {
    let input = "echo $(git sta";
    let ctx = cursor_context(input, input.len());
    assert_eq!(ctx.command.as_deref(), Some("git"));
    assert_eq!(ctx.current_word, "sta");
    assert_eq!(ctx.replace_span, ByteSpan { start: 11, end: 14 });
}

#[test]
fn cursor_on_assignment_value_and_comment() {
    let ctx = cursor_context("PATH=./bi", 9);
    assert_eq!(ctx.position_kind, CursorPositionKind::SubcommandOrArg);
    assert_eq!(ctx.current_word, "./bi");
    assert_eq!(ctx.replace_span, ByteSpan { start: 5, end: 9 });

    let ctx = cursor_context("ls # note", 9);
    assert_eq!(ctx.position_kind, CursorPositionKind::Empty);
    assert_eq!(ctx.replace_span, ByteSpan { start: 9, end: 9 });
}

#[test]
fn cursor_is_clamped_to_char_boundary() {
    let input = "echo 🦀x";
    // Byte 7 is inside the 4-byte crab; clamp down to its start (5), which
    // inserts a new word before it.
    let ctx = cursor_context(input, 7);
    assert_eq!(ctx.replace_span, ByteSpan { start: 5, end: 5 });
    assert_eq!(ctx.current_word, "");
    let ctx = cursor_context(input, 999);
    assert_eq!(ctx.current_word, "🦀x");
}

// ------------------------------------------------------------- highlighting

#[test]
fn highlights_roles_and_invalid_commands() {
    assert_eq!(
        roles("git commit -m \"msg $X\" > /tmp/o # c", &["git"]),
        [
            ("git", Role::SyntaxCommand),
            (" ", Role::Default),
            ("commit", Role::SyntaxSubcommand),
            (" ", Role::Default),
            ("-m", Role::SyntaxFlag),
            (" ", Role::Default),
            ("\"msg ", Role::SyntaxString),
            ("$X", Role::SyntaxVariable),
            ("\"", Role::SyntaxString),
            (" ", Role::Default),
            (">", Role::SyntaxOperator),
            (" ", Role::Default),
            ("/tmp/o", Role::SyntaxPath),
            (" ", Role::Default),
            ("# c", Role::SyntaxComment),
        ]
    );
    assert_eq!(
        roles("nope | \\ls", &["ls"]),
        [
            ("nope", Role::SyntaxCommandInvalid),
            (" ", Role::Default),
            ("|", Role::SyntaxOperator),
            (" ", Role::Default),
            ("\\ls", Role::SyntaxCommand),
        ]
    );
}

#[test]
fn highlight_without_known_treats_commands_as_valid() {
    let input = "whatever --x";
    let spans = highlight(input);
    assert_tiles(input, &spans);
    assert_eq!(spans[0].role, Role::SyntaxCommand);
    assert_eq!(highlight(""), []);
}

// ------------------------------------------------- command validity

fn shell_names() -> ShellNames {
    let owned = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
    ShellNames {
        aliases: owned(&["gs", "ll"]),
        functions: owned(&["mkcd"]),
        builtins: owned(&["cd", "echo", "print"]),
        named_dirs: owned(&["proj"]),
        commands: owned(&["git", "gitk", "grep", "ls", "sh"]),
        ..ShellNames::default()
    }
}

/// Returns the role of every command token in `input` with the given cursor.
fn command_roles(input: &str, cursor: Option<usize>, names: &ShellNames) -> Vec<(String, Role)> {
    let spans = cursor.map_or_else(
        || highlight_with_names(input, names),
        |cursor| highlight_with_names_at(input, cursor, names),
    );
    assert_tiles(input, &spans);
    lex(input)
        .into_iter()
        .filter(|t| t.kind == Command)
        .map(|t| t.span)
        .map(|span| {
            let role = spans
                .iter()
                .find(|s| s.span.start <= span.start && span.end <= s.span.end)
                .expect("command covered by one span")
                .role;
            (span.slice(input).unwrap().to_owned(), role)
        })
        .collect()
}

fn command_role(input: &str, cursor: Option<usize>) -> Role {
    let roles = command_roles(input, cursor, &shell_names());
    assert_eq!(roles.len(), 1, "{input:?}: {roles:?}");
    roles[0].1
}

#[test]
fn unloaded_names_never_flag_commands() {
    let empty = ShellNames::default();
    for input in ["nosuchcmd -x", "grpe foo | xyz", "g"] {
        for (word, role) in command_roles(input, None, &empty)
            .into_iter()
            .chain(command_roles(input, Some(input.len()), &empty))
        {
            assert_eq!(role, Role::SyntaxCommand, "{input:?} {word:?}");
        }
    }
    // Named directories alone do not count as loaded command tables.
    let dirs_only = ShellNames {
        named_dirs: vec!["proj".to_owned()],
        ..ShellNames::default()
    };
    assert_eq!(
        command_roles("nosuchcmd", None, &dirs_only)[0].1,
        Role::SyntaxCommand
    );
}

#[test]
fn exact_names_from_every_table_are_valid() {
    for input in [
        "gs",
        "ll -a",
        "mkcd x",
        "cd /",
        "echo hi",
        "git status",
        "sh -c x",
    ] {
        assert_eq!(command_role(input, None), Role::SyntaxCommand, "{input:?}");
        assert_eq!(
            command_role(input, Some(input.len())),
            Role::SyntaxCommand,
            "{input:?} at end"
        );
        assert_eq!(
            command_role(input, Some(0)),
            Role::SyntaxCommand,
            "{input:?} at 0"
        );
    }
    // Escaped command words are compared unquoted.
    assert_eq!(command_role("\\ls", None), Role::SyntaxCommand);
}

#[test]
fn prefix_under_cursor_stays_neutral() {
    for (input, cursor) in [
        ("g", 1),
        ("gi", 2),
        ("gi", 0),
        ("gi", 1),
        ("gre foo", 3),
        ("mk", 2),
    ] {
        assert_eq!(
            command_role(input, Some(cursor)),
            Role::Default,
            "{input:?} @ {cursor}"
        );
    }
    // An exact name that is also a prefix of another (`git` < `gitk`) is valid.
    assert_eq!(command_role("git", Some(3)), Role::SyntaxCommand);
}

#[test]
fn prefix_after_cursor_leaves_word_is_invalid() {
    assert_eq!(command_role("gi ", Some(3)), Role::SyntaxCommandInvalid);
    assert_eq!(
        command_role("gi status", Some(9)),
        Role::SyntaxCommandInvalid
    );
    assert_eq!(command_role("gi", None), Role::SyntaxCommandInvalid);
}

#[test]
fn non_prefix_typos_are_invalid_even_under_cursor() {
    for input in ["lss", "gti", "xyzzy -v"] {
        assert_eq!(
            command_role(input, Some(input.len())),
            Role::SyntaxCommandInvalid,
            "{input:?}"
        );
        assert_eq!(command_role(input, None), Role::SyntaxCommandInvalid);
    }
}

#[test]
fn paths_expansions_globs_and_keywords_are_exempt() {
    for input in [
        "./run.sh",
        "/no/such/bin x",
        "~/bin/tool",
        "~proj",
        "nope* x",
        "nop? x",
        "ls[1] x",
        "-",
        "- ls",
        "foreach",
        "end",
        "repeat 3 ls",
    ] {
        for (word, role) in command_roles(input, None, &shell_names()) {
            assert_eq!(role, Role::SyntaxCommand, "{input:?} {word:?}");
        }
    }
    // Words glued to quotes or expansions resolve only at run time.
    for input in ["$EDITOR file", "`which ls` x", "gi\"t\" x"] {
        let spans = highlight_with_names(input, &shell_names());
        assert_tiles(input, &spans);
        assert!(
            spans.iter().all(|s| s.role != Role::SyntaxCommandInvalid),
            "{input:?}: {spans:?}"
        );
    }
}

#[test]
fn pipelines_classify_each_command_with_the_cursor() {
    let names = shell_names();
    let input = "git status | grpe foo";
    assert_eq!(
        command_roles(input, None, &names),
        [
            ("git".to_owned(), Role::SyntaxCommand),
            ("grpe".to_owned(), Role::SyntaxCommandInvalid),
        ]
    );
    let input = "lss | gre";
    assert_eq!(
        command_roles(input, Some(input.len()), &names),
        [
            ("lss".to_owned(), Role::SyntaxCommandInvalid),
            ("gre".to_owned(), Role::Default),
        ]
    );
    let input = "gi && ls";
    assert_eq!(
        command_roles(input, Some(2), &names),
        [
            ("gi".to_owned(), Role::Default),
            ("ls".to_owned(), Role::SyntaxCommand),
        ]
    );
}

#[test]
fn names_lookup_stays_fast_with_many_commands() {
    let mut names = shell_names();
    names.commands = (0..5_000).map(|i| format!("cmd{i:04}")).collect();
    names.commands.push("zzlast".to_owned());
    let input = "zzlast | cmd4999 | nosuch | cmd49";
    let start = std::time::Instant::now();
    let rounds = 200_u32;
    for _ in 0..rounds {
        let roles: Vec<Role> = command_roles(input, Some(input.len()), &names)
            .into_iter()
            .map(|(_, role)| role)
            .collect();
        assert_eq!(
            roles,
            [
                Role::SyntaxCommand,
                Role::SyntaxCommand,
                Role::SyntaxCommandInvalid,
                Role::Default,
            ]
        );
    }
    // Generous bound: catches accidental quadratic or allocating lookups, not jitter.
    let per_call = start.elapsed() / rounds;
    assert!(
        per_call < std::time::Duration::from_millis(2),
        "{per_call:?}"
    );
}

// ------------------------------------------------------- property tests

/// Small deterministic xorshift PRNG so the property test needs no extra crates.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
}

const ALPHABET: &[&str] = &[
    "'",
    "\"",
    "$",
    "$'",
    "${",
    "$(",
    "$((",
    "`",
    "\\",
    "\\\n",
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    "|",
    "||",
    "|&",
    "&",
    "&&",
    ";",
    ";;",
    "<",
    "<<",
    "<<-",
    "<<<",
    ">",
    ">>",
    "2>&1",
    "&>",
    "<(",
    "#",
    " ",
    "\t",
    "\n",
    "\r",
    "\0",
    "=",
    "-",
    "--",
    "~/",
    "./",
    "/",
    "a",
    "Z",
    "_",
    "0",
    "9",
    "*",
    "?",
    "!",
    "if",
    "then",
    "fi",
    "for",
    "in",
    "do",
    "done",
    "case",
    "esac",
    "while",
    "EOF",
    "cd",
    "git",
    "é",
    "🦀",
    "👩‍💻",
    "\u{feff}",
    "日本",
    "\u{7f}",
];

fn random_input(rng: &mut Rng) -> String {
    let len = rng.below(48);
    let mut s = String::new();
    for _ in 0..len {
        if rng.below(10) == 0 {
            // Arbitrary scalar value, including control characters.
            let c = char::from_u32(u32::try_from(rng.below(0x11_0000)).unwrap()).unwrap_or('x');
            s.push(c);
        } else {
            s.push_str(ALPHABET[rng.below(ALPHABET.len())]);
        }
    }
    s
}

fn check_invariants(input: &str, cursor: usize) {
    let spans = highlight(input);
    assert_tiles(input, &spans);
    let spans = highlight_with_known(input, |c| c.len() % 2 == 0);
    assert_tiles(input, &spans);
    let names = shell_names();
    assert_tiles(input, &highlight_with_names(input, &names));
    assert_tiles(input, &highlight_with_names_at(input, cursor, &names));
    assert_tokens_valid(input);
    let _ = check_completeness(input);
    let ctx = cursor_context(input, cursor);
    assert!(
        ctx.replace_span.start <= ctx.replace_span.end,
        "{input:?} @ {cursor}"
    );
    assert!(
        ctx.replace_span.slice(input).is_some(),
        "replace span {:?} invalid for {input:?} @ {cursor}",
        ctx.replace_span
    );
    assert!(
        ctx.words.is_empty() || ctx.words.len() == ctx.word_index + 1,
        "{input:?} @ {cursor}"
    );
}

#[test]
fn property_spans_tile_and_never_panic() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..20_000 {
        let input = random_input(&mut rng);
        let cursor = rng.below(input.len() + 3);
        check_invariants(&input, cursor);
    }
}

#[test]
fn property_long_lines_and_pathological_nesting() {
    let long = "echo \"$(".repeat(500) + &"a 🦀 ".repeat(2_000);
    check_invariants(&long, long.len() / 2);
    let parens = "(".repeat(5_000) + &")".repeat(4_999);
    check_invariants(&parens, 4_000);
    let quotes = "'\"".repeat(3_000);
    check_invariants(&quotes, 1);
    let nul = "\0".repeat(1_000) + "|";
    check_invariants(&nul, 10);
    assert_eq!(
        check_completeness(&nul),
        Completeness::Incomplete(TrailingOperator)
    );
}

#[test]
fn every_cursor_position_is_safe_on_corpus() {
    for input in [
        "git commit -m \"wip $(date +%s)\" && git push",
        "for f in *.txt; do\n  mv \"$f\" \"${f%.txt}.md\"\ndone",
        "cat <<EOF > out\nhello 🦀\nEOF\n",
        "FOO=bar ./run.sh --flag=val 2>&1 | tee log # done",
        "case $1 in (a|b) echo ab;; *) echo other;; esac",
        "echo $'tab\\there' 'unterminated",
    ] {
        for cursor in 0..=input.len() + 1 {
            check_invariants(input, cursor);
        }
    }
}
