use std::sync::Arc;

use bridge::{
    handle::BackendHandle, message::MessageToBackend, server::{ServerContentFolder, ServerContentSummary, ServerType}
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, button::{Button, ButtonVariants}, h_flex, input::{Input, InputEvent, InputState}, scroll::ScrollableElement, skeleton::Skeleton, switch::Switch, v_flex
};

use crate::{
    entity::{metadata::AsMetadataResult, DataEntities, server::ServerInstanceEntry}, icon::PandoraIcon,
};

pub struct ServerContentSubpage {
    server: Entity<ServerInstanceEntry>,
    data: DataEntities,
    backend_handle: BackendHandle,
    content_folder: ServerContentFolder,
    search_state: Entity<InputState>,
    _search_subscription: Subscription,
    _server_observer: Subscription,
    hits: Vec<schema::modrinth::ModrinthHit>,
    loading: bool,
    total_hits: usize,
    _poll_task: Task<()>,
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

        let search_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(match content_folder {
                    ServerContentFolder::Mods => t::instance::content::search::mod_(),
                    ServerContentFolder::Plugins => t::instance::content::search::plugins(),
                })
                .clean_on_escape()
        });

        let _search_subscription = cx.subscribe_in(&search_state, window, Self::on_search_input_event);
        let _server_observer = cx.observe(server, |_, _, cx| {
            cx.notify();
        });

        let _poll_task = cx.spawn(async move |page, cx| {
            loop {
                let _ = page.update(cx, |page, cx| {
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
            search_state,
            _search_subscription,
            _server_observer,
            hits: Vec::new(),
            loading: false,
            total_hits: 0,
            _poll_task,
        };
        page.reload(cx);
        page.search(cx);
        page
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.backend_handle.send(MessageToBackend::RequestServerContent {
            id: self.server.read(cx).id,
            content_folder: self.content_folder,
        });
    }

    fn on_search_input_event(&mut self, state: &Entity<InputState>, event: &InputEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let InputEvent::Change = event else {
            return;
        };
        let _ = state;
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_state.read(cx).value().trim().to_string();
        let server = self.server.read(cx);
        let minecraft_version = server.minecraft_version.clone();
        let server_type = server.server_type;

        let (project_type, category) = match self.content_folder {
            ServerContentFolder::Mods => {
                let category = match server_type {
                    ServerType::Fabric => "fabric",
                    ServerType::NeoForge => "neoforge",
                    _ => "fabric",
                };
                ("mod", category)
            },
            ServerContentFolder::Plugins => ("plugin", "paper"),
        };

        let facets = format!("[[\"project_type:{project_type}\"],[\"categories:{category}\"],[\"versions:{}\"]]", minecraft_version);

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
                self.loading = true;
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
}


impl Render for ServerContentSubpage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.read(cx);
        let theme = cx.theme();
        let content: Vec<ServerContentSummary> = server.content[self.content_folder].read(cx).clone();

        let content_title = match self.content_folder {
            ServerContentFolder::Mods => t::instance::content::mods().to_string(),
            ServerContentFolder::Plugins => t::instance::content::plugins().to_string(),
        };

        // Installed content list
        let mut installed = v_flex().w_full().gap_2().min_w(px(280.0)).max_w(px(400.0));
        installed = installed.child(div().text_sm().text_color(theme.muted_foreground).child(format!("{} ({})", content_title, content.len())));

        if content.is_empty() {
            installed = installed.child(div().text_sm().text_color(theme.muted_foreground).child(t::server::content::empty()));
        } else {
            for (index, item) in content.iter().enumerate() {
                let filename = item.filename.clone();
                let size = item.size_bytes;
                let enabled = item.enabled;

                let size_text = if size >= 1024*1024 {
                    format!("{:.1} MB", size as f64 / 1024.0 / 1024.0)
                } else {
                    format!("{} KB", size / 1024)
                };

                let toggle = Switch::new(("toggle", index)).checked(enabled).on_click({
                    let backend_handle = self.backend_handle.clone();
                    let filenames: Arc<[Arc<str>]> = [filename.clone()].into();
                    let server_id = self.server.read(cx).id;
                    let content_folder = self.content_folder;
                    move |value, _, _| {
                        backend_handle.send(MessageToBackend::SetServerContentEnabled {
                            id: server_id,
                            content_folder,
                            filenames: filenames.clone(),
                            enabled: *value,
                        });
                    }
                });

                let delete = Button::new(("delete", index))
                    .ghost()
                    .icon(PandoraIcon::Trash2)
                    .on_click({
                        let backend_handle = self.backend_handle.clone();
                        let filenames: Arc<[Arc<str>]> = [filename.clone()].into();
                        let server_id = self.server.read(cx).id;
                        let content_folder = self.content_folder;
                        move |_, _, _| {
                            backend_handle.send(MessageToBackend::DeleteServerContent {
                                id: server_id,
                                content_folder,
                                filenames: filenames.clone(),
                            });
                        }
                    });

                installed = installed.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .w_full()
                        .min_w_0()
                        .p_2()
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius)
                        .child(toggle)
                        .child(v_flex().truncate().w_full().child(filename.to_string()).child(div().text_xs().text_color(theme.muted_foreground).child(size_text)))
                        .child(delete),
                );
            }
        }

        // Modrinth search results
        let mut results = v_flex().w_full().gap_2();
        results = results.child(div().text_sm().text_color(theme.muted_foreground).child(t::server::content::browse()));
        if self.loading {
            results = results.child(h_flex().gap_3().items_center().child(t::settings::loading()).child(Skeleton::new().w_full().h_16().rounded_lg()));
        } else if self.hits.is_empty() && !self.search_state.read(cx).value().is_empty() {
            results = results.child(div().text_sm().text_color(theme.muted_foreground).child(t::common::no_results()));
        } else {
            for (hit_index, hit) in self.hits.iter().enumerate() {
                let name = hit.title.clone().unwrap_or(t::common::unknown().into());
                let description = hit.description.clone().unwrap_or_default();
                let project_id = hit.project_id.clone();

                let install_button = Button::new(("install", hit_index))
                    .success()
                    .icon(PandoraIcon::Download)
                    .label(t::instance::content::install::label())
                    .on_click({
                        let data = self.data.clone();
                        let server_id = self.server.read(cx).id;
                        let content_folder = self.content_folder;
                        move |_, window, cx| {
                            let modal_action = bridge::modal_action::ModalAction::default();
                            data.backend_handle.send(MessageToBackend::InstallServerContent {
                                id: server_id,
                                content_folder,
                                project_id: project_id.clone(),
                                version_id: None,
                                modal_action: modal_action.clone(),
                            });
                            crate::modals::generic::show_notification(window, cx, t::instance::content::install::error().into(), modal_action);
                        }
                    });

                results = results.child(
                    h_flex()
                        .gap_3()
                        .w_full()
                        .min_w_0()
                        .p_2()
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius)
                        .child(v_flex().truncate().w_full()
                            .child(name.to_string())
                            .child(div().text_xs().line_clamp(2).text_color(theme.muted_foreground).child(description.to_string())))
                        .child(install_button),
                );
            }
        }

        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .child(Input::new(&self.search_state).w_full())
            .child(div().flex_1().min_h_0().overflow_y_scrollbar().child(
                h_flex()
                    .w_full()
                    .gap_4()
                    .items_start()
                    .child(installed.flex_shrink_0())
                    .child(results.w_full().min_w_0())
                    .into_any_element(),
            ))
    }
}
