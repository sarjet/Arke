//! The sidebar's folder collections (`📁目录集合`): one click closes the other tabs and opens
//! every place a collection lists, each in a tab named by the file's `text`; a file is shown in
//! its folder with itself selected and opened with its program. The data and the file format are
//! `crate::collections`'s.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Context, Window};

use super::Workspace;

/// The folders a collection replaced, for the "pop" button that brings them back (the folders
/// only, as clicked before the collection; nothing about their tabs).
#[derive(Clone)]
pub(super) struct CollectionUndo {
    pub(super) paths: Vec<PathBuf>,
    pub(super) active: usize,
}

impl Workspace {
    /// One of the sidebar's collection buttons: closes the tabs open now (pinned tabs stay, as
    /// "Close other tabs" leaves them) and opens `collection`'s places, then brings the entry
    /// `default` picked to the front.
    pub(super) fn open_collection(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(collection) = crate::collections::all().get(ix).cloned() else {
            return;
        };
        // The folders open before this click, for "pop" (it restores just these folders).
        let mut previous: Vec<PathBuf> = Vec::new();
        let mut previous_active = 0;
        for (i, tab) in self.tabs.iter().enumerate() {
            let Some(path) = tab.panes[tab.active_pane]
                .view
                .read(cx)
                .display_path()
                .map(std::path::Path::to_path_buf)
            else {
                continue;
            };
            if i == self.active {
                previous_active = previous.len();
            }
            previous.push(path);
        }
        let old: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        let mut front: Option<u64> = None;
        let mut first: Option<u64> = None;
        let mut opened = 0usize;
        for (i, entry) in collection.entries.iter().enumerate() {
            // A missing place is opened too (Arke shows its error page): the click always changes
            // the tabs, and the button's ✖ says the place is gone.
            let dir = if entry.is_dir {
                entry.path.clone()
            } else {
                match entry.path.parent() {
                    Some(parent) => parent.to_path_buf(),
                    None => continue,
                }
            };
            let at = self.insert_tab(dir.clone(), self.tabs.len(), false, window, cx);
            opened += 1;
            let id = self.tabs[at].id;
            first.get_or_insert(id);
            if i == collection.default {
                front = Some(id);
            }
            // The tab says what the file's entry says ("📂[t51] dir1"), not just the folder's
            // name, with ☑️ or ✖ in front of it for whether the place is there.
            let mark = if entry.exists { "☑️" } else { "✖" };
            self.tabs[at].title = Some(format!("{mark} {}", entry.text).into());
            let view = self.tabs[at].panes[self.tabs[at].active_pane].view.clone();
            // Its `filter` and `pretime` go into the search box, which shows them and clears them
            // with its ×.
            if let Some(query) = &entry.query {
                let query = query.clone();
                view.update(cx, |explorer, cx| {
                    explorer.apply_collection_filter(entry.path.clone(), query, window, cx);
                });
            }
            // A `scriptrun: true` place runs its script when its tab is clicked (`scriptrun.rs`).
            let tab_script = entry.script.clone().filter(|_| entry.script_run_on_tab);
            view.update(cx, |explorer, _| explorer.set_tab_script(tab_script));
            // A `script` on the place runs as the collection opens it, unless the collection says
            // `scriptrun_onclick_openfolders: false` (then only its tab click runs it). If nothing
            // could be started, the tab says so; its exit is only logged.
            if collection.script_on_open
                && let Some(script) = &entry.script
            {
                match crate::collections::run_script(script.clone()) {
                    Ok(command) => {
                        // The status row says what ran for a few seconds; a click copies it.
                        view.update(cx, |explorer, cx| {
                            explorer.show_script_notice(command, window, cx);
                        });
                    }
                    Err(err) => {
                        log::warn!("collections: script {script:?}: {err}");
                        let message =
                            rust_i18n::t!("sidebar.collections_script_failed", error = err)
                                .into_owned();
                        view.update(cx, |explorer, cx| {
                            explorer.notice.text = Some(message);
                            cx.notify();
                        });
                    }
                }
            }
            if entry.is_dir {
                continue;
            }
            // A file: its folder comes forward with it selected ("定位"), and the file opens —
            // only if it is there, so Windows never pops up "can't find the file" (the tab's ✖
            // already says so).
            if let Some(name) = entry.path.file_name() {
                let name: Arc<str> = Arc::from(name.to_string_lossy().as_ref());
                view.update(cx, |explorer, cx| {
                    explorer.select_in_folder(&dir, vec![name], cx);
                });
            }
            if entry.exists {
                let file = entry.path.clone();
                view.update(cx, |explorer, cx| explorer.open_file(file, cx));
            }
        }
        if opened == 0 {
            return;
        }
        if !previous.is_empty() {
            self.collection_undo = Some(CollectionUndo {
                paths: previous,
                active: previous_active,
            });
        }
        // The tabs that were open before the collection's go away; the collection's stay.
        self.close_tabs_by_id(&old, first, window, cx);
        if let Some(id) = front.or(first)
            && let Some(at) = self.tabs.iter().position(|t| t.id == id)
        {
            self.activate(at, window, cx);
        }
    }

    /// The "pop" button: closes the collection's tabs and brings back the tabs the last
    /// collection replaced (their folders, titles and which one was in front).
    pub(super) fn pop_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(undo) = self.collection_undo.take() else {
            return;
        };
        let old: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        let mut front: Option<u64> = None;
        let mut first: Option<u64> = None;
        let mut opened = 0usize;
        for (i, path) in undo.paths.iter().enumerate() {
            let at = self.insert_tab(path.clone(), self.tabs.len(), false, window, cx);
            opened += 1;
            let id = self.tabs[at].id;
            first.get_or_insert(id);
            if i == undo.active {
                front = Some(id);
            }
        }
        if opened == 0 {
            return;
        }
        self.close_tabs_by_id(&old, first, window, cx);
        if let Some(id) = front.or(first)
            && let Some(at) = self.tabs.iter().position(|t| t.id == id)
        {
            self.activate(at, window, cx);
        }
    }
}
