use std::sync::Arc;

use bridge::{
    handle::BackendHandle,
    message::{AutomodpackProbeResult, EmbeddedOrRaw, MessageToBackend},
    modal_action::ModalAction,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Selectable, Sizable, WindowExt,
    alert::Alert,
    button::{Button, ButtonGroup, ButtonVariants},
    checkbox::Checkbox,
    dialog::Dialog,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    select::{Select, SelectState},
    skeleton::Skeleton,
    tab::{Tab, TabBar},
    v_flex,
};
use schema::{
    loader::Loader,
    version_manifest::{MinecraftVersionManifest, MinecraftVersionType},
};

use crate::{
    entity::{
        instance::InstanceEntries,
        metadata::{AsMetadataResult, FrontendMetadata, FrontendMetadataResult, FrontendMetadataState},
    },
    icon::PandoraIcon,
    interface_config::InterfaceConfig,
    pages::instances_page::VersionList,
    png_render_cache,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum CreateInstanceMode {
    #[default]
    New,
    Import,
    Automodpack,
}

impl CreateInstanceMode {
    fn index(self) -> usize {
        match self {
            Self::New => 0,
            Self::Import => 1,
            Self::Automodpack => 2,
        }
    }
}

#[derive(Clone, Default)]
enum AutomodpackProbeState {
    #[default]
    Idle,
    Loading,
    NeedsTrust {
        fingerprint: Arc<str>,
    },
    Ready {
        modpack_name: Option<Arc<str>>,
        minecraft_version: Arc<str>,
        loader: Loader,
        loader_version: Option<Arc<str>>,
    },
    Error(SharedString),
}

struct CreateInstanceModalState {
    metadata: Entity<FrontendMetadata>,
    versions: Entity<FrontendMetadataState>,
    backend_handle: BackendHandle,
    minecraft_version_dropdown: Entity<SelectState<VersionList>>,
    name_input_state: Entity<InputState>,
    selected_loader: Loader,
    loaded_versions: bool,
    error_loading_versions: Option<SharedString>,
    name_invalid: bool,
    instance_names: Arc<[SharedString]>,
    instances: Entity<InstanceEntries>,
    original_fallback_name: SharedString,
    unique_fallback_name: SharedString,
    icon: Option<EmbeddedOrRaw>,
    group_input_state: Entity<InputState>,
    existing_groups: Vec<SharedString>,
    mode: CreateInstanceMode,
    import: Option<Entity<crate::pages::import::ImportPage>>,
    automodpack_address_input: Entity<InputState>,
    automodpack_probe: AutomodpackProbeState,
    automodpack_pin: Option<Arc<str>>,
    _automodpack_probe_task: Task<()>,
    _automodpack_address_subscription: Subscription,
    _versions_updated_subscription: Subscription,
    _name_input_subscription: Subscription,
    _version_selected_subscription: Subscription,
}

impl CreateInstanceModalState {
    pub fn new(
        metadata: Entity<FrontendMetadata>,
        instances: Entity<InstanceEntries>,
        backend_handle: BackendHandle,
        preselected_group: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let instance_names: Arc<[SharedString]> = instances
            .read(cx)
            .entries
            .values()
            .filter_map(|entry| {
                let entry = entry.read(cx);
                entry.configuration.server.is_none().then(|| entry.name.clone())
            })
            .collect();

        let existing_groups = {
            let mut seen = rustc_hash::FxHashSet::default();
            let mut groups = Vec::new();
            for (_, entry) in instances.read(cx).entries.iter() {
                if let Some(group) = entry.read(cx).configuration.group.clone()
                    && seen.insert(group.clone())
                {
                    groups.push(SharedString::from(group));
                }
            }
            let ordering = &InterfaceConfig::get(cx).instance_group_order;
            groups.sort_by_cached_key(|group| {
                ordering.iter().position(|name| &**name == group.as_str()).map(|v| v + 1).unwrap_or(0)
            });
            groups
        };

        let group_input_state = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(t::server::create::group_placeholder());
            if let Some(preselected_group) = &preselected_group {
                state.set_value(preselected_group.clone(), window, cx);
            }
            state
        });

        let minecraft_version_dropdown =
            cx.new(|cx| SelectState::new(VersionList::default(), None, window, cx).searchable(true));

        let _version_selected_subscription =
            cx.observe_in(&minecraft_version_dropdown, window, |this, _, window, cx| {
                this.update_fallback_name(window, cx);
            });

        let name_input_state = cx.new(|cx| InputState::new(window, cx).placeholder(t::instance::unnamed()));

        let _name_input_subscription = {
            let instance_names = Arc::clone(&instance_names);
            cx.subscribe_in(&name_input_state, window, move |this, input_state, _: &InputEvent, _, cx| {
                let text = input_state.read(cx).value();

                if !text.as_str().is_empty() && !crate::is_valid_instance_name(text.as_str()) {
                    this.name_invalid = true;
                    cx.notify();
                    return;
                }

                this.name_invalid = instance_names.contains(&text);
                cx.notify();
            })
        };

        let automodpack_address_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t::automodpack::create::address_placeholder()));
        let _automodpack_address_subscription =
            cx.subscribe_in(&automodpack_address_input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => {
                        // A result (and a trusted fingerprint) belongs to the address it was
                        // fetched for, so editing the address starts over.
                        this.automodpack_pin = None;
                        this.automodpack_probe = AutomodpackProbeState::Idle;
                    },
                    InputEvent::PressEnter { .. } => this.probe_automodpack(window, cx),
                    _ => {},
                }
                cx.notify();
            });

        let versions =
            FrontendMetadata::request(&metadata, bridge::meta::MetadataRequest::MinecraftVersionManifest, cx);

        let _versions_updated_subscription = cx.observe_in(&versions, window, move |this, _, window, cx| {
            this.reload_version_dropdown(window, cx);
        });

        let mut this = Self {
            metadata,
            versions,
            backend_handle,
            minecraft_version_dropdown,
            name_input_state,
            selected_loader: Loader::Vanilla,
            loaded_versions: false,
            error_loading_versions: None,
            name_invalid: false,
            instance_names,
            instances: instances.clone(),
            original_fallback_name: Default::default(),
            unique_fallback_name: Default::default(),
            icon: None,
            group_input_state,
            existing_groups,
            mode: CreateInstanceMode::New,
            import: None,
            automodpack_address_input,
            automodpack_probe: AutomodpackProbeState::Idle,
            automodpack_pin: None,
            _automodpack_probe_task: Task::ready(()),
            _automodpack_address_subscription,
            _versions_updated_subscription,
            _name_input_subscription,
            _version_selected_subscription,
        };

        this.reload_version_dropdown(window, cx);

        this
    }

    pub fn update_fallback_name(&mut self, window: &mut Window, cx: &mut App) {
        let selected = self
            .minecraft_version_dropdown
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or(t::instance::unnamed().into());

        if self.original_fallback_name != selected {
            self.original_fallback_name = selected.clone();

            if self.instance_names.contains(&selected) {
                for i in 1..10 {
                    let new_name = SharedString::from(format!("{}-{}", selected, i));
                    if !self.instance_names.contains(&new_name) {
                        self.unique_fallback_name = new_name.clone();
                        cx.update_entity(&self.name_input_state, |input_state, cx| {
                            input_state.set_placeholder(new_name, window, cx);
                        });
                        return;
                    }
                }
            }

            self.unique_fallback_name = selected.clone();
            cx.update_entity(&self.name_input_state, |input_state, cx| {
                input_state.set_placeholder(selected, window, cx);
            });
        }
    }

    pub fn reload_version_dropdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.update_entity(&self.minecraft_version_dropdown, |dropdown, cx| {
            let result: FrontendMetadataResult<MinecraftVersionManifest> = self.versions.read(cx).result();
            let (versions, latest) = match result {
                FrontendMetadataResult::Loading => {
                    self.loaded_versions = false;
                    self.error_loading_versions = None;
                    (Vec::new(), None)
                },
                FrontendMetadataResult::Error(error, _) => {
                    self.loaded_versions = false;
                    self.error_loading_versions = Some(error);
                    (Vec::new(), None)
                },
                FrontendMetadataResult::Loaded(manifest) => {
                    self.loaded_versions = true;
                    self.error_loading_versions = None;

                    let show_snapshots = InterfaceConfig::get(cx).show_snapshots_in_create_instance;
                    let versions: Vec<SharedString> = if show_snapshots {
                        manifest.versions.iter().map(|v| SharedString::from(v.id.as_str())).collect()
                    } else {
                        manifest
                            .versions
                            .iter()
                            .filter(|v| !matches!(v.r#type, MinecraftVersionType::Snapshot))
                            .map(|v| SharedString::from(v.id.as_str()))
                            .collect()
                    };

                    (versions, Some(SharedString::from(manifest.latest.release.as_str())))
                },
            };

            let mut to_select = None;

            if let Some(last_selected) = dropdown.selected_value().cloned()
                && versions.contains(&last_selected)
            {
                to_select = Some(last_selected);
            }

            if to_select.is_none()
                && let Some(latest) = latest
                && versions.contains(&latest)
            {
                to_select = Some(latest);
            }

            if to_select.is_none() {
                to_select = versions.first().cloned();
            }

            dropdown.set_items(
                VersionList {
                    versions: versions.clone(),
                    matched_versions: versions,
                },
                window,
                cx,
            );

            if let Some(to_select) = to_select {
                dropdown.set_selected_value(&to_select, window, cx);
            }

            cx.notify();
        });

        if self.loaded_versions {
            self.update_fallback_name(window, cx);
        }
    }

    fn probe_automodpack(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let mut address = self.automodpack_address_input.read(cx).value().trim().to_owned();
        if address.is_empty() {
            return;
        }
        if let Some(pin) = &self.automodpack_pin {
            address.push_str("#amp1=");
            address.push_str(pin);
        }

        self.automodpack_probe = AutomodpackProbeState::Loading;
        cx.notify();

        let (send, recv) = tokio::sync::oneshot::channel();
        self.backend_handle.send(MessageToBackend::ProbeAutomodpackServer {
            server_address: address.into(),
            result: send,
        });

        self._automodpack_probe_task = cx.spawn(async move |this, cx| {
            let result = recv.await.unwrap_or_else(|_| AutomodpackProbeResult::Error {
                message: "the request was cancelled".into(),
            });
            _ = this.update(cx, |this, cx| {
                this.automodpack_probe = match result {
                    AutomodpackProbeResult::Ready {
                        modpack_name,
                        minecraft_version,
                        loader,
                        loader_version,
                    } => AutomodpackProbeState::Ready {
                        modpack_name,
                        minecraft_version,
                        loader,
                        loader_version,
                    },
                    AutomodpackProbeResult::NeedsTrust { fingerprint } => {
                        AutomodpackProbeState::NeedsTrust { fingerprint }
                    },
                    AutomodpackProbeResult::Error { message } => AutomodpackProbeState::Error(message.into()),
                };
                cx.notify();
            });
        });
    }

    /// New, Import or AutoModpack, at the top of the dialog. Importing used to be a separate page
    /// in the sidebar, which was the last place anyone looked for it.
    fn render_mode_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        TabBar::new("create-instance-mode")
            .underline()
            .selected_index(self.mode.index())
            .on_click(cx.listener(|this, selected: &usize, _, cx| {
                this.mode = match selected {
                    1 => CreateInstanceMode::Import,
                    2 => CreateInstanceMode::Automodpack,
                    _ => CreateInstanceMode::New,
                };
                cx.notify();
            }))
            .child(Tab::new().label(t::instance::create::new()))
            .child(Tab::new().label(t::import::label()))
            .child(Tab::new().label(t::automodpack::create::tab()))
    }

    fn render_import(&mut self, modal: Dialog, cx: &mut Context<Self>) -> Dialog {
        let backend_handle = self.backend_handle.clone();
        let instances = self.instances.clone();
        let import = self
            .import
            .get_or_insert_with(|| cx.new(|_| crate::pages::import::ImportPage::in_dialog(backend_handle, instances)))
            .clone();

        modal
            .overlay_closable(false)
            .title(t::instance::create())
            .width(px(640.0))
            .child(
                v_flex()
                    .gap_2()
                    .child(self.render_mode_tabs(cx))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t::instance::create::import_hint()),
                    )
                    .child(div().max_h(px(460.0)).overflow_y_scrollbar().child(import)),
            )
            .footer(
                h_flex().w_full().child(
                    Button::new("cancel")
                        .flex_1()
                        .label(t::common::cancel())
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    }

    fn render_automodpack(&mut self, modal: Dialog, cx: &mut Context<Self>) -> Dialog {
        let mut content = v_flex()
            .gap_3()
            .child(self.render_mode_tabs(cx))
            .child(crate::labelled(
                t::instance::name(),
                Input::new(&self.name_input_state).when(self.name_invalid, |this| this.border_color(cx.theme().danger)),
            ))
            .child(crate::labelled(
                t::automodpack::server_address(),
                v_flex().gap_1().child(Input::new(&self.automodpack_address_input)).child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t::automodpack::create::address_hint()),
                ),
            ));

        let probe = self.automodpack_probe.clone();
        let mut can_create = false;

        match probe {
            AutomodpackProbeState::Idle => {
                content = content.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t::automodpack::create::check_hint()),
                );
            },
            AutomodpackProbeState::Loading => {
                content = content.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t::automodpack::create::checking()),
                );
            },
            AutomodpackProbeState::NeedsTrust { fingerprint } => {
                content = content.child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child(t::automodpack::fingerprint::first_connect()))
                        .child(
                            div()
                                .p_2()
                                .rounded_md()
                                .bg(cx.theme().muted)
                                .font_family("monospace")
                                .text_sm()
                                .child(fingerprint.to_string()),
                        )
                        .child(
                            Button::new("trust-automodpack")
                                .primary()
                                .label(t::automodpack::fingerprint::trust())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let AutomodpackProbeState::NeedsTrust { fingerprint } =
                                        this.automodpack_probe.clone()
                                    {
                                        this.automodpack_pin = Some(fingerprint);
                                        this.probe_automodpack(window, cx);
                                    }
                                })),
                        ),
                );
            },
            AutomodpackProbeState::Ready {
                modpack_name,
                minecraft_version,
                loader,
                loader_version,
            } => {
                can_create = !self.name_invalid;

                let muted = cx.theme().muted_foreground;
                let mut info = v_flex()
                    .gap_1()
                    .child(info_row(
                        t::automodpack::create::modpack(),
                        modpack_name
                            .as_ref()
                            .map(|name| name.to_string())
                            .unwrap_or_else(|| t::instance::unnamed().to_string()),
                        muted,
                    ))
                    .child(info_row(t::instance::mc_version(), minecraft_version.to_string(), muted))
                    .child(info_row(t::instance::modloader(), loader.pretty_name().to_string(), muted));
                if let Some(loader_version) = loader_version {
                    info = info.child(info_row(
                        t::automodpack::create::loader_version(),
                        loader_version.to_string(),
                        muted,
                    ));
                }
                content = content.child(info);
            },
            AutomodpackProbeState::Error(message) => {
                content = content.child(
                    Alert::new("error", message)
                        .icon(PandoraIcon::CircleX)
                        .title(t::automodpack::create::check_failed()),
                );
            },
        }

        let address_is_empty = self.automodpack_address_input.read(cx).value().trim().is_empty();
        let check_disabled = address_is_empty || matches!(self.automodpack_probe, AutomodpackProbeState::Loading);

        modal.overlay_closable(false).title(t::instance::create()).child(content).footer(
            h_flex()
                .gap_2()
                .w_full()
                .child(
                    Button::new("cancel")
                        .flex_1()
                        .label(t::common::cancel())
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("check-automodpack")
                        .flex_1()
                        .label(t::automodpack::create::check())
                        .when(check_disabled, |button| button.opacity(0.5))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.automodpack_address_input.read(cx).value().trim().is_empty() {
                                return;
                            }
                            this.probe_automodpack(window, cx);
                        })),
                )
                .child(
                    Button::new("ok")
                        .flex_1()
                        .label(t::common::ok())
                        .when(!can_create, |button| button.opacity(0.5))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let AutomodpackProbeState::Ready {
                                modpack_name,
                                minecraft_version,
                                loader,
                                loader_version,
                            } = this.automodpack_probe.clone()
                            else {
                                return;
                            };

                            let mut name = this.name_input_state.read(cx).value().clone();
                            if name.is_empty() {
                                let base = modpack_name
                                    .map(SharedString::from)
                                    .unwrap_or_else(|| SharedString::from(format!("AutoModpack {minecraft_version}")));
                                name = unique_name(&this.instance_names, base);
                            }

                            let mut address = this.automodpack_address_input.read(cx).value().trim().to_owned();
                            if let Some(pin) = &this.automodpack_pin {
                                address.push_str("#amp1=");
                                address.push_str(pin);
                            }

                            let modal_action = ModalAction::default();
                            let message = MessageToBackend::CreateAutomodpackInstance {
                                name: name.as_str().into(),
                                version: minecraft_version.as_ref().into(),
                                loader,
                                loader_version: loader_version.as_deref().map(ustr::Ustr::from),
                                server_address: address.into(),
                                modal_action: modal_action.clone(),
                            };
                            // Close first: the sync that follows can open the certificate
                            // dialog, and closing the top dialog must not close that one.
                            window.close_dialog(cx);
                            crate::modals::generic::show_modal(
                                window,
                                cx,
                                t::automodpack::sync::title().into(),
                                t::automodpack::sync::error().into(),
                                modal_action,
                            );
                            this.backend_handle.send(message);
                        })),
                ),
        )
    }

    pub fn render(&mut self, modal: Dialog, _window: &mut Window, cx: &mut Context<Self>) -> Dialog {
        match self.mode {
            CreateInstanceMode::Import => return self.render_import(modal, cx),
            CreateInstanceMode::Automodpack => return self.render_automodpack(modal, cx),
            CreateInstanceMode::New => {},
        }

        if let Some(error) = self.error_loading_versions.clone() {
            let error_widget = Alert::new("error", format!("{}", error))
                .icon(PandoraIcon::CircleX)
                .title(t::instance::versions_loading::error());

            let metadata = self.metadata.clone();
            let reload_button = Button::new("reload-versions")
                .primary()
                .label(t::instance::versions_loading::reload())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.error_loading_versions = None;
                    FrontendMetadata::force_reload(
                        &metadata,
                        bridge::meta::MetadataRequest::MinecraftVersionManifest,
                        cx,
                    );
                }));

            return modal
                .title(t::instance::create())
                .child(v_flex().gap_3().child(error_widget).child(reload_button))
                .footer(Button::new("ok").label(t::common::ok()).on_click(|_, window, cx| window.close_dialog(cx)));
        }

        let (version_dropdown, show_snapshots_button, loader_button_group) = if !self.loaded_versions {
            (
                Select::new(&self.minecraft_version_dropdown)
                    .w_full()
                    .disabled(true)
                    .placeholder(t::instance::versions_loading::game_versions())
                    .search_placeholder(t::common::search()),
                Skeleton::new().w_full().min_h_4().max_h_4().rounded_md().into_any_element(),
                Skeleton::new().w_full().min_h_8().max_h_8().rounded_md().into_any_element(),
            )
        } else {
            (
                Select::new(&self.minecraft_version_dropdown)
                    .title_prefix(format!("{}: ", t::instance::mc_version()))
                    .search_placeholder(t::common::search()),
                Checkbox::new("show_snapshots")
                    .checked(InterfaceConfig::get(cx).show_snapshots_in_create_instance)
                    .label(t::instance::show_snapshots())
                    .on_click(cx.listener(move |this, show, window, cx| {
                        InterfaceConfig::get_mut(cx).show_snapshots_in_create_instance = *show;
                        this.reload_version_dropdown(window, cx);
                    }))
                    .into_any_element(),
                ButtonGroup::new("loader")
                    .outline()
                    .h_full()
                    .child(
                        Button::new("loader-vanilla")
                            .label(t::instance::vanilla())
                            .selected(self.selected_loader == Loader::Vanilla),
                    )
                    .child(
                        Button::new("loader-fabric")
                            .label(t::modrinth::category::fabric())
                            .selected(self.selected_loader == Loader::Fabric),
                    )
                    .child(
                        Button::new("loader-forge")
                            .label(t::modrinth::category::forge())
                            .selected(self.selected_loader == Loader::Forge),
                    )
                    .child(
                        Button::new("loader-neoforge")
                            .label(t::modrinth::category::neoforge())
                            .selected(self.selected_loader == Loader::NeoForge),
                    )
                    .on_click(cx.listener(move |this, selected: &Vec<usize>, _, _| {
                        match selected.first() {
                            Some(0) => this.selected_loader = Loader::Vanilla,
                            Some(1) => this.selected_loader = Loader::Fabric,
                            Some(2) => this.selected_loader = Loader::Forge,
                            Some(3) => this.selected_loader = Loader::NeoForge,
                            _ => {},
                        };
                    }))
                    .into_any_element(),
            )
        };

        let content = v_flex()
            .gap_3()
            .child(self.render_mode_tabs(cx))
            .child(crate::labelled(
                t::instance::name(),
                Input::new(&self.name_input_state).when(self.name_invalid, |this| this.border_color(cx.theme().danger)),
            ))
            .child(crate::labelled(
                t::instance::version(),
                v_flex().gap_2().child(version_dropdown).child(show_snapshots_button),
            ))
            .child(crate::labelled(t::instance::modloader(), loader_button_group))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("icon").icon(PandoraIcon::Plus).label(t::instance::select_icon()).on_click({
                        let entity = cx.entity();
                        move |_, window, cx| {
                            let entity = entity.clone();
                            crate::modals::select_icon::open_select_icon(
                                Box::new(move |icon, cx| {
                                    cx.update_entity(&entity, |this, _| {
                                        this.icon = Some(icon);
                                    });
                                }),
                                window,
                                cx,
                            );
                        }
                    }))
                    .when_some(self.icon.clone(), |this, icon| {
                        let icon = match icon {
                            EmbeddedOrRaw::Embedded(path) => {
                                Icon::default().path(path).size_8().min_w_8().min_h_8().into_any_element()
                            },
                            EmbeddedOrRaw::Raw(data) => {
                                let transform = png_render_cache::ImageTransformation::Resize { width: 32, height: 32 };
                                png_render_cache::render_with_transform(data, transform, cx)
                                    .rounded(cx.theme().radius)
                                    .size_8()
                                    .min_w_8()
                                    .min_h_8()
                                    .into_any_element()
                            },
                        };

                        this.child(icon)
                    }),
            )
            .child(h_flex().gap_2().child(Input::new(&self.group_input_state).flex_1()).when(
                !self.existing_groups.is_empty(),
                |this| {
                    this.child(Button::new("pick_group").icon(PandoraIcon::ChevronDown).small().dropdown_menu({
                        let groups = self.existing_groups.clone();
                        let group_input_state = self.group_input_state.clone();
                        move |mut menu, _window, _cx| {
                            for group in groups.iter() {
                                menu = menu.item(PopupMenuItem::new(group.clone()).on_click({
                                    let group = group.clone();
                                    let group_input_state = group_input_state.clone();
                                    move |_, window, cx| {
                                        group_input_state.update(cx, |state, cx| {
                                            state.set_value(group.clone(), window, cx);
                                        });
                                    }
                                }));
                            }
                            menu
                        }
                    }))
                },
            ));

        let name_is_invalid = self.name_invalid;
        modal
            .overlay_closable(false)
            .title(t::instance::create())
            .child(content)
            .when(name_is_invalid, |modal| {
                modal.footer(
                    h_flex()
                        .gap_2()
                        .w_full()
                        .child(
                            Button::new("cancel")
                                .flex_1()
                                .label(t::common::cancel())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("ok").flex_1().opacity(0.5).label(t::common::ok())),
                )
            })
            .when(!name_is_invalid, |modal| {
                modal.footer(
                    h_flex()
                        .gap_2()
                        .w_full()
                        .child(
                            Button::new("cancel")
                                .flex_1()
                                .label(t::common::cancel())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("ok").flex_1().label(t::common::ok()).on_click(cx.listener(
                            move |this, _, window, cx| {
                                if name_is_invalid {
                                    return;
                                }
                                let Some(selected_version) =
                                    this.minecraft_version_dropdown.read(cx).selected_value().cloned()
                                else {
                                    return;
                                };

                                let mut name = this.name_input_state.read(cx).value().clone();
                                if name.is_empty() {
                                    name = this.unique_fallback_name.clone();
                                }

                                let group = this.group_input_state.read(cx).value().clone();
                                let group = group.trim_ascii();
                                let group = (!group.is_empty()).then(|| Arc::<str>::from(group));

                                this.backend_handle.send(MessageToBackend::CreateInstance {
                                    name: name.as_str().into(),
                                    version: selected_version.as_str().into(),
                                    loader: this.selected_loader,
                                    icon: this.icon.clone(),
                                    group,
                                });
                                window.close_dialog(cx);
                            },
                        ))),
                )
            })
    }
}

fn info_row(label: impl Into<SharedString>, value: impl Into<SharedString>, muted: Hsla) -> impl IntoElement {
    h_flex()
        .gap_2()
        .justify_between()
        .child(div().text_sm().text_color(muted).child(label.into()))
        .child(div().text_sm().child(value.into()))
}

fn unique_name(existing: &[SharedString], base: SharedString) -> SharedString {
    if !existing.contains(&base) {
        return base;
    }
    for i in 1..32 {
        let candidate = SharedString::from(format!("{base} ({i})"));
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    base
}

pub fn open_create_instance(
    metadata: Entity<FrontendMetadata>,
    instances: Entity<InstanceEntries>,
    backend_handle: BackendHandle,
    preselected_group: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let state =
        cx.new(|cx| CreateInstanceModalState::new(metadata, instances, backend_handle, preselected_group, window, cx));

    window.open_dialog(cx, move |modal, window, cx| {
        cx.update_entity(&state, |state, cx| state.render(modal, window, cx))
    });
}
