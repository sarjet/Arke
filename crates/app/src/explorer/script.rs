//! Collection scripts run when their tab is clicked: a place whose `scriptrun` is true keeps
//! its `script` here, and clicking the tab (the strip, the sidebar's list, the rail, the All
//! tabs menu, a split half) runs it, showing the command in the status row for a few seconds
//! (`status_chip.rs`). Opening the collection runs scripts only when its
//! `scriptrun_onclick_openfolders` is true (`workspace/collections.rs`).

use gpui::{Context, Window};
use rust_i18n::t;

use super::Explorer;

impl Explorer {
    /// The script this pane's tab click runs (`scriptrun: true`), or `None`.
    pub(crate) fn set_tab_script(&mut self, script: Option<Vec<String>>) {
        self.tab_script = script;
    }

    /// A tab click: run the place's `script` when it marked `scriptrun: true`, and show the
    /// command in the status row (a click there copies it). Nothing happens for other tabs.
    pub(crate) fn run_tab_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(script) = self.tab_script.clone() else {
            return;
        };
        match crate::collections::run_script(script.clone()) {
            Ok(command) => self.show_script_notice(command, window, cx),
            Err(err) => {
                log::warn!("collections: script {script:?}: {err}");
                self.notice.text =
                    Some(t!("sidebar.collections_script_failed", error = err).into_owned());
                cx.notify();
            }
        }
    }
}
