//! The sidebar's folder collections (`📁目录集合`): one click closes the other tabs and opens
//! every place a collection lists, each in a tab named by the file's `text`; a file is shown in
//! its folder with itself selected and opened with its program. The data and the file format are
//! `crate::collections`'s.

use std::sync::Arc;

use gpui::{Context, Window};

use super::Workspace;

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
        let old: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        let mut front: Option<u64> = None;
        let mut first: Option<u64> = None;
        let mut opened = 0usize;
        for (i, entry) in collection.entries.iter().enumerate() {
            // A missing place is skipped (a drive not plugged in, a folder renamed).
            if entry.is_dir {
                if !entry.path.is_dir() {
                    log::debug!("collections: {} is gone", entry.path.display());
                    continue;
                }
            } else if entry.path.parent().is_none_or(|p| !p.is_dir()) {
                log::debug!("collections: {} is gone", entry.path.display());
                continue;
            }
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
            // The tab says what the file's entry says ("📂[t51] dir1"), not just the folder's name.
            if !entry.text.trim().is_empty() {
                self.tabs[at].title = Some(entry.text.clone().into());
            }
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
        // The tabs that were open before the collection's go away; the collection's stay.
        self.close_tabs_by_id(&old, first, window, cx);
        if let Some(id) = front.or(first)
            && let Some(at) = self.tabs.iter().position(|t| t.id == id)
        {
            self.activate(at, window, cx);
        }
    }
}
