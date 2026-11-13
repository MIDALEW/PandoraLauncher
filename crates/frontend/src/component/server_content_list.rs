use std::sync::Arc;

use bridge::server::{ServerContentSummary, ServerInstanceID};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, IndexPath, Sizable, button::{Button, ButtonVariants}, h_flex, list::{ListDelegate, ListItem, ListState}, spinner::Spinner, switch::Switch, v_flex
};

use crate::{interface_config::ServerContentSortKey, icon::PandoraIcon};

pub struct ServerContentListDelegate {
    id: ServerInstanceID,
    content_folder: bridge::server::ServerContentFolder,
    backend_handle: bridge::handle::BackendHandle,
    sort_key: ServerContentSortKey,
    enabled_first: bool,
    content: Vec<ServerContentSummary>,
    searched: Option<Vec<usize>>,
}

impl ServerContentListDelegate {
    pub fn new(id: ServerInstanceID, content_folder: bridge::server::ServerContentFolder, backend_handle: bridge::handle::BackendHandle) -> Self {
        Self {
            id,
            content_folder,
            backend_handle,
            sort_key: ServerContentSortKey::Filename,
            enabled_first: true,
            content: Vec::new(),
            searched: None,
        }
    }

    pub fn content(&self) -> &[ServerContentSummary] {
        &self.content
    }

    pub fn set_content(&mut self, content: Vec<ServerContentSummary>) {
        self.content = content;
        self.sort_content();
    }

    pub fn set_sort_options(&mut self, sort_key: ServerContentSortKey, enabled_first: bool) {
        if self.sort_key != sort_key || self.enabled_first != enabled_first {
            self.sort_key = sort_key;
            self.enabled_first = enabled_first;
            self.sort_content();
        }
    }

    fn sort_content(&mut self) {
        self.content.sort_by(|a, b| {
            if self.enabled_first {
                b.enabled.cmp(&a.enabled)
            } else {
                std::cmp::Ordering::Equal
            }
            .then_with(|| self.sort_key.compare(a, b))
        });
    }

    fn item_indices(&self) -> Vec<usize> {
        if let Some(searched) = &self.searched {
            return searched.clone();
        }
        (0..self.content.len()).collect()
    }

}

impl ListDelegate for ServerContentListDelegate {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.searched.as_ref().map(|s| s.len()).unwrap_or(self.content.len())
    }

    fn loading(&self, _cx: &App) -> bool {
        false
    }

    fn render_loading(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        v_flex()
            .w_full()
            .h_1_2()
            .items_center()
            .justify_center()
            .child(Spinner::new().color(cx.theme().muted_foreground).with_size(px(36.0)))
    }

    fn render_item(&mut self, ix: IndexPath, _window: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<Self::Item> {
        let indices = self.item_indices();
        let source_index = indices.get(ix.row)?;
        let summary = self.content.get(*source_index)?.clone();

        let id = self.id;
        let backend_handle = self.backend_handle.clone();
        let backend_handle_delete = self.backend_handle.clone();
        let content_folder = self.content_folder;

        let size = if summary.size_bytes >= 1024 * 1024 {
            format!("{:.1} MB", summary.size_bytes as f64 / 1024.0 / 1024.0)
        } else {
            format!("{} KB", summary.size_bytes / 1024)
        };

        let toggle = Switch::new(("toggle", ix.row)).checked(summary.enabled).on_click({
            let filenames: Arc<[Arc<str>]> = [summary.filename.clone()].into();
            move |value, _, _| {
                backend_handle.send(bridge::message::MessageToBackend::SetServerContentEnabled {
                    id,
                    content_folder,
                    filenames: filenames.clone(),
                    enabled: *value,
                });
            }
        });

        let delete = Button::new(("delete", ix.row))
            .ghost()
            .icon(PandoraIcon::Trash2)
            .on_click({
                let filenames: Arc<[Arc<str>]> = [summary.filename.clone()].into();
                move |_, _, _| {
                    backend_handle_delete.send(bridge::message::MessageToBackend::DeleteServerContent {
                        id,
                        content_folder,
                        filenames: filenames.clone(),
                    });
                }
            });

        Some(ListItem::new(summary.filename.to_string()).on_click(|_, _, _| {})
            .child(h_flex()
                .w_full()
                .gap_3()
                .items_center()
                .p_2()
                .child(toggle)
                .child(v_flex().truncate().w_full()
                    .child(summary.filename.to_string())
                    .child(div().text_color(cx.theme().muted_foreground).child(size)))
                .child(delete)))
    }

    fn set_selected_index(&mut self, _ix: Option<IndexPath>, _window: &mut Window, _cx: &mut Context<ListState<Self>>) {
    }

    fn perform_search(&mut self, query: &str, _window: &mut Window, _cx: &mut Context<ListState<Self>>) -> Task<()> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            self.searched = None;
        } else {
            self.searched = Some(self.content.iter().enumerate()
                .filter_map(|(index, item)| {
                    item.filename.to_lowercase().contains(&query).then_some(index)
                })
                .collect());
        }
        Task::ready(())
    }
}
