//! Removes shell quoting from a raw word without performing expansions.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    None,
    Single,
    Double,
    Ansi,
}

/// Strips quotes and backslash escapes from `raw`, keeping expansions literal.
///
/// Unterminated quotes are tolerated: their content runs to the end of `raw`.
pub(super) fn unquote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut quote = Quote::None;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Quote::None => match c {
                '\\' => match chars.next() {
                    Some('\n') | None => {}
                    Some(next) => out.push(next),
                },
                '\'' => quote = Quote::Single,
                '"' => quote = Quote::Double,
                '$' if chars.peek() == Some(&'\'') => {
                    chars.next();
                    quote = Quote::Ansi;
                }
                _ => out.push(c),
            },
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                } else {
                    out.push(c);
                }
            }
            Quote::Double => match c {
                '"' => quote = Quote::None,
                '\\' => match chars.peek().copied() {
                    Some(next @ ('$' | '`' | '"' | '\\')) => {
                        chars.next();
                        out.push(next);
                    }
                    Some('\n') => {
                        chars.next();
                    }
                    _ => out.push('\\'),
                },
                _ => out.push(c),
            },
            Quote::Ansi => match c {
                '\'' => quote = Quote::None,
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('e' | 'E') => out.push('\u{1b}'),
                    Some(next @ ('\\' | '\'' | '"')) => out.push(next),
                    Some(next) => {
                        out.push('\\');
                        out.push(next);
                    }
                    None => out.push('\\'),
                },
                _ => out.push(c),
            },
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::unquote;

    #[test]
    fn strips_all_quote_styles() {
        assert_eq!(unquote(r"plain"), "plain");
        assert_eq!(unquote(r"'a b'"), "a b");
        assert_eq!(unquote(r#""a \"b\" $x""#), r#"a "b" $x"#);
        assert_eq!(unquote(r"$'a\tb'"), "a\tb");
        assert_eq!(unquote(r"a\ b"), "a b");
        assert_eq!(unquote(r#""unterminated"#), "unterminated");
        assert_eq!(unquote(r"trailing\"), "trailing");
        assert_eq!(unquote("~/my\\ dir/"), "~/my dir/");
    }
}
