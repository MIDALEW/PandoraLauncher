use std::{path::PathBuf, sync::Arc};

use bridge::{
    handle::BackendHandle, message::MessageToBackend, server::{ServerContentFolder, ServerInstanceID, ServerType}
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, IndexPath, Sizable, WindowExt, button::{Button, ButtonVariants, DropdownButton}, h_flex, input::{Input, InputEvent, InputState}, list::{List, ListState}, menu::PopupMenuItem, notification::{Notification, NotificationType}, scroll::ScrollableElement, select::{Select, SelectEvent, SelectState}, switch::Switch, v_flex
};

use crate::{
    component::{
        named_dropdown::NamedDropdown,
        server_content_list::ServerContentListDelegate,
    },
    entity::{metadata::AsMetadataResult, DataEntities, server::ServerInstanceEntry},
    interface_config::{InterfaceConfig, ServerContentSortKey},
    icon::PandoraIcon,
};

pub struct ServerContentSubpage {
    server: Entity<ServerInstanceEntry>,
    data: DataEntities,
    backend_handle: BackendHandle,
    content_folder: ServerContentFolder,
    content_list: Entity<ListState<ServerContentListDelegate>>,
    sort_dropdown: Entity<SelectState<NamedDropdown<ServerContentSortKey>>>,
    _content_observer: Subscription,
    _sort_subscription: Subscription,
    _server_observer: Subscription,
    _poll_task: Task<()>,
    _add_from_file_task: Option<Task<()>>,
}

impl ServerContentSubpage {
    pub fn new(
        server: &Entity<ServerInstanceEntry>,
        data: &DataEntities,
        backend_handle: BackendHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server_type = server.read(cx).server_type;
        let content_folder = ServerContentFolder::for_type(server_type).expect("unsupported server type");
        let content = server.read(cx).content[content_folder].clone();

        let config = InterfaceConfig::get(cx);
        let sort_key = config.server_content_sort_key;
        let enabled_first = config.server_content_enabled_first;

        let mut delegate = ServerContentListDelegate::new(server.read(cx).id, content_folder, backend_handle.clone());
        delegate.set_sort_options(sort_key, enabled_first);
        delegate.set_content(content.read(cx).clone());

        let sort_dropdown = cx.new(|cx| {
            let items = ServerContentSortKey::items();
            let row = items.iter().position(|v| v.item == sort_key).unwrap_or(0);
            SelectState::new(NamedDropdown::new(items), Some(IndexPath::new(row)), window, cx)
        });

        let content_list = cx.new(|cx| {
            ListState::new(delegate, window, cx).selectable(false).searchable(true)
        });

        let _content_observer = cx.observe(&content, |page, content, cx| {
            page.content_list.update(cx, |list, cx| {
                list.delegate_mut().set_content(content.read(cx).clone());
                cx.notify();
            });
            cx.notify();
        });

        let _sort_subscription = cx.subscribe(&sort_dropdown, |this, _, event: &SelectEvent<NamedDropdown<ServerContentSortKey>>, cx| {
            let SelectEvent::Confirm(Some(sort_key)) = event else {
                return;
            };

            let sort_key = *sort_key;
            let enabled_first = InterfaceConfig::get(cx).server_content_enabled_first;
            InterfaceConfig::get_mut(cx).server_content_sort_key = sort_key;

            let content_list = this.content_list.clone();
            cx.update_entity(&content_list, |list, cx| {
                list.delegate_mut().set_sort_options(sort_key, enabled_first);
                let content = list.delegate().content().to_vec();
                list.delegate_mut().set_content(content);
                cx.notify();
            });
            cx.notify();
        });

        let _server_observer = cx.observe(server, |_, _, cx| {
            cx.notify();
        });

        let _poll_task = cx.spawn(async move |this, cx| {
            loop {
                let _ = this.update(cx, |page, cx| {
                    page.reload(cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(2000)).await;
            }
        });

        let mut page = Self {
            server: server.clone(),
            data: data.clone(),
            backend_handle,
            content_folder,
            content_list,
            sort_dropdown,
            _content_observer,
            _sort_subscription,
            _server_observer,
            _poll_task,
            _add_from_file_task: None,
        };
        page.reload(cx);
        page
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.backend_handle.send(MessageToBackend::RequestServerContent {
            id: self.server.read(cx).id,
            content_folder: self.content_folder,
        });
    }

    fn install_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut App) {
        let server_id = self.server.read(cx).id;
        let content_folder = self.content_folder;
        let modal_action = bridge::modal_action::ModalAction::default();

        self.backend_handle.send(MessageToBackend::InstallServerContentFromFile {
            id: server_id,
            content_folder,
            paths: Arc::from(paths.iter().map(|path| Arc::new(path.clone())).collect::<Vec<_>>()),
            modal_action: modal_action.clone(),
        });
        crate::modals::generic::show_notification(window, cx, t::instance::content::install::error().into(), modal_action);
    }

    fn add_from_modrinth(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<'_, ServerContentSubpage>) {
        let server = self.server.read(cx);
        let server_id = server.id;
        let server_type = server.server_type;
        let minecraft_version = ustr::Ustr::from(server.minecraft_version.as_str());
        let content_folder = self.content_folder;
        let data = self.data.clone();
        let backend_handle = self.backend_handle.clone();

        let state = cx.new(|cx| {
            ServerModrinthBrowse::new(data, backend_handle, server_id, content_folder, server_type, minecraft_version, window, cx)
        });

        window.open_dialog(cx, move |dialog, _window, cx| {
            cx.update_entity(&state, |state, cx| state.render_dialog(dialog, cx))
        });
    }

    fn add_from_file(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<'_, ServerContentSubpage>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.content_type_prompt().into()),
        });

        let entity = cx.entity();
        let add_from_file_task = window.spawn(cx, async move |cx| {
            let Ok(result) = receiver.await else {
                return;
            };
            _ = cx.update_window_entity(&entity, move |this, window, cx| {
                match result {
                    Ok(Some(paths)) => {
                        this.install_paths(&paths, window, cx);
                    },
                    Ok(None) => {},
                    Err(error) => {
                        let error = format!("{}", error);
                        let notification = Notification::new()
                            .autohide(false)
                            .with_type(NotificationType::Error)
                            .title(error);
                        window.push_notification(notification, cx);
                    },
                }
            });
        });
        self._add_from_file_task = Some(add_from_file_task);
    }

    fn content_type_prompt(&self) -> &'static str {
        match self.content_folder {
            ServerContentFolder::Mods => t::instance::content::install::select_mods(),
            ServerContentFolder::Plugins => t::instance::content::install::select_plugins(),
        }
    }
}

impl Render for ServerContentSubpage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content_title = match self.content_folder {
            ServerContentFolder::Mods => t::instance::content::mods().to_string(),
            ServerContentFolder::Plugins => t::instance::content::plugins().to_string(),
        };

        let enabled_first = InterfaceConfig::get(cx).server_content_enabled_first;

        let self_entity = cx.entity();
        let header = h_flex()
            .gap_3()
            .mb_1()
            .ml_1()
            .child(div().text_lg().child(content_title))
            .child(DropdownButton::new("addcontent")
                .success()
                .small()
                .button(Button::new("addmr")
                    .compact()
                    .label(t::instance::content::install::from_modrinth())
                    .on_click(cx.listener(ServerContentSubpage::add_from_modrinth)))
                .dropdown_menu(move |this, window, _| {
                    let mr = PopupMenuItem::new(t::instance::content::install::from_modrinth())
                        .on_click(window.listener_for(&self_entity, ServerContentSubpage::add_from_modrinth));
                    let file = PopupMenuItem::new(t::instance::content::install::from_file())
                        .on_click(window.listener_for(&self_entity, ServerContentSubpage::add_from_file));

                    this.item(mr).item(file)
                }));

        let filter_bar_controls = h_flex()
            .cursor_default()
            .block_mouse_except_scroll()
            .gap_3()
            .items_center()
            .child(div().child(Select::new(&self.sort_dropdown).small().title_prefix(t::instance::content::sort_prefix())))
            .child(h_flex().gap_1()
                .child(div().text_sm().child(t::instance::content::enabled_first()))
                .child(Switch::new("enabled_first")
                    .checked(enabled_first)
                    .on_click(cx.listener(|this, checked, _, cx| {
                        let enabled_first = *checked;
                        InterfaceConfig::get_mut(cx).server_content_enabled_first = enabled_first;

                        let sort_key = InterfaceConfig::get(cx).server_content_sort_key;
                        let content_list = this.content_list.clone();
                        cx.update_entity(&content_list, |list, cx| {
                            list.delegate_mut().set_sort_options(sort_key, enabled_first);
                            cx.notify();
                        });
                        cx.notify();
                    }))
                )
            )
            .absolute()
            .top(px(4.0))
            .right(px(12.0));

        let theme = cx.theme();
        v_flex().p_4().size_full()
            .child(header)
            .child(div()
                .id("server-content-list-area")
                .relative()
                .drag_over(|style, _: &ExternalPaths, _, cx| {
                    style.bg(cx.theme().accent)
                })
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.install_paths(paths.paths(), window, cx);
                }))
                .size_full()
                .border_1()
                .rounded(theme.radius)
                .border_color(theme.border)
                .child(List::new(&self.content_list).search_placeholder(t::common::search()))
                .child(filter_bar_controls),
        )
    }
}

/// Standalone "Add from Modrinth" browser shown in a dialog.
struct ServerModrinthBrowse {
    data: DataEntities,
    backend_handle: BackendHandle,
    server_id: ServerInstanceID,
    content_folder: ServerContentFolder,
    minecraft_version: ustr::Ustr,
    server_type: ServerType,
    search_state: Entity<InputState>,
    _search_subscription: Subscription,
    hits: Vec<schema::modrinth::ModrinthHit>,
    loading: bool,
    total_hits: usize,
}

impl ServerModrinthBrowse {
    fn new(
        data: DataEntities,
        backend_handle: BackendHandle,
        server_id: ServerInstanceID,
        content_folder: ServerContentFolder,
        server_type: ServerType,
        minecraft_version: ustr::Ustr,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(match content_folder {
                    ServerContentFolder::Mods => t::instance::content::search::mod_(),
                    ServerContentFolder::Plugins => t::instance::content::search::plugins(),
                })
                .clean_on_escape()
        });

        let subscription_state = search_state.clone();
        let subscription = cx.subscribe_in(&subscription_state, window, |this: &mut Self, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search(cx);
            }
        });

        let mut state = Self {
            data,
            backend_handle,
            server_id,
            content_folder,
            minecraft_version,
            server_type,
            search_state,
            _search_subscription: subscription,
            hits: Vec::new(),
            loading: false,
            total_hits: 0,
        };

        state.search(cx);
        state
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_state.read(cx).value().trim().to_string();

        let (project_type, category) = match self.content_folder {
            ServerContentFolder::Mods => {
                let category = match self.server_type {
                    ServerType::NeoForge => "neoforge",
                    _ => "fabric",
                };
                ("mod", category)
            },
            ServerContentFolder::Plugins => ("plugin", "paper"),
        };

        let facets = format!("[[\"project_type:{project_type}\"],[\"categories:{category}\"],[\"versions:{}\"]]", self.minecraft_version);

        let request = schema::modrinth::ModrinthSearchRequest {
            query: if query.is_empty() { None } else { Some(query.into()) },
            facets: Some(facets.into()),
            index: schema::modrinth::ModrinthSearchIndex::Relevance,
            offset: 0,
            limit: 20,
        };

        self.loading = true;
        let data = crate::entity::metadata::FrontendMetadata::request(
            &self.data.metadata,
            bridge::meta::MetadataRequest::ModrinthSearch(request),
            cx,
        );
        let result: crate::entity::metadata::FrontendMetadataResult<schema::modrinth::ModrinthSearchResult> = data.read(cx).result();
        match result {
            crate::entity::metadata::FrontendMetadataResult::Loading => {
                self.hits = Vec::new();
                self.total_hits = 0;
                cx.observe(&data, |page, data, cx| {
                    let result: crate::entity::metadata::FrontendMetadataResult<schema::modrinth::ModrinthSearchResult> = data.read(cx).result();
                    match result {
                        crate::entity::metadata::FrontendMetadataResult::Loading => {},
                        crate::entity::metadata::FrontendMetadataResult::Loaded(result) => {
                            page.hits = result.hits.to_vec();
                            page.total_hits = result.total_hits;
                            page.loading = false;
                            cx.notify();
                        },
                        crate::entity::metadata::FrontendMetadataResult::Error(_, _) => {
                            page.loading = false;
                            page.hits = Vec::new();
                            page.total_hits = 0;
                            cx.notify();
                        },
                    }
                }).detach();
            },
            crate::entity::metadata::FrontendMetadataResult::Loaded(result) => {
                self.hits = result.hits.to_vec();
                self.total_hits = result.total_hits;
                self.loading = false;
            },
            crate::entity::metadata::FrontendMetadataResult::Error(_, _) => {
                self.hits = Vec::new();
                self.loading = false;
                self.total_hits = 0;
            },
        }
        cx.notify();
    }

    fn render_dialog(&mut self, dialog: gpui_component::dialog::Dialog, cx: &mut Context<Self>) -> gpui_component::dialog::Dialog {
        let results: Vec<_> = self.hits.iter().enumerate().map(|(index, hit)| {
            let name = hit.title.clone().unwrap_or(t::common::unknown().into());
            let description = hit.description.clone().unwrap_or_default();
            let project_id = hit.project_id.clone();

            h_flex()
                .gap_3()
                .w_full()
                .min_w_0()
                .p_2()
                .border_1()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius)
                .child(v_flex().truncate().w_full()
                    .child(name.to_string())
                    .child(div().text_xs().line_clamp(2).text_color(cx.theme().muted_foreground).child(description.to_string())))
                .child(Button::new(("install", index))
                    .success()
                    .icon(PandoraIcon::Download)
                    .label(t::instance::content::install::label())
                    .on_click({
                        let backend_handle = self.backend_handle.clone();
                        let server_id = self.server_id;
                        let content_folder = self.content_folder;
                        move |_, window, cx| {
                            let modal_action = bridge::modal_action::ModalAction::default();
                            backend_handle.send(MessageToBackend::InstallServerContent {
                                id: server_id,
                                content_folder,
                                project_id: project_id.clone(),
                                version_id: None,
                                modal_action: modal_action.clone(),
                            });
                            crate::modals::generic::show_notification(window, cx, t::instance::content::install::error().into(), modal_action);
                        }
                    }))
        }).collect();

        let body = v_flex()
            .gap_2()
            .w(px(560.0))
            .child(Input::new(&self.search_state).w_full())
            .child(div().max_h(px(420.0)).overflow_y_scrollbar().child(
                v_flex().gap_2().children(results),
            ));

        dialog
            .title(t::instance::content::install::from_modrinth())
            .child(body)
    }
}
