//! Review and fill literal command arguments without leaving the current prompt.
use super::Deck;
use crate::output::{is_invisible, quote_literal_word, sensitive_script};
use crate::overlay::OverlayState;
use crate::{
    Action, ByteSpan, Effect, OverlayKind, OverlayView, ProjectTask, TokenKind, info, syntax,
};

/// A checked template from a single snapshot of a workflow or example.
#[derive(Clone, Debug)]
pub struct CommandForm {
    /// Display name.
    pub name: String,
    /// Original text, never searched again after substitution.
    pub template: String,
    /// Editable names and default values in navigation order.
    pub fields: Vec<(String, Option<String>)>,
    /// Non-overlapping byte ranges and their field indices, in source order.
    pub slots: Vec<(ByteSpan, usize)>,
}

#[derive(Clone, Debug)]
pub(super) struct Editing {
    spec: CommandForm,
    example: bool,
    values: Vec<String>,
    index: usize,
    error: Option<&'static str>,
}

impl CommandForm {
    // Only whole, unexpanded arguments are editable. A provider can supply
    // shell syntax, so don't try to splice values into compound expressions.
    fn example(line: &str) -> Self {
        let mut form = Self {
            name: "Example".into(),
            template: line.into(),
            fields: vec![],
            slots: vec![],
        };
        let mut spec = None;
        for token in syntax::lex(line) {
            let span = token.span;
            let Some(word) = line.get(span.start..span.end) else {
                break;
            };
            match token.kind {
                TokenKind::Command => {
                    spec = info::builtin::lookup(word);
                    continue;
                }
                TokenKind::Flag => continue,
                TokenKind::Argument
                | TokenKind::Path
                | TokenKind::Subcommand
                | TokenKind::StringSingle
                | TokenKind::StringDouble => {}
                _ => break,
            }
            if let Some(sub) = spec.and_then(|s| s.subcommand(word)) {
                spec = Some(sub);
                continue;
            }
            spec = None;
            if form.fields.len() == 16
                || word.contains(['$', '`', '\\'])
                || !line
                    .get(..span.start)
                    .is_some_and(|s| s.ends_with(char::is_whitespace))
                || !line
                    .get(span.end..)
                    .is_some_and(|s| s.is_empty() || s.starts_with(char::is_whitespace))
            {
                continue;
            }
            let default = word.trim_matches(['\'', '"']);
            if default.is_empty() || default.len() > 1024 {
                continue;
            }
            form.slots.push((span, form.fields.len()));
            form.fields
                .push((default.to_owned(), Some(default.to_owned())));
        }
        form
    }
}

impl Editing {
    fn render(&self, preview: bool) -> Option<String> {
        let mut result = String::new();
        let mut last = 0;
        for &(span, i) in &self.spec.slots {
            result.push_str(self.spec.template.get(last..span.start)?);
            let (name, default) = self.spec.fields.get(i)?;
            let typed = self.values.get(i)?;
            let value = if typed.is_empty() {
                default.as_deref()
            } else {
                Some(typed.as_str())
            };
            if typed.is_empty() && self.example {
                result.push_str(self.spec.template.get(span.start..span.end)?);
            } else if let Some(value) = value {
                if sensitive_script(value) {
                    return None;
                }
                result.push_str(&quote_literal_word(value)?);
            } else if preview {
                result.push('{');
                result.push_str(name);
                result.push('}');
            } else {
                return None;
            }
            last = span.end;
            if result.len() > 16384 {
                return None;
            }
        }
        result.push_str(self.spec.template.get(last..)?);
        (result.len() <= 16384 && !sensitive_script(&result)).then_some(result)
    }

    pub(super) fn decorate(&self, view: &mut OverlayView) {
        let Some((name, default)) = self.spec.fields.get(self.index) else {
            return;
        };
        view.title = Some(format!(
            "{} · {}/{} · {name}",
            self.spec.name,
            self.index.saturating_add(1),
            self.spec.fields.len()
        ));
        view.query = self.values.get(self.index).cloned().unwrap_or_default();
        view.footer_hint = Some(
            self.error
                .unwrap_or("Tab next · Shift-Tab back · Enter edit · Esc cancel")
                .into(),
        );
        if let Some(row) = view.rows.first_mut() {
            row.primary = self
                .render(true)
                .unwrap_or_else(|| "Check field values".into());
            row.secondary = Some(
                default
                    .as_ref()
                    .map_or_else(|| "Required".into(), |d| format!("Default: {d}")),
            );
        }
    }

    fn input(&mut self, action: &Action) {
        self.error = None;
        let count = self.values.len();
        let Some(value) = self.values.get_mut(self.index) else {
            return;
        };
        match action {
            Action::MenuPrev | Action::TabCompletePrev => {
                self.index = self
                    .index
                    .checked_sub(1)
                    .unwrap_or_else(|| count.saturating_sub(1));
            }
            Action::MenuNext | Action::OverlayToggleMark => {
                self.index = self.index.saturating_add(1).checked_rem(count).unwrap_or(0);
            }
            Action::DeleteBackward => {
                value.pop();
            }
            Action::KillToStart => value.clear(),
            Action::InsertChar(_) | Action::Paste(_) => {
                let mut next = value.clone();
                match action {
                    Action::InsertChar(ch) => next.push(*ch),
                    Action::Paste(text) => next.push_str(text),
                    _ => return,
                }
                if next.len() > 1024 || !safe_text(&next) {
                    value.clear();
                    self.error =
                        Some("Value rejected · check length, control characters or secrets");
                } else {
                    *value = next;
                }
            }
            _ => {}
        }
    }
}

fn safe_text(text: &str) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() || is_invisible(c) || matches!(c, '\u{2028}' | '\u{2029}'))
        && !sensitive_script(text)
}

impl Deck {
    pub(super) fn open_examples(&mut self, effects: &mut Vec<Effect>) {
        let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
        let selected = self
            .menu
            .selected_candidate()
            .map(|ranked| &ranked.candidate);
        let examples = info::build_info_view(&ctx, selected, self.merged_info_data().as_ref())
            .map(|info| info.examples)
            .unwrap_or_default();
        if !self.prepare_overlay(effects) {
            return;
        }
        let mut picker = OverlayState::new(OverlayKind::Suggestions);
        let rows = examples
            .into_iter()
            .filter(|s| s.len() <= 4096 && safe_text(s))
            .map(|command| {
                let form = CommandForm::example(&command);
                if !form.fields.is_empty() {
                    self.workspace.forms.push((command.clone(), form));
                }
                ProjectTask {
                    command,
                    description: None,
                    preview: None,
                    workspace: None,
                }
            })
            .collect();
        picker.set_tasks(rows, false);
        picker.set_empty_hint(Some("No example found · try tar -c at the prompt".into()));
        self.workspace.picker_title = Some("Command examples");
        self.overlay = Some(picker);
        self.bump_generation(effects);
        self.redraw(effects);
    }

    pub(super) fn start_form(&mut self, effects: &mut Vec<Effect>) -> bool {
        let Some(key) = self.overlay.as_ref().and_then(OverlayState::selected_key) else {
            return false;
        };
        let Some((_, spec)) = self.workspace.forms.iter().find(|(k, _)| k == key) else {
            return false;
        };
        let mut picker = OverlayState::new(OverlayKind::Suggestions);
        picker.set_tasks(
            vec![ProjectTask {
                command: spec.template.clone(),
                description: None,
                workspace: None,
                preview: None,
            }],
            false,
        );
        self.workspace.form = Some(Editing {
            values: vec![String::new(); spec.fields.len()],
            spec: spec.clone(),
            example: self.workspace.picker_title.is_some(),
            index: 0,
            error: None,
        });
        self.overlay = Some(picker);
        self.bump_generation(effects);
        self.redraw(effects);
        true
    }

    pub(super) fn form_input(&mut self, action: &Action, effects: &mut Vec<Effect>) {
        let Some(form) = self.workspace.form.as_mut() else {
            return;
        };
        match action {
            Action::Dismiss | Action::CancelLine => self.close_overlay(effects, true),
            Action::Submit | Action::MenuAccept => {
                if let Some(command) = form.render(false) {
                    self.close_overlay(effects, false);
                    self.editor.set_text(command);
                    self.on_buffer_changed(effects);
                } else {
                    if let Some(i) = form.spec.fields.iter().enumerate().position(|(i, (_, d))| {
                        d.is_none() && form.values.get(i).is_some_and(String::is_empty)
                    }) {
                        form.index = i;
                    }
                    form.error = Some("Fill required fields · check for secrets or long values");
                }
            }
            _ => form.input(action),
        }
        self.redraw(effects);
    }
}
