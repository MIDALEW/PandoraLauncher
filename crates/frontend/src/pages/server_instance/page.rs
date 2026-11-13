use bridge::{
    handle::BackendHandle,
    server::{ServerInstanceID, ServerStatus, ServerType},
    message::MessageToBackend,
};
use gpui::{prelude::*, *};
use gpui_component::{
    button::{Button, ButtonVariants}, h_flex, tab::{Tab, TabBar}, v_flex
};
use serde::{Deserialize, Serialize};

use crate::{
    entity::{DataEntities, server::ServerInstanceEntry},
    icon::PandoraIcon,
    interface_config::InterfaceConfig,
    pages::{page::Page, server_instance::{console_subpage::ServerConsoleSubpage, content_subpage::ServerContentSubpage, files_subpage::ServerFilesSubpage, settings_subpage::ServerSettingsSubpage, stats_subpage::ServerStatsSubpage, worlds_subpage::ServerWorldsSubpage}},
};

pub struct ServerInstancePage {
    data: DataEntities,
    pub server: Entity<ServerInstanceEntry>,
    subpage: ServerSubpage,
}

impl ServerInstancePage {
    pub fn new(server_id: ServerInstanceID, data: &DataEntities, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let server = data.servers.read(cx).entries.get(&server_id).unwrap().clone();

        let server_subpage = InterfaceConfig::get(cx).server_subpage;
        let subpage = server_subpage.create(&server, data, data.backend_handle.clone(), window, cx);

        Self {
            data: data.clone(),
            server,
            subpage,
        }
    }
}

impl Page for ServerInstancePage {
    fn controls(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.read(cx);
        let id = server.id;
        let data = self.data.clone();
        let status = server.status;

        let start_stop = match status {
            ServerStatus::NotCreated | ServerStatus::Stopped => {
                Button::new("start_server").success().icon(PandoraIcon::Play).label(t::server::start()).on_click({
                    let data = data.clone();
                    move |_, window, cx| {
                        let modal_action = bridge::modal_action::ModalAction::default();
                        let tracker = modal_action.push_tracker(t::server::working().into());
                        tracker.add_total(1);
                        data.backend_handle.send(MessageToBackend::StartServerInstance { id, modal_action: modal_action.clone() });
                        crate::modals::generic::show_notification(window, cx, t::instance::content::install::error().into(), modal_action);
                    }
                }).into_any_element()
            },
            ServerStatus::Starting | ServerStatus::Running => {
                Button::new("stop_server").danger().icon(PandoraIcon::Close).label(t::server::stop()).on_click({
                    let data = data.clone();
                    move |_, _, _| {
                        data.backend_handle.send(MessageToBackend::StopServerInstance { id });
                    }
                }).into_any_element()
            },
            ServerStatus::Error => {
                Button::new("stop_server").danger().icon(PandoraIcon::Close).label(t::server::stop()).on_click({
                    let data = data.clone();
                    move |_, _, _| {
                        data.backend_handle.send(MessageToBackend::StopServerInstance { id });
                    }
                }).into_any_element()
            },
        };

        let open_folder_button = Button::new("open_folder")
            .info()
            .icon(PandoraIcon::FolderOpen)
            .label(t::server::open_folder())
            .on_click({
                let root_path = server.root_path.clone();
                move |_, window, cx| {
                    crate::open_folder(&root_path, window, cx);
                }
            });

        h_flex().gap_3().child(start_stop).child(open_folder_button)
    }

    fn scrollable(&self, _cx: &App) -> bool {
        false
    }
}

impl Render for ServerInstancePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server_subpage = InterfaceConfig::get(cx).server_subpage;
        if server_subpage != self.subpage.page_type() {
            let subpage = server_subpage.create(&self.server, &self.data, self.data.backend_handle.clone(), window, cx);
            self.subpage = subpage;
        }

        let server_type = self.server.read(cx).server_type;
        let show_mods = server_type == ServerType::Fabric || server_type == ServerType::NeoForge;
        let show_plugins = server_type == ServerType::Paper;

        let show_content = show_mods || show_plugins;
        let selected_index = match &self.subpage {
            ServerSubpage::Worlds(_) => 0,
            ServerSubpage::Console(_) => 1,
            ServerSubpage::Stats(_) => 2,
            ServerSubpage::Mods(_) => 3,
            ServerSubpage::Plugins(_) => 3,
            ServerSubpage::Files(_) => if show_content { 4 } else { 3 },
            ServerSubpage::Settings(_) => if show_content { 5 } else { 4 },
        };

        v_flex()
            .size_full()
            .child(
                TabBar::new("bar")
                    .prefix(div().w_4())
                    .selected_index(selected_index)
                    .underline()
                    .child(Tab::new().label(t::server::worlds()))
                    .child(Tab::new().label(t::server::console()))
                    .child(Tab::new().label(t::server::stats()))
                    .when(show_mods, |this| {
                        this.child(Tab::new().label(t::instance::content::mods()))
                    })
                    .when(show_plugins, |this| {
                        this.child(Tab::new().label(t::instance::content::plugins()))
                    })
                    .child(Tab::new().label(t::server::files()))
                    .child(Tab::new().label(t::settings::title()))
                    .on_click(cx.listener(move |_, index, _, cx| {
                        let page_type = match *index {
                            0 => ServerSubpageType::Worlds,
                            1 => ServerSubpageType::Console,
                            2 => ServerSubpageType::Stats,
                            3 => {
                                if show_mods {
                                    ServerSubpageType::Mods
                                } else if show_plugins {
                                    ServerSubpageType::Plugins
                                } else {
                                    ServerSubpageType::Files
                                }
                            },
                            4 => {
                                if show_mods || show_plugins {
                                    ServerSubpageType::Files
                                } else {
                                    ServerSubpageType::Settings
                                }
                            },
                            5 => ServerSubpageType::Settings,
                            _ => {
                                return;
                            },
                        };
                        InterfaceConfig::get_mut(cx).server_subpage = page_type;
                    })),
            )
            .child(self.subpage.clone().into_any_element())
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerSubpageType {
    #[default]
    Worlds,
    Console,
    Stats,
    Mods,
    Plugins,
    Files,
    Settings,
}

#[derive(Clone)]
pub enum ServerSubpage {
    Worlds(Entity<ServerWorldsSubpage>),
    Console(Entity<ServerConsoleSubpage>),
    Stats(Entity<ServerStatsSubpage>),
    Mods(Entity<ServerContentSubpage>),
    Plugins(Entity<ServerContentSubpage>),
    Files(Entity<ServerFilesSubpage>),
    Settings(Entity<ServerSettingsSubpage>),
}

impl ServerSubpage {
    pub fn page_type(&self) -> ServerSubpageType {
        match self {
            ServerSubpage::Worlds(_) => ServerSubpageType::Worlds,
            ServerSubpage::Console(_) => ServerSubpageType::Console,
            ServerSubpage::Stats(_) => ServerSubpageType::Stats,
            ServerSubpage::Mods(_) => ServerSubpageType::Mods,
            ServerSubpage::Plugins(_) => ServerSubpageType::Plugins,
            ServerSubpage::Files(_) => ServerSubpageType::Files,
            ServerSubpage::Settings(_) => ServerSubpageType::Settings,
        }
    }

    pub fn into_any_element(self) -> AnyElement {
        match self {
            Self::Worlds(entity) => entity.into_any_element(),
            Self::Console(entity) => entity.into_any_element(),
            Self::Stats(entity) => entity.into_any_element(),
            Self::Mods(entity) => entity.into_any_element(),
            Self::Plugins(entity) => entity.into_any_element(),
            Self::Files(entity) => entity.into_any_element(),
            Self::Settings(entity) => entity.into_any_element(),
        }
    }
}

impl ServerSubpageType {
    pub fn create(
        self,
        server: &Entity<ServerInstanceEntry>,
        data: &DataEntities,
        backend_handle: BackendHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> ServerSubpage {
        match self {
            ServerSubpageType::Worlds => ServerSubpage::Worlds(cx.new(|cx| {
                ServerWorldsSubpage::new(server, data, backend_handle.clone(), window, cx)
            })),
            ServerSubpageType::Console => ServerSubpage::Console(cx.new(|cx| {
                ServerConsoleSubpage::new(server, data, backend_handle.clone(), window, cx)
            })),
            ServerSubpageType::Stats => ServerSubpage::Stats(cx.new(|cx| {
                ServerStatsSubpage::new(server, data, backend_handle.clone(), window, cx)
            })),
            ServerSubpageType::Mods => ServerSubpage::Mods(cx.new(|cx| {
                ServerContentSubpage::new(server, data, backend_handle.clone(), window, cx)
            })),
            ServerSubpageType::Plugins => ServerSubpage::Plugins(cx.new(|cx| {
                ServerContentSubpage::new(server, data, backend_handle.clone(), window, cx)
            })),
            ServerSubpageType::Files => ServerSubpage::Files(cx.new(|cx| {
                ServerFilesSubpage::new(server, data, backend_handle.clone(), window, cx)
            })),
            ServerSubpageType::Settings => ServerSubpage::Settings(cx.new(|cx| {
                ServerSettingsSubpage::new(server, data, backend_handle.clone(), window, cx)
            })),
        }
    }
}
