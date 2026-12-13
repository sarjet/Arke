//! The sidebar's "📁目录集合" row, under the Shelf: the collections from `arke-setting.yaml`
//! (`crate::collections`) as a row of small buttons. One click on a button closes the other tabs
//! and opens the places the collection lists (`Workspace::open_collection`).

use gpui::{AnyElement, ClickEvent, Context, div, prelude::*, svg};

use super::Sidebar;
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::theme;
use rust_i18n::t;

impl Sidebar {
    /// The collections row and, while it is open, its buttons. Nothing when the file has no
    /// collections (or isn't there).
    pub(super) fn render_collections(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let collections = crate::collections::all();
        if collections.is_empty() {
            return Vec::new();
        }
        let open = self.collections_open;
        let turn = |t: f32| {
            gpui::Transformation::rotate(gpui::percentage(if open {
                0.25 * t
            } else {
                0.25 * (1. - t)
            }))
        };
        let glyph = svg()
            .path(Icon::ChevronRight.path())
            .size(theme::icon_sm())
            .text_color(theme::text_subtle())
            .with_transformation(turn(1.));
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            div()
                .id("collections-row")
                .debug_selector(|| "collections-row".to_owned())
                .a11y(gpui::Role::Button, t!("sidebar.collections"))
                .relative()
                .h(theme::h_row_side())
                .flex()
                .flex_none()
                .items_center()
                .gap(theme::s_4())
                .pl(theme::s_4())
                .pr(theme::s_8())
                .rounded(theme::r_8())
                .cursor_pointer()
                .hover(|s| s.bg(theme::wash()))
                .child(
                    div()
                        .size(theme::s_20())
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .child(glyph),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .pl(theme::s_4())
                        .text_size(theme::fs_14())
                        .child(format!("📁{}", t!("sidebar.collections"))),
                )
                .tooltip(crate::workspace::tooltip(
                    crate::collections::file_path().map_or_else(
                        || "arke-setting.yaml".to_owned(),
                        |p| p.display().to_string(),
                    ),
                ))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.collections_open = !this.collections_open;
                    cx.notify();
                }))
                .into_any_element(),
        );
        if !open {
            return rows;
        }
        let mut buttons: Vec<AnyElement> = Vec::new();
        // "pop", first and always there: back to the folders that were open before the last
        // collection click (C:\ and D:\, say). Dimmed until there is something to go back to.
        let can_pop = self
            .workspace
            .upgrade()
            .is_some_and(|ws| ws.read(cx).collection_undo.is_some());
        buttons.push(
            div()
                .id("collection-pop")
                .debug_selector(|| "collection-pop".to_owned())
                .px(theme::s_6())
                .py(theme::s_2())
                .rounded(theme::r_4())
                .text_size(theme::fs_12())
                .text_color(theme::text_muted())
                .whitespace_nowrap()
                .cursor_pointer()
                .when(!can_pop, |d| d.opacity(0.45))
                .hover(|s| s.bg(theme::wash_strong()).text_color(theme::text()))
                .child("pop")
                .tooltip(crate::workspace::tooltip(
                    t!("sidebar.collections_pop").into_owned(),
                ))
                .on_click(self.on_window(|ws, _: &ClickEvent, window, cx| {
                    ws.pop_collection(window, cx);
                }))
                .into_any_element(),
        );
        for (ix, collection) in collections.iter().enumerate() {
            buttons.push(
                div()
                    .id(("collection", ix))
                    .debug_selector(move || format!("collection-{ix}"))
                    .a11y(gpui::Role::Button, collection.text.clone())
                    .px(theme::s_6())
                    .py(theme::s_2())
                    .rounded(theme::r_4())
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::wash_strong()).text_color(theme::text()))
                    .child(collection.text.clone())
                    .tooltip(crate::workspace::tooltip(
                        t!(
                            "sidebar.collections_places",
                            count = collection.entries.len()
                        )
                        .into_owned(),
                    ))
                    .on_click(self.on_window(move |ws, _: &ClickEvent, window, cx| {
                        ws.open_collection(ix, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .id("collections")
                .debug_selector(|| "collections".to_owned())
                .flex()
                .flex_wrap()
                .gap(theme::s_4())
                .px(theme::s_8())
                .pb(theme::s_6())
                .children(buttons)
                .into_any_element(),
        );
        rows
    }
}
