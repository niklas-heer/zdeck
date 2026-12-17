//! A single background reader for the active selection. When the user types
//! faster than a read, skip intermediate selections and fetch the newest one.
use super::ReactorMsg;
use std::io;
use std::sync::mpsc::{self, SyncSender};
use zdeck_core::deck::{InspectData, InspectKind, InspectRequest, SavedOutput};
use zdeck_core::{Deck, Generation, WorkspacePage as Page};
use zdeck_providers::knowledge::shared_path::SharedPath;

enum Job {
    CheckJobs(String),
    Inspect(InspectRequest),
    Save(Generation, SavedOutput),
}

#[derive(Debug)]
pub(super) enum Reply {
    JobNotice(String),
    Inspection(InspectRequest, InspectData),
    Saved(Generation, bool),
}

pub(super) struct Inspector {
    tx: SyncSender<Job>,
    sent: Option<InspectRequest>,
}

impl Inspector {
    pub fn spawn(
        out: SyncSender<ReactorMsg>,
        parsers: Option<std::path::PathBuf>,
        plugins: zdeck_providers::plugin::PluginConfig,
        shared_path: SharedPath,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(2);
        std::thread::Builder::new()
            .name("zdeck-inspect".into())
            .spawn(move || {
                for work in rx {
                    let result = match work {
                        Job::CheckJobs(cwd) => {
                            let Some(notice) = crate::jobs::notice(&cwd) else {
                                continue;
                            };
                            Reply::JobNotice(notice)
                        }
                        Job::Inspect(request) => {
                            let data =
                                inspect(&request, parsers.as_deref(), &plugins, &shared_path);
                            Reply::Inspection(request, data)
                        }
                        Job::Save(generation, snapshot) => {
                            Reply::Saved(generation, crate::snapshots::save(snapshot).is_ok())
                        }
                    };
                    if out.send(ReactorMsg::Inspection(Box::new(result))).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { tx, sent: None })
    }

    pub fn poll_jobs(&self, deck: &Deck) {
        if deck.job_notices_enabled() {
            let _ = self
                .tx
                .try_send(Job::CheckJobs(deck.last_meta().cwd.clone()));
        }
    }

    pub fn sync(&mut self, deck: &mut Deck, effects: &mut Vec<zdeck_core::Effect>) {
        if let Some(snapshot) = deck.take_output_save()
            && self
                .tx
                .try_send(Job::Save(deck.generation(), snapshot))
                .is_err()
        {
            deck.output_saved(deck.generation(), false, effects);
        }
        let Some(request) = deck.inspection() else {
            self.sent = None;
            return;
        };
        if self.sent.as_ref() != Some(&request)
            && self.tx.try_send(Job::Inspect(request.clone())).is_ok()
        {
            self.sent = Some(request);
        }
    }
}

fn inspect(
    request: &InspectRequest,
    parsers: Option<&std::path::Path>,
    plugins: &zdeck_providers::plugin::PluginConfig,
    shared_path: &SharedPath,
) -> InspectData {
    let cwd = &request.cwd;
    let rows = match &request.kind {
        InspectKind::HistoryRoot => {
            let path = std::path::Path::new(cwd);
            let root = path.ancestors().take(64).find(|dir| {
                path.is_absolute()
                    && dir
                        .join(".git")
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_dir() || m.is_file())
            });
            return InspectData::HistoryRoot(
                root.and_then(std::path::Path::to_str)
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
        InspectKind::File { root, relative } => {
            return InspectData::File(crate::inspect::walk_file(cwd, root, relative));
        }
        InspectKind::Problems { output, editor } => crate::problems::rows(output, editor, parsers),
        InspectKind::Page(Page::Project) => crate::project::overview(cwd),
        InspectKind::Page(Page::Workflows) => return crate::workflows::saved_actions(cwd),
        InspectKind::Page(Page::Saved) => crate::snapshots::list(cwd),
        InspectKind::Page(Page::Extensions) => extensions(plugins),
        InspectKind::Page(Page::Jobs) => crate::jobs::actions(cwd),
        InspectKind::Page(Page::Git) => crate::inspect::git(cwd, shared_path),
        InspectKind::Page(_) => Vec::new(),
        InspectKind::Ask { query, context } => {
            if query.trim().is_empty() {
                zdeck_core::assistant::explain(context)
            } else {
                zdeck_core::assistant::suggest(query)
            }
        }
    };
    InspectData::Rows(rows)
}

/// Show the files and capabilities before preparing the interactive installer.
/// The install command does its own audit and still asks for confirmation.
fn extensions(config: &zdeck_providers::plugin::PluginConfig) -> Vec<zdeck_core::ProjectTask> {
    use zdeck_providers::registry::{REGISTRY, preview};
    REGISTRY
        .iter()
        .filter_map(|entry| {
            let components = preview(entry, &config.policy, &config.limits).ok()?;
            let mut lines = vec![entry.summary.to_owned()];
            for item in components {
                lines.push(format!("{} · {}", item.file, item.kind.label()));
                if !item.may_call.is_empty() {
                    lines.push(format!("Calls {}", item.may_call.join(", ")));
                }
                if !item.reads.is_empty() {
                    lines.push(format!("Reads {}", item.reads.join(", ")));
                }
                for cap in item.needs_opt_in {
                    lines.push(format!("Needs permission · {}", cap.name()));
                }
            }
            Some(zdeck_core::ProjectTask {
                command: format!("zdeck plugins install {}", entry.name),
                description: Some(entry.summary.to_owned()),
                workspace: None,
                preview: Some(zdeck_core::TaskPreview {
                    source: format!("{} {}", entry.name, entry.version),
                    script: lines.join("\n"),
                    hidden_risk: None,
                }),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn registry_actions_are_reviewable_and_require_confirmation() {
        let rows = super::extensions(&crate::config::FileConfig::default().plugin_config());
        assert_eq!(rows.len(), zdeck_providers::registry::REGISTRY.len());
        assert!(
            rows.iter()
                .all(|row| row.command.starts_with("zdeck plugins install ")
                    && !row.command.contains("--yes"))
        );
        assert!(rows.iter().any(|r| r.preview.as_ref().is_some_and(
            |p| p.script.contains("compose") && p.script.contains("Needs permission")
        )));
    }
}
