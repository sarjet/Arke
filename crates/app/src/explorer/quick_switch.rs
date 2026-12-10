//! Quick Switch: clicking the current path bar arms the folder shown for the next Windows Open,
//! Save or Select Folder dialog (the Listary "quick switch"), which the platform layer
//! (`arke_platform::windows::quick_switch`) then switches to.
//!
//! Arming is one-shot: the next file dialog goes to the folder, or the arm expires (two minutes).
//! The notice says what is armed, so the click's effect isn't a mystery.

use std::path::Path;

use gpui::Context;
use rust_i18n::t;

use super::Explorer;

impl Explorer {
    /// Arms the folder this pane shows for the next file dialog, with a notice saying so.
    pub(crate) fn arm_quick_switch(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self
            .display_path()
            .filter(|_| !self.path_bar.on_home())
            .map(Path::to_path_buf)
        else {
            return;
        };
        if !arke_platform::windows::quick_switch::arm(&path) {
            return;
        }
        self.notice.text =
            Some(t!("path.quick_switch_armed", path = path.display().to_string()).into_owned());
        cx.notify();
    }
}
