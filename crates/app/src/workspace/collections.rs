//! The sidebar's folder collections (`📁目录集合`): one click closes the other tabs and opens
//! every place a collection lists, each in a tab named by the file's `text`; a file is shown in
//! its folder with itself selected and opened with its program. The data and the file format are
//! `crate::collections`'s.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Context, SharedString, Window};

use super::Workspace;

/// One tab as it was before a collection replaced the tabs: its folder and the title it had.
#[derive(Clone)]
pub(super) struct UndoableTab {
    pub(super) path: PathBuf,
    pub(super) title: Option<SharedString>,
}

/// The tabs a collection replaced, for the "pop" button that brings them back.
#[derive(Clone)]
pub(super) struct CollectionUndo {
    pub(super) tabs: Vec<UndoableTab>,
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
        // What the tabs were, for "pop": the button restores this set.
        let mut previous: Vec<UndoableTab> = Vec::new();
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
            previous.push(UndoableTab {
                path,
                title: tab.title.clone(),
            });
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
            if entry.is_dir {
                continue;
            }
            // A file: its folder comes forward with it selected ("定位"), and the file opens.
            if let Some(name) = entry.path.file_name() {
                let name: Arc<str> = Arc::from(name.to_string_lossy().as_ref());
                view.update(cx, |explorer, cx| {
                    explorer.select_in_folder(&dir, vec![name], cx);
                });
            }
            let file = entry.path.clone();
            view.update(cx, |explorer, cx| explorer.open_file(file, cx));
        }
        if opened == 0 {
            return;
        }
        if !previous.is_empty() {
            self.collection_undo = Some(CollectionUndo {
                tabs: previous,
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
        for (i, saved) in undo.tabs.iter().enumerate() {
            let at = self.insert_tab(saved.path.clone(), self.tabs.len(), false, window, cx);
            opened += 1;
            let id = self.tabs[at].id;
            first.get_or_insert(id);
            if let Some(title) = &saved.title {
                self.tabs[at].title = Some(title.clone());
            }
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
