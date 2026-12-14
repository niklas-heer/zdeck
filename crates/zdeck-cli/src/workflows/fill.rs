//! `zdeck workflow fill`: a small line-based form that asks for each
//! workflow parameter and renders the command as a draft.
//!
//! The form never runs the command. It either prints the quoted command for
//! review or starts a new zdeck with the command waiting in the editor. Typed
//! values are kept only in memory: they are not saved as defaults and never
//! reach zdeck's history, because they are read from standard input rather
//! than typed at a prompt.

use std::io::{self, BufRead, Write};

use super::model::{Workflow, check_value};

/// Failed attempts at one parameter before the form gives up.
const MAX_ATTEMPTS: usize = 3;

/// What the user did with the form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filled {
    /// The rendered command, ready for review.
    Draft(String),
    /// End of input (Ctrl-D): nothing was rendered.
    Cancelled,
}

/// Asks for every parameter of `flow` that `given` does not already set.
///
/// Each prompt shows the saved default. An empty line keeps the default, or
/// leaves a quoted `<name>` marker when there is none. An unsafe value is
/// refused and asked again, at most [`MAX_ATTEMPTS`] times. End of input
/// cancels the whole form.
///
/// # Errors
///
/// Fails when `given` is invalid, a parameter keeps getting unsafe values, or
/// reading or writing fails.
pub fn run_form(
    flow: &Workflow,
    given: &[(String, String)],
    input: &mut impl BufRead,
    prompt: &mut impl Write,
) -> io::Result<Filled> {
    // Reject bad --param values before asking anything.
    flow.render(given).map_err(super::invalid)?;
    let mut values = given.to_vec();
    let open: Vec<_> = flow
        .params
        .iter()
        .filter(|param| !given.iter().any(|(key, _)| key == &param.name))
        .collect();
    if !open.is_empty() {
        writeln!(
            prompt,
            "Fill in '{}'. Enter keeps the default; Ctrl-D cancels.",
            flow.name
        )?;
    }
    for param in open {
        let hint = param.default.as_deref().map_or_else(
            || "no default".to_owned(),
            |value| format!("default {value}"),
        );
        let mut attempts: usize = 0;
        loop {
            write!(prompt, "  {} ({hint}): ", param.name)?;
            prompt.flush()?;
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                writeln!(prompt)?;
                return Ok(Filled::Cancelled);
            }
            let value = line.trim_end_matches(['\n', '\r']);
            if value.is_empty() {
                if param.default.is_none() {
                    writeln!(prompt, "    left as '<{}>' for you to edit", param.name)?;
                }
                break;
            }
            match check_value(&param.name, value) {
                Ok(()) => {
                    values.push((param.name.clone(), value.to_owned()));
                    break;
                }
                Err(message) => {
                    attempts = attempts.saturating_add(1);
                    writeln!(prompt, "    {message}")?;
                    if attempts >= MAX_ATTEMPTS {
                        return Err(super::invalid(format!(
                            "gave up on '{}' after {MAX_ATTEMPTS} attempts",
                            param.name
                        )));
                    }
                }
            }
        }
    }
    flow.render(&values)
        .map(Filled::Draft)
        .map_err(super::invalid)
}

#[cfg(test)]
mod tests {
    use super::super::model::Param;
    use super::*;

    fn flow() -> Workflow {
        Workflow {
            name: "restart".into(),
            template: "kubectl -n {ns} rollout restart deploy/{app}".into(),
            params: vec![
                Param {
                    name: "ns".into(),
                    default: Some("prod".into()),
                },
                Param {
                    name: "app".into(),
                    default: None,
                },
            ],
            description: None,
            dir: None,
        }
    }

    fn fill(given: &[(&str, &str)], typed: &str) -> (io::Result<Filled>, String) {
        let given: Vec<(String, String)> = given
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let mut out = Vec::new();
        let result = run_form(&flow(), &given, &mut typed.as_bytes(), &mut out);
        (result, String::from_utf8_lossy(&out).into_owned())
    }

    #[test]
    fn empty_lines_keep_defaults_and_markers() {
        let (result, shown) = fill(&[], "\n\n");
        assert_eq!(
            result.expect("form"),
            Filled::Draft("kubectl -n prod rollout restart deploy/'<app>'".into())
        );
        assert!(shown.contains("ns (default prod): "), "{shown}");
        assert!(shown.contains("app (no default): "), "{shown}");
        assert!(shown.contains("left as '<app>'"), "{shown}");
    }

    #[test]
    fn typed_values_are_quoted_as_one_word() {
        let (result, _) = fill(&[], "staging\r\nweb; rm -rf ~\n");
        assert_eq!(
            result.expect("form"),
            Filled::Draft("kubectl -n staging rollout restart deploy/'web; rm -rf ~'".into())
        );
    }

    #[test]
    fn given_values_skip_their_prompt() {
        let (result, shown) = fill(&[("app", "api")], "\n");
        assert_eq!(
            result.expect("form"),
            Filled::Draft("kubectl -n prod rollout restart deploy/api".into())
        );
        assert!(!shown.contains("app ("), "{shown}");
        let (none, shown) = fill(&[("app", "api"), ("ns", "x")], "");
        assert!(matches!(none.expect("form"), Filled::Draft(_)));
        assert!(shown.is_empty(), "nothing to ask: {shown}");
    }

    #[test]
    fn end_of_input_cancels() {
        let (result, _) = fill(&[], "dev\n");
        assert_eq!(result.expect("form"), Filled::Cancelled);
    }

    #[test]
    fn unsafe_values_are_asked_again_then_refused() {
        let (result, shown) = fill(&[], "\nghp_abcdefghijklmnopqrstuvwxyz0123\napi\n");
        assert_eq!(
            result.expect("form"),
            Filled::Draft("kubectl -n prod rollout restart deploy/api".into())
        );
        assert!(shown.contains("secret"), "{shown}");
        let bad = "\u{1b}[2J\n";
        let (result, _) = fill(&[], &format!("\n{bad}{bad}{bad}"));
        assert!(result.is_err());
        let (result, _) = fill(&[("zz", "1")], "");
        assert!(result.is_err(), "unknown --param fails before prompting");
    }
}
