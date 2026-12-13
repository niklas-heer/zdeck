//! A single background reader for the active selection. When the user types
//! faster than a read, skip intermediate selections and fetch the newest one.
use super::ReactorMsg;
use std::io;
use std::sync::mpsc::{self, SyncSender};
use zdeck_core::deck::{InspectData, InspectKind, InspectRequest, SavedOutput};
use zdeck_core::{Deck, Generation, WorkspacePage as Page};

enum Job {
    Inspect(InspectRequest),
    Save(Generation, SavedOutput),
}

#[derive(Debug)]
pub(super) enum Reply {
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
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(2);
        std::thread::Builder::new()
            .name("zdeck-inspect".into())
            .spawn(move || {
                for work in rx {
                    let result = match work {
                        Job::Inspect(request) => {
                            let data = inspect(&request, parsers.as_deref());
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

fn inspect(request: &InspectRequest, parsers: Option<&std::path::Path>) -> InspectData {
    let cwd = &request.cwd;
    let rows = match &request.kind {
        InspectKind::File { root, relative } => {
            return InspectData::File(crate::inspect::walk_file(cwd, root, relative));
        }
        InspectKind::Problems { output, editor } => crate::problems::rows(output, editor, parsers),
        InspectKind::Page(Page::Project) => crate::project::overview(cwd),
        InspectKind::Page(Page::Workflows) => crate::workflows::saved_actions(cwd),
        InspectKind::Page(Page::Saved) => crate::snapshots::list(cwd),
        InspectKind::Page(Page::Git) => crate::inspect::git(cwd),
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
