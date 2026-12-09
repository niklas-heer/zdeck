//! Small, forgiving shell word splitter used by the X-Ray analyzer.
//!
//! It splits a command buffer into simple commands joined by pipes and list
//! operators, keeps each word's source text next to its dequoted text, and
//! records whether the word contains unquoted glob characters. It never
//! fails: unterminated quotes and substitutions simply run to the end of the
//! input. Command and process substitutions stay inside their word.

use std::iter::Peekable;
use std::str::Chars;

/// One shell word.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Word {
    /// Text with quotes and backslash escapes removed. Expansions stay literal.
    pub text: String,
    /// Source text exactly as typed.
    pub raw: String,
    /// Whether any part of the word was quoted or escaped.
    pub quoted: bool,
    /// Whether the word holds an unquoted `*`, `?`, or `[...]`.
    pub glob: bool,
    /// Unquoted `[` seen, waiting for its `]`.
    open_bracket: bool,
}

/// A redirection attached to a simple command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redirect {
    /// `>`, `>>`, `<`, and friends with their target word.
    Target(Word),
    /// Here-document body (`<<EOF ... EOF`).
    Heredoc(String),
}

/// One simple command: its words, redirections, and how it joins the previous one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Segment {
    /// Command words in order, including assignments and wrappers.
    pub words: Vec<Word>,
    /// Redirections, in order.
    pub redirects: Vec<Redirect>,
    /// Whether standard input comes from the previous command through `|`.
    pub piped: bool,
}

/// Splits `input` into simple commands in source order.
#[must_use]
pub fn segments(input: &str) -> Vec<Segment> {
    let mut lexer = Lexer {
        chars: input.chars().peekable(),
        out: Vec::new(),
        current: Segment::default(),
        word: None,
        redirect_pending: false,
        heredocs: Vec::new(),
    };
    lexer.run();
    lexer.out
}

struct Lexer<'a> {
    chars: Peekable<Chars<'a>>,
    out: Vec<Segment>,
    current: Segment,
    word: Option<Word>,
    redirect_pending: bool,
    /// Here-document delimiters waiting for the next newline: `(delimiter, strip_tabs)`.
    heredocs: Vec<(String, bool)>,
}

impl Lexer<'_> {
    fn run(&mut self) {
        while let Some(ch) = self.chars.next() {
            match ch {
                ' ' | '\t' => self.finish_word(),
                '\n' => {
                    self.finish_word();
                    self.read_heredoc_bodies();
                    self.end_segment(false);
                }
                '#' if self.word.is_none() => self.skip_comment(),
                '|' => self.pipe(),
                '&' => self.ampersand(),
                '(' if self.word.is_some() => {
                    // Zsh glob qualifiers and ksh-style patterns: `*(.)`, `@(a|b)`.
                    let word = self.word_mut();
                    word.raw.push('(');
                    word.text.push('(');
                    self.read_balanced('(', ')');
                }
                ';' | '(' | ')' => {
                    self.finish_word();
                    self.end_segment(false);
                }
                '<' | '>' if self.chars.peek() == Some(&'(') => {
                    self.chars.next();
                    let word = self.word_mut();
                    word.raw.push(ch);
                    word.raw.push('(');
                    word.text.push(ch);
                    word.text.push('(');
                    self.read_balanced('(', ')');
                }
                '<' | '>' => {
                    if self
                        .word
                        .as_ref()
                        .is_some_and(|word| !word.raw.chars().all(|c| c.is_ascii_digit()))
                    {
                        self.finish_word();
                    } else {
                        // A leading file descriptor (`2>`) belongs to the operator.
                        self.word = None;
                    }
                    self.redirect_operator(ch);
                }
                '\'' => self.single_quoted(),
                '"' => self.double_quoted(),
                '\\' => match self.chars.next() {
                    Some('\n') | None => {}
                    Some(next) => {
                        let word = self.word_mut();
                        word.raw.push('\\');
                        word.raw.push(next);
                        word.text.push(next);
                        word.quoted = true;
                    }
                },
                '$' => self.dollar(),
                '`' => {
                    let word = self.word_mut();
                    word.raw.push('`');
                    word.text.push('`');
                    self.read_until_backtick();
                }
                _ => {
                    let word = self.word_mut();
                    word.raw.push(ch);
                    word.text.push(ch);
                    match ch {
                        '*' | '?' => word.glob = true,
                        '[' => word.open_bracket = true,
                        ']' if word.open_bracket => word.glob = true,
                        _ => {}
                    }
                }
            }
        }
        self.finish_word();
        self.end_segment(false);
    }

    /// `|`, `|&` (pipes) or `||` (list).
    fn pipe(&mut self) {
        self.finish_word();
        match self.chars.peek() {
            Some('|') => {
                self.chars.next();
                self.end_segment(false);
            }
            Some('&') => {
                self.chars.next();
                self.end_segment(true);
            }
            _ => self.end_segment(true),
        }
    }

    /// `&&` and `&` (lists) or `&>` (redirection).
    fn ampersand(&mut self) {
        self.finish_word();
        match self.chars.peek() {
            Some('&') => {
                self.chars.next();
                self.end_segment(false);
            }
            Some('>') => {
                self.chars.next();
                self.redirect_operator('>');
            }
            _ => self.end_segment(false),
        }
    }

    fn word_mut(&mut self) -> &mut Word {
        self.word.get_or_insert_with(Word::default)
    }

    fn finish_word(&mut self) {
        let Some(word) = self.word.take() else {
            return;
        };
        if std::mem::take(&mut self.redirect_pending) {
            self.current.redirects.push(Redirect::Target(word));
        } else {
            self.current.words.push(word);
        }
    }

    fn end_segment(&mut self, pipe_next: bool) {
        self.redirect_pending = false;
        let segment = std::mem::take(&mut self.current);
        if !segment.words.is_empty() || !segment.redirects.is_empty() {
            self.out.push(segment);
        }
        self.current.piped = pipe_next;
    }

    fn skip_comment(&mut self) {
        while let Some(&ch) = self.chars.peek() {
            if ch == '\n' {
                break;
            }
            self.chars.next();
        }
    }

    /// Consumes the rest of a redirection operator starting with `first`.
    fn redirect_operator(&mut self, first: char) {
        let mut heredoc = false;
        let mut strip_tabs = false;
        if first == '<' && self.chars.peek() == Some(&'<') {
            self.chars.next();
            if self.chars.peek() == Some(&'<') {
                // `<<<` here-string: its word is ordinary input.
                self.chars.next();
            } else {
                heredoc = true;
                if self.chars.peek() == Some(&'-') {
                    self.chars.next();
                    strip_tabs = true;
                }
            }
        } else {
            while matches!(self.chars.peek(), Some('>' | '&' | '|')) {
                self.chars.next();
            }
        }
        if heredoc {
            self.heredoc_delimiter(strip_tabs);
        } else {
            self.redirect_pending = true;
        }
    }

    /// Reads a here-document delimiter word and queues its body.
    fn heredoc_delimiter(&mut self, strip_tabs: bool) {
        while matches!(self.chars.peek(), Some(' ' | '\t')) {
            self.chars.next();
        }
        let mut delimiter = String::new();
        while let Some(&ch) = self.chars.peek() {
            if ch.is_whitespace() || matches!(ch, ';' | '|' | '&' | '<' | '>' | '(' | ')') {
                break;
            }
            self.chars.next();
            if !matches!(ch, '\'' | '"' | '\\') {
                delimiter.push(ch);
            }
        }
        if !delimiter.is_empty() {
            self.heredocs.push((delimiter, strip_tabs));
        }
    }

    /// Consumes queued here-document bodies after a newline.
    fn read_heredoc_bodies(&mut self) {
        for (delimiter, strip_tabs) in std::mem::take(&mut self.heredocs) {
            let mut body = String::new();
            loop {
                let mut line = String::new();
                let mut ended = true;
                for ch in self.chars.by_ref() {
                    if ch == '\n' {
                        ended = false;
                        break;
                    }
                    line.push(ch);
                }
                let check = if strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                if check == delimiter {
                    break;
                }
                body.push_str(&line);
                body.push('\n');
                if ended {
                    break;
                }
            }
            self.current.redirects.push(Redirect::Heredoc(body));
        }
    }

    fn single_quoted(&mut self) {
        let word = self.word.get_or_insert_with(Word::default);
        word.quoted = true;
        word.raw.push('\'');
        for ch in self.chars.by_ref() {
            word.raw.push(ch);
            if ch == '\'' {
                return;
            }
            word.text.push(ch);
        }
    }

    fn double_quoted(&mut self) {
        self.word_mut().quoted = true;
        self.word_mut().raw.push('"');
        while let Some(ch) = self.chars.next() {
            match ch {
                '"' => {
                    self.word_mut().raw.push('"');
                    return;
                }
                '\\' => {
                    let next = self.chars.next();
                    let word = self.word_mut();
                    word.raw.push('\\');
                    match next {
                        Some(next @ ('"' | '\\' | '$' | '`')) => {
                            word.raw.push(next);
                            word.text.push(next);
                        }
                        Some('\n') => word.raw.push('\n'),
                        Some(next) => {
                            word.raw.push(next);
                            word.text.push('\\');
                            word.text.push(next);
                        }
                        None => {}
                    }
                }
                '$' => self.dollar(),
                '`' => {
                    let word = self.word_mut();
                    word.raw.push('`');
                    word.text.push('`');
                    self.read_until_backtick();
                }
                _ => {
                    let word = self.word_mut();
                    word.raw.push(ch);
                    word.text.push(ch);
                }
            }
        }
    }

    /// Reads `$...`: substitutions, parameter braces, and ANSI-C strings.
    fn dollar(&mut self) {
        let word = self.word.get_or_insert_with(Word::default);
        match self.chars.peek() {
            Some('(') => {
                self.chars.next();
                word.raw.push_str("$(");
                word.text.push_str("$(");
                self.read_balanced('(', ')');
            }
            Some('{') => {
                self.chars.next();
                word.raw.push_str("${");
                word.text.push_str("${");
                self.read_balanced('{', '}');
            }
            Some('\'') => {
                self.chars.next();
                word.quoted = true;
                word.raw.push_str("$'");
                let mut escaped = false;
                for ch in self.chars.by_ref() {
                    word.raw.push(ch);
                    if escaped {
                        escaped = false;
                        word.text.push(ch);
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '\'' {
                        return;
                    } else {
                        word.text.push(ch);
                    }
                }
            }
            _ => {
                word.raw.push('$');
                word.text.push('$');
            }
        }
    }

    /// Copies text up to the `close` that balances an already consumed `open`.
    fn read_balanced(&mut self, open: char, close: char) {
        let mut depth: usize = 1;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        let Some(word) = self.word.as_mut() else {
            return;
        };
        for ch in self.chars.by_ref() {
            word.raw.push(ch);
            word.text.push(ch);
            if escaped {
                escaped = false;
                continue;
            }
            match (quote, ch) {
                (Some('\''), '\'') | (Some('"'), '"') => quote = None,
                (Some('\''), _) => {}
                (_, '\\') => escaped = true,
                (None, '\'' | '"') => quote = Some(ch),
                (None, c) if c == open => depth = depth.saturating_add(1),
                (None, c) if c == close => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    fn read_until_backtick(&mut self) {
        let Some(word) = self.word.as_mut() else {
            return;
        };
        let mut escaped = false;
        for ch in self.chars.by_ref() {
            word.raw.push(ch);
            word.text.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '`' {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(segment: &Segment) -> Vec<&str> {
        segment.words.iter().map(|w| w.text.as_str()).collect()
    }

    #[test]
    fn splits_pipelines_and_lists() {
        let segs = segments("a b | c && d; e || f |& g");
        let got: Vec<(Vec<&str>, bool)> = segs.iter().map(|s| (words(s), s.piped)).collect();
        assert_eq!(
            got,
            vec![
                (vec!["a", "b"], false),
                (vec!["c"], true),
                (vec!["d"], false),
                (vec!["e"], false),
                (vec!["f"], false),
                (vec!["g"], true),
            ]
        );
    }

    #[test]
    fn dequotes_and_tracks_globs() {
        let segs = segments(r#"ls "a b" 'c*' d\ e *.rs x[ab] [ y"#);
        let seg = &segs[0];
        assert_eq!(
            words(seg),
            vec!["ls", "a b", "c*", "d e", "*.rs", "x[ab]", "[", "y"]
        );
        let globs: Vec<bool> = seg.words.iter().map(|w| w.glob).collect();
        assert_eq!(
            globs,
            vec![false, false, false, false, true, true, false, false]
        );
        assert!(seg.words[1].quoted && seg.words[3].quoted && !seg.words[4].quoted);
    }

    #[test]
    fn substitutions_stay_in_one_word() {
        let segs = segments("bash <(curl -s x | sh) $(echo a; b) `c d`");
        assert_eq!(segs.len(), 1);
        assert_eq!(
            words(&segs[0]),
            vec!["bash", "<(curl -s x | sh)", "$(echo a; b)", "`c d`"]
        );
    }

    #[test]
    fn redirects_and_heredocs() {
        let segs = segments("cat 2>/dev/null > /dev/sda <<EOF\nDROP TABLE x;\nEOF\necho hi");
        assert_eq!(words(&segs[0]), vec!["cat"]);
        assert_eq!(segs[0].redirects.len(), 3);
        assert!(matches!(&segs[0].redirects[1], Redirect::Target(w) if w.text == "/dev/sda"));
        assert!(matches!(&segs[0].redirects[2], Redirect::Heredoc(b) if b == "DROP TABLE x;\n"));
        assert_eq!(words(&segs[1]), vec!["echo", "hi"]);
    }

    #[test]
    fn comments_and_unterminated_input_never_panic() {
        assert_eq!(segments("# rm -rf /"), Vec::new());
        let segs = segments("echo 'unterminated $(x \"y");
        assert_eq!(segs.len(), 1);
        for input in ["\\", "$", "${", "$(", "`", "<<", "<<-", "a <", "'", "\""] {
            let _ = segments(input);
        }
    }
}
