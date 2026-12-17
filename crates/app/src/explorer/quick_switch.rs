//! Quick Switch: clicking the current path bar arms the folder shown for the next Windows Open,
//! Save or Select Folder dialog (the Listary "quick switch"), which the platform layer
//! (`arke_platform::windows::quick_switch`) then switches to, whether or not Arke still has the
//! focus.
//!
//! One arm is one switch: the first file dialog that comes to the front gets the folder, then the
//! arm is spent until the path bar or the file list is clicked again (`local.quickswitch.altTabAvalidTime`
//! seconds, 120 by default, only bounds the wait when no dialog appears). There is no toast: the
//! small 🔃 beside "Edit layout" says an arm happened, for [`SHOWN`] seconds.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{Context, Window};

use super::Explorer;

/// How long the 🔃 beside "Edit layout" stays after the path bar armed a folder.
pub(crate) const SHOWN: Duration = Duration::from_secs(3);

impl Explorer {
    /// Arms the folder this pane shows for the next file dialog, and shows the 🔃 for a moment.
    pub(crate) fn arm_quick_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .display_path()
            .filter(|_| !self.path_bar.on_home())
            .map(Path::to_path_buf)
        else {
            return;
        };
        self.arm_quick_switch_path(path, window, cx);
    }

    /// Arms `path` (a place clicked in the sidebar, say) for the next file dialog, even before the
    /// pane has finished going there, and shows the 🔃 for a moment.
    pub(crate) fn arm_quick_switch_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::platform::sys::quick_switch_arm(&path) {
            return;
        }
        log::info!("quick switch: armed {}", path.display());
        self.quick_switch_arm = self.quick_switch_arm.wrapping_add(1);
        let arm = self.quick_switch_arm;
        self.quick_switch_at = Some(Instant::now());
        cx.notify();
        // The sidebar draws the 🔃 (it observes this pane); the arm is one-shot, so the icon only
        // needs to say it happened, then disappear.
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SHOWN).await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if this.quick_switch_arm == arm {
                    this.quick_switch_at = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The pane went to `path`: an armed quick switch follows it, so the dialog goes to the
    /// folder the user is looking at now, not the one they were at when they clicked. Nothing
    /// happens when no folder is armed.
    pub(crate) fn quick_switch_follow(&self, path: &Path) {
        crate::platform::sys::quick_switch_retarget(path);
    }

    /// Whether the path bar armed a folder in the last [`SHOWN`] seconds.
    pub(crate) fn quick_switch_shown(&self) -> bool {
        self.quick_switch_at.is_some_and(|at| at.elapsed() < SHOWN)
    }
}
