use std::collections::BTreeSet;
use std::sync::Arc;

use bridge::{
    handle::BackendHandle,
    message::MessageToBackend,
    server::ServerFileInfo,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Disableable, Sizable, button::{Button, ButtonVariants}, h_flex, input::{InputEvent, TextareaState, Textarea}, scroll::ScrollableElement, v_flex
};

use crate::{
    entity::{DataEntities, server::ServerInstanceEntry},
    icon::PandoraIcon,
};

pub struct ServerFilesSubpage {
    server: Entity<ServerInstanceEntry>,
    data: DataEntities,
    backend_handle: BackendHandle,
    editor: Entity<TextareaState>,
    expanded_dirs: BTreeSet<Arc<str>>,
    selected: Option<Arc<str>>,
    dirty: bool,
    confirmed_path: Option<Arc<str>>,
    pending_editor_content: Option<Result<Arc<str>, Arc<str>>>,
    _editor_subscription: Subscription,
    _files_observer: Subscription,
    _server_observer: Subscription,
    _poll_task: Task<()>,
}

impl ServerFilesSubpage {
    pub fn new(
        server: &Entity<ServerInstanceEntry>,
        data: &DataEntities,
        backend_handle: BackendHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| TextareaState::new(window, cx).auto_grow(12, 30));

        let _editor_subscription = cx.subscribe_in(&editor, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.dirty = true;
                cx.notify();
            }
        });

        let _files_observer = cx.observe(&data.server_files, |this, files, cx| {
            // If the selected file's content arrived, stash it for render to apply (needs Window)
            if let Some(read) = &files.read(cx).content {
                let selected = this.selected.clone();
                if selected.as_deref() == Some(&*read.path) {
                    let path = read.path.clone();
                    if this.confirmed_path.as_deref() != Some(&*path) {
                        this.confirmed_path = Some(path.clone());
                        match &read.content {
                            Some(content) => {
                                this.pending_editor_content = Some(Ok(content.clone()));
                                this.dirty = false;
                            },
                            None => {
                                let error = read.error.clone().unwrap_or_else(|| "Unable to read file".into());
                                this.pending_editor_content = Some(Err(error));
                                this.dirty = false;
                            },
                        }
                        cx.notify();
                    }
                }
            }
        });

        let _server_observer = cx.observe(server, |_, _, cx| {
            cx.notify();
        });

        let _poll_task = cx.spawn(async move |this, cx| {
            loop {
                let _ = this.update(cx, |page, cx| {
                    page.reload(cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(3000)).await;
            }
        });

        let mut page = Self {
            server: server.clone(),
            data: data.clone(),
            backend_handle,
            editor,
            expanded_dirs: BTreeSet::new(),
            selected: None,
            dirty: false,
            confirmed_path: None,
            pending_editor_content: None,
            _editor_subscription,
            _files_observer,
            _server_observer,
            _poll_task,
        };
        page.reload(cx);
        page
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let server_id = self.server.read(cx).id;
        self.backend_handle.send(MessageToBackend::RequestServerFiles { id: server_id });
    }

    fn select_file(&mut self, path: Arc<str>, cx: &mut Context<Self>) {
        self.selected = Some(path.clone());
        self.confirmed_path = None;
        self.dirty = false;
        let server_id = self.server.read(cx).id;
        self.backend_handle.send(MessageToBackend::ReadServerFile { id: server_id, path });
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let content = self.editor.read(cx).value().to_string();
        self.dirty = false;
        let server_id = self.server.read(cx).id;
        self.backend_handle.send(MessageToBackend::WriteServerFile {
            id: server_id,
            path,
            content: content.into(),
        });
        cx.notify();
    }
}

impl Render for ServerFilesSubpage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(pending) = self.pending_editor_content.take() {
            let text = match &pending {
                Ok(content) => content.to_string(),
                Err(error) => format!("Unable to open file:\n{error}"),
            };
            self.editor.update(cx, |state, cx| state.set_value(text, window, cx));
        }

        let server = self.server.read(cx);
        let theme = cx.theme().clone();
        let server_id = server.id;

        let files: Vec<ServerFileInfo> = self.data.server_files.read(cx).files.get(&server_id).cloned().unwrap_or_default().to_vec();

        // Build tree rows from the flat list
        let mut rows: Vec<AnyElement> = Vec::new();
        render_dir(&files, "", 0, &self.expanded_dirs, &self.selected, cx, &mut rows);

        let tree = if rows.is_empty() {
            v_flex().size_full().items_center().justify_center().child(div().text_sm().text_color(theme.muted_foreground).child(t::server::files::empty())).into_any_element()
        } else {
            v_flex().gap_1().children(rows).into_any_element()
        };

        let selected = self.selected.clone();
        let dirty = self.dirty;
        let save_button = Button::new("save")
            .success()
            .small()
            .icon(PandoraIcon::Check)
            .label(t::server::files::save())
            .disabled(!dirty)
            .on_click(cx.listener(|this, _, _, cx| {
                this.save(cx);
            }));
        let refresh_button = Button::new("refresh")
            .outline()
            .small()
            .icon(PandoraIcon::RefreshCcw)
            .label(t::server::files::refresh())
            .on_click(cx.listener(|this, _, _, cx| {
                this.reload(cx);
            }));

        let editor_area = v_flex()
            .gap_2()
            .size_full()
            .min_w_0()
            .child(h_flex().gap_2().items_center()
                .child(div().text_sm().truncate().child(SharedString::from(selected.clone().unwrap_or_else(|| "".into()))))
                .when(dirty, |this| this.child(div().text_xs().text_color(theme.warning).child(t::server::files::unsaved()))))
            .child(div()
                .flex_1()
                .min_h_0()
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .child(Textarea::new(&self.editor).size_full()))
            .child(h_flex().gap_2().justify_end().child(save_button).child(refresh_button));

        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .child(div().text_lg().child(t::server::files()))
            .child(h_flex()
                .gap_3()
                .flex_1()
                .min_h_0()
                .child(v_flex()
                    .w_64()
                    .min_w_48()
                    .h_full()
                    .overflow_y_scrollbar()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .p_1()
                    .child(tree))
                .child(editor_area))
    }
}

fn render_dir(
    files: &[ServerFileInfo],
    prefix: &str,
    depth: usize,
    expanded: &BTreeSet<Arc<str>>,
    selected: &Option<Arc<str>>,
    cx: &mut Context<ServerFilesSubpage>,
    rows: &mut Vec<AnyElement>,
) {
    let child_dirs: Vec<&ServerFileInfo> = files
        .iter()
        .filter(|f| f.is_dir && parent_of(&f.path) == prefix)
        .collect();

    let child_files: Vec<&ServerFileInfo> = files
        .iter()
        .filter(|f| !f.is_dir && parent_of(&f.path) == prefix)
        .collect();

    for dir in child_dirs {
        let path = dir.path.clone();
        let name = file_name(&path).to_string();
        let is_expanded = expanded.contains(path.as_ref());
        let theme = cx.theme();

        rows.push(
            h_flex()
                .id(path.clone())
                .gap_1()
                .items_center()
                .px_2()
                .py_1()
                .cursor_pointer()
                .rounded(theme.radius)
                .hover(|style| style.bg(theme.accent))
                .pl(px(8.0 + depth as f32 * 16.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded_dirs.insert(path.clone()) {
                        this.expanded_dirs.remove(path.as_ref());
                    }
                    cx.notify();
                }))
                .child(if is_expanded { PandoraIcon::ChevronDown } else { PandoraIcon::ChevronRight })
                .child(PandoraIcon::Folder)
                .child(div().text_sm().truncate().child(name))
                .into_any_element(),
        );

        if is_expanded {
            render_dir(files, &dir.path, depth + 1, expanded, selected, cx, rows);
        }
    }

    for file in child_files {
        let path = file.path.clone();
        let name = file_name(&path).to_string();
        let theme = cx.theme();
        let is_selected = selected.as_deref() == Some(path.as_ref());

        rows.push(
            h_flex()
                .id(path.clone())
                .gap_1()
                .items_center()
                .px_2()
                .py_1()
                .cursor_pointer()
                .rounded(theme.radius)
                .when(is_selected, |this| this.bg(theme.accent))
                .hover(|style| style.bg(theme.accent))
                .pl(px(8.0 + depth as f32 * 16.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_file(path.clone(), cx);
                }))
                .child(PandoraIcon::File)
                .child(div().text_sm().truncate().child(name))
                .into_any_element(),
        );
    }
}

fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(index) => &path[..index],
        None => "",
    }
}

fn file_name(path: &str) -> &str {
    match path.rfind('/') {
        Some(index) => &path[index + 1..],
        None => path,
    }
}
