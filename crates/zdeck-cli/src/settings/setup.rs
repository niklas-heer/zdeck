//! Guided setup shares settings values, theme previews and the TOML writer.
mod view;

use std::fs;
use std::io::{self, IsTerminal};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ratatui::Frame;
use zdeck_core::deck::Practice;
use zdeck_core::setup::{Action, Guide, Page};
use zdeck_core::{InputEvent, Size};
use zdeck_pty::guard::TerminalGuard;
use zdeck_tui::Theme;

use super::model::{Field, Model, ThemeChoice};
use super::run::{Screen, display_path, interact};
use crate::config::{self, FileConfig};
use crate::config_write::save_config_updates;
use crate::shell::{ShellHost, SystemHost, detect_shell};

const MIN_COLS: u16 = 48;
const MIN_ROWS: u16 = 17;

const fn fits(size: Size) -> bool {
    size.cols >= MIN_COLS && size.rows >= MIN_ROWS
}

fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Called only for a plain launch. Returning None hands stdin to the shell.
pub fn first_run() -> Option<ExitCode> {
    if !interactive()
        || std::env::var_os("ZDECK_NO_SETUP").as_deref() == Some("1".as_ref())
        || std::env::var_os("CI").is_some()
        || std::env::var_os("TERM").as_deref() == Some("dumb".as_ref())
    {
        return None;
    }
    let path = FileConfig::default_path()?;
    if !path.is_absolute() || !absent(&path) || !absent(&path.with_extension("mr")) {
        return None;
    }
    let state = crate::history_store::state_dir()?;
    let marker = state.join("setup-dismissed");
    if !absent(&marker) || !TerminalGuard::query_size().is_ok_and(fits) {
        return None;
    }
    detect_shell(
        std::env::var("SHELL").ok().as_deref(),
        &SystemHost::from_env(),
    )?;
    match guide(&path, true) {
        Ok(Finish::Saved) => {}
        Ok(Finish::Skipped) => {
            if let Err(error) = fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&state)
                .and_then(|()| fs::File::create_new(marker))
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                eprintln!("zdeck: could not remember setup dismissal: {error}");
            }
        }
        Ok(Finish::Cancelled) => return Some(ExitCode::from(130)),
        Err(error) => eprintln!("zdeck: skipping setup: {error}"),
    }
    None
}

pub fn run(path: Option<PathBuf>) -> ExitCode {
    let Some(path) = path.or_else(FileConfig::default_path) else {
        eprintln!("zdeck setup: set HOME or XDG_CONFIG_HOME, or pass --config");
        return ExitCode::FAILURE;
    };
    match guide(&path, false) {
        Ok(Finish::Saved) => {
            println!("Setup complete. Run zdeck to use your settings or zdeck tour to practice.");
            ExitCode::SUCCESS
        }
        Ok(Finish::Skipped) => ExitCode::SUCCESS,
        Ok(Finish::Cancelled) => ExitCode::from(130),
        Err(error) => {
            eprintln!("zdeck setup: {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Clone, Copy)]
enum Finish {
    Saved,
    Skipped,
    Cancelled,
}

fn guide(path: &Path, automatic: bool) -> io::Result<Finish> {
    if !interactive() {
        return Err(io::Error::other("needs an interactive terminal"));
    }
    let fresh = absent(path);
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mr"))
        || (fresh && !absent(&path.with_extension("mr")))
    {
        return Err(io::Error::other(
            "Morrow configuration is read-only here. Edit the .mr file directly.",
        ));
    }
    let (config, warning) = FileConfig::load_from(path);
    if let Some(message) = warning {
        return Err(io::Error::other(message));
    }
    let mut model = Model::new(&config, ThemeChoice::catalog(config::omarchy_available()));
    let host = SystemHost::from_env();
    let dirs = host.path_dirs();
    model.available_shells(|name| dirs.iter().any(|dir| host.is_executable(&dir.join(name))));
    let original = Page::QUESTIONS
        .into_iter()
        .flat_map(fields)
        .map(|&field| view::label(&model, field))
        .collect();
    let mut wizard = Wizard {
        original,
        model,
        automatic,
        path,
        fresh,
        shown_path: display_path(path),
        error: None,
        guide: Guide::default(),
        practice: None,
        finish: Finish::Cancelled,
    };
    interact(&mut wizard)?;
    Ok(wizard.finish)
}

struct Wizard<'a> {
    model: Model,
    original: Vec<String>,
    guide: Guide,
    practice: Option<Box<Practice>>,
    automatic: bool,
    path: &'a Path,
    shown_path: String,
    fresh: bool,
    error: Option<String>,
    finish: Finish,
}

const fn fields(page: Page) -> &'static [Field] {
    match page {
        Page::Shell => &[Field::Shell],
        Page::Appearance => &[Field::Theme, Field::Icons],
        Page::Status => &[Field::BarLayout, Field::BarPosition],
        Page::Editing => &[Field::InfoPanel, Field::UpKey],
        Page::History => &[Field::LocalHistory],
        Page::Review => &[],
    }
}

impl Wizard<'_> {
    fn focused(&self) -> Option<Field> {
        fields(self.guide.page())
            .get(usize::from(self.guide.second()))
            .copied()
    }

    fn save(&self) -> Result<(), String> {
        let mut patch = self.model.patch();
        if self.fresh {
            if !absent(self.path) || !absent(&self.path.with_extension("mr")) {
                return Err("Config appeared during setup. Reopen zdeck setup.".into());
            }
            // Even accepting every default creates a usable first config.
            patch.shell = Some(self.model.values().shell.clone());
        }
        save_config_updates(self.path, &patch)
            .map(drop)
            .map_err(|error| error.to_string())
    }
}

impl Screen for Wizard<'_> {
    fn model(&self) -> &Model {
        &self.model
    }
    fn draw(&mut self, frame: &mut Frame<'_>, theme: &Theme) {
        let area = frame.area();
        if let Some(practice) = &mut self.practice
            && fits(Size::new(area.width, area.height))
        {
            view::practice(frame, practice, theme);
        } else {
            view::render(frame, self, theme);
        }
    }
    fn event(&mut self, event: InputEvent, size: Size, theme: &Theme) -> bool {
        let InputEvent::Key(key) = event else {
            return false;
        };
        if !fits(size)
            && key != zdeck_core::Key::ctrl('c')
            && key.code != zdeck_core::KeyCode::Escape
            && !(self.practice.is_some() && key.code == zdeck_core::KeyCode::F(5))
        {
            return false;
        }
        if let Some(practice) = &mut self.practice {
            if practice.key(key) || !fits(size) {
                self.practice = None;
            }
            return false;
        }
        self.error = None;
        match self.guide.key(key) {
            Action::Stay => return false,
            Action::Practice => {
                let values = self.model.values();
                let editor = crate::editor::resolve_editor();
                self.practice = Some(Box::new(
                    Practice::new(
                        size,
                        super::view::sample_bar(values, theme),
                        values.up_key.to_mode(),
                        values.show_info_panel,
                    )
                    .with_editor(editor.command_name().unwrap_or_default()),
                ));
                return false;
            }
            Action::Change(forward) => {
                if let Some(field) = self.focused() {
                    self.model.step_field(field, forward);
                }
                return false;
            }
            Action::Save => match self.save() {
                Ok(()) => self.finish = Finish::Saved,
                Err(error) => {
                    self.error = Some(error);
                    return false;
                }
            },
            Action::Skip => self.finish = Finish::Skipped,
            Action::Cancel => self.finish = Finish::Cancelled,
        }
        true
    }
}
