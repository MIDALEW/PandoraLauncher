use std::sync::Arc;

use bridge::{
    handle::BackendHandle,
    message::MessageToBackend,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Disableable, button::{Button, ButtonVariants}, checkbox::Checkbox, h_flex, input::{Input, InputEvent, InputState, TextareaState, Textarea}, scroll::ScrollableElement, v_flex
};
use schema::instance::InstanceMemoryConfiguration;

use crate::{
    entity::{DataEntities, server::ServerInstanceEntry},
    icon::PandoraIcon,
};

pub struct ServerSettingsSubpage {
    server: Entity<ServerInstanceEntry>,
    data: DataEntities,
    backend_handle: BackendHandle,

    port_input_state: Entity<InputState>,
    motd_input_state: Entity<InputState>,
    extra_env_input_state: Entity<TextareaState>,
    memory_override_enabled: bool,
    memory_min_input_state: Entity<InputState>,
    memory_max_input_state: Entity<InputState>,
    new_port_name_input_state: Entity<InputState>,
    new_port_host_input_state: Entity<InputState>,
    new_port_container_input_state: Entity<InputState>,

    _port_subscription: Subscription,
    _motd_subscription: Subscription,
    _extra_env_subscription: Subscription,
    _memory_min_subscription: Subscription,
    _memory_max_subscription: Subscription,
}

impl ServerSettingsSubpage {
    pub fn new(
        server: &Entity<ServerInstanceEntry>,
        data: &DataEntities,
        backend_handle: BackendHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server_read = server.read(cx);
        let config = server_read.configuration.clone();

        let port_input_state = cx.new(|cx| {
            InputState::new(window, cx).min(1.0).max(65535.0).default_value(config.server.port.to_string())
        });
        let motd_input_state = cx.new(|cx| {
            InputState::new(window, cx).default_value(config.server.motd.clone().unwrap_or_default())
        });
        let extra_env_input_state = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(2, 8).default_value(config.server.extra_env.to_text())
        });
        let memory = config.base.memory.unwrap_or(InstanceMemoryConfiguration::default());
        let memory_min_input_state = cx.new(|cx| {
            InputState::new(window, cx).min(256.0).default_value(memory.min.to_string())
        });
        let memory_max_input_state = cx.new(|cx| {
            InputState::new(window, cx).min(256.0).default_value(memory.max.to_string())
        });
        let new_port_name_input_state = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t::server::extra_ports_name())
        });
        let new_port_host_input_state = cx.new(|cx| {
            InputState::new(window, cx).min(1.0).max(65535.0).placeholder("25575")
        });
        let new_port_container_input_state = cx.new(|cx| {
            InputState::new(window, cx).min(1.0).max(65535.0).placeholder("25575")
        });

        let _port_subscription = cx.subscribe_in(&port_input_state, window, Self::on_number_input_changed);
        let _motd_subscription = cx.subscribe_in(&motd_input_state, window, Self::on_text_changed);
        let _extra_env_subscription = cx.subscribe_in(&extra_env_input_state, window, Self::on_blur);
        let _memory_min_subscription = cx.subscribe_in(&memory_min_input_state, window, Self::on_number_input_changed);
        let _memory_max_subscription = cx.subscribe_in(&memory_max_input_state, window, Self::on_number_input_changed);

        Self {
            server: server.clone(),
            data: data.clone(),
            backend_handle,
            port_input_state,
            motd_input_state,
            extra_env_input_state,
            memory_override_enabled: config.base.memory.map(|memory| memory.enabled).unwrap_or(false),
            memory_min_input_state,
            memory_max_input_state,
            new_port_name_input_state,
            new_port_host_input_state,
            new_port_container_input_state,
            _port_subscription,
            _motd_subscription,
            _extra_env_subscription,
            _memory_min_subscription,
            _memory_max_subscription,
        }
    }

    fn new_port_can_add(&self, cx: &App) -> bool {
        self.new_port_host_input_state.read(cx).value().trim().parse::<u16>().is_ok()
            && self.new_port_container_input_state.read(cx).value().trim().parse::<u16>().is_ok()
    }

    fn opt_motd(&self, cx: &App) -> Option<Arc<str>> {
        let text = self.motd_input_state.read(cx).value().trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(text.into())
        }
    }

    fn memory_config(&self, cx: &App) -> InstanceMemoryConfiguration {
        let min = self.memory_min_input_state.read(cx).value().trim().parse::<u32>().unwrap_or(512);
        let max = self.memory_max_input_state.read(cx).value().trim().parse::<u32>().unwrap_or(4096);
        InstanceMemoryConfiguration {
            enabled: self.memory_override_enabled,
            min,
            max: max.max(min),
        }
    }

    fn push_config(&self, cx: &mut Context<Self>) {
        let server_id = self.server.read(cx).id;

        let port = self.port_input_state.read(cx).value().trim().parse::<u16>().unwrap_or(25565);
        let motd = self.opt_motd(cx);
        let extra_env = self.extra_env_input_state.read(cx).value().to_string();
        let extra_ports = self.server.read(cx).configuration.server.extra_ports.clone().into_iter().map(|port| {
            bridge::server::ServerPortMapping {
                name: port.name,
                host: port.host,
                container: port.container,
            }
        }).collect::<Vec<_>>();

        self.backend_handle.send(MessageToBackend::SetServerInstanceConfiguration {
            id: server_id,
            port,
            motd,
            extra_ports: extra_ports.into(),
            extra_env: extra_env.into(),
            memory: Some(self.memory_config(cx)),
            eula_accepted: self.server.read(cx).configuration.server.eula_accepted,
        });
    }

    fn on_number_input_changed(&mut self, _state: &Entity<InputState>, event: &InputEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
            self.push_config(cx);
        }
    }

    fn on_text_changed(&mut self, _state: &Entity<InputState>, event: &InputEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
            self.push_config(cx);
        }
    }

    fn on_blur(&mut self, _state: &Entity<TextareaState>, event: &InputEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Blur) {
            self.push_config(cx);
        }
    }
}

impl Render for ServerSettingsSubpage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.read(cx);
        let theme = cx.theme();
        let server_id = server.id;
        let server_name = server.name.clone();
        let eula = server.configuration.server.eula_accepted;
        let extra_ports: Vec<bridge::server::ServerPortMapping> = server.configuration.server.extra_ports.iter().map(|port| {
            bridge::server::ServerPortMapping {
                name: port.name.clone(),
                host: port.host,
                container: port.container,
            }
        }).collect();

        let mut ports_content = v_flex().gap_2();

        for (index, port) in extra_ports.iter().enumerate() {
            let name_element = match &port.name {
                Some(name) => div().text_sm().w_40().child(name.to_string()),
                None => div().w_40(),
            };
            ports_content = ports_content.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(name_element)
                    .child(div().text_sm().text_color(theme.muted_foreground).child(format!("{} → {}", port.host, port.container)))
                    .child(Button::new(("remove_port", index))
                        .ghost()
                        .icon(PandoraIcon::Trash2)
                        .on_click({
                            let backend_handle = self.backend_handle.clone();
                            let server = self.server.clone();
                            let port_input = self.port_input_state.clone();
                            let motd_input = self.motd_input_state.clone();
                            let extra_env_input = self.extra_env_input_state.clone();
                            let memory_min_input = self.memory_min_input_state.clone();
                            let memory_max_input = self.memory_max_input_state.clone();
                            let memory_override = self.memory_override_enabled;
                            let index = index;
                            move |_, _, cx| {
                                let mut new_ports: Vec<bridge::server::ServerPortMapping> = server.read(cx).configuration.server.extra_ports.iter().map(|port| {
                                    bridge::server::ServerPortMapping {
                                        name: port.name.clone(),
                                        host: port.host,
                                        container: port.container,
                                    }
                                }).collect();
                                new_ports.remove(index);
                                let memory = InstanceMemoryConfiguration {
                                    enabled: memory_override,
                                    min: memory_min_input.read(cx).value().trim().parse().unwrap_or(512),
                                    max: memory_max_input.read(cx).value().trim().parse().unwrap_or(4096),
                                };
                                backend_handle.send(MessageToBackend::SetServerInstanceConfiguration {
                                    id: server_id,
                                    port: port_input.read(cx).value().trim().parse().unwrap_or(25565),
                                    motd: {
                                        let text = motd_input.read(cx).value().trim().to_string();
                                        if text.is_empty() { None } else { Some(text.into()) }
                                    },
                                    extra_ports: new_ports.into(),
                                    extra_env: extra_env_input.read(cx).value().to_string().into(),
                                    memory: Some(memory),
                                    eula_accepted: server.read(cx).configuration.server.eula_accepted,
                                });
                            }
                        })),
            );
        }

        ports_content = ports_content.child(
            h_flex()
                .gap_2()
                .items_center()
                .child(Input::new(&self.new_port_name_input_state).w_40())
                .child(Input::new(&self.new_port_host_input_state).w_24())
                .child(Input::new(&self.new_port_container_input_state).w_24())
                .child(Button::new("add_port")
                    .success()
                    .icon(PandoraIcon::Plus)
                    .disabled(!self.new_port_can_add(cx))
                    .on_click({
                        let backend_handle = self.backend_handle.clone();
                        let server = self.server.clone();
                        let name_input = self.new_port_name_input_state.clone();
                        let host_input = self.new_port_host_input_state.clone();
                        let container_input = self.new_port_container_input_state.clone();
                        let port_input = self.port_input_state.clone();
                        let motd_input = self.motd_input_state.clone();
                        let extra_env_input = self.extra_env_input_state.clone();
                        let memory_min_input = self.memory_min_input_state.clone();
                        let memory_max_input = self.memory_max_input_state.clone();
                        let memory_override = self.memory_override_enabled;
                        move |_, window, cx| {
                            let host: u16 = host_input.read(cx).value().trim().parse().unwrap_or(25565);
                            let container: u16 = container_input.read(cx).value().trim().parse().unwrap_or(25565);
                            let name = name_input.read(cx).value().trim().to_string();
                            let name = if name.is_empty() { None } else { Some(name.into()) };
                            let mut new_ports: Vec<bridge::server::ServerPortMapping> = server.read(cx).configuration.server.extra_ports.iter().map(|port| {
                                bridge::server::ServerPortMapping {
                                    name: port.name.clone(),
                                    host: port.host,
                                    container: port.container,
                                }
                            }).collect();
                            new_ports.push(bridge::server::ServerPortMapping { name, host, container });
                            let memory = InstanceMemoryConfiguration {
                                enabled: memory_override,
                                min: memory_min_input.read(cx).value().trim().parse().unwrap_or(512),
                                max: memory_max_input.read(cx).value().trim().parse().unwrap_or(4096),
                            };
                            backend_handle.send(MessageToBackend::SetServerInstanceConfiguration {
                                id: server_id,
                                port: port_input.read(cx).value().trim().parse().unwrap_or(25565),
                                motd: {
                                    let text = motd_input.read(cx).value().trim().to_string();
                                    if text.is_empty() { None } else { Some(text.into()) }
                                },
                                extra_ports: new_ports.into(),
                                extra_env: extra_env_input.read(cx).value().to_string().into(),
                                memory: Some(memory),
                                eula_accepted: server.read(cx).configuration.server.eula_accepted,
                            });
                            name_input.update(cx, |state, cx| state.set_value("", window, cx));
                            host_input.update(cx, |state, cx| state.set_value("", window, cx));
                            container_input.update(cx, |state, cx| state.set_value("", window, cx));
                        }
                    })),
        );

        let content = v_flex()
            .gap_3()
            .child(div().text_lg().child(server_name))
            .child(crate::labelled(t::server::port(), Input::new(&self.port_input_state).w_40()))
            .child(crate::labelled(t::server::motd_label(), Input::new(&self.motd_input_state).w_full()))
            .child(crate::labelled(t::server::extra_ports(), ports_content))
            .child(crate::labelled(t::server::extra_env(), Textarea::new(&self.extra_env_input_state).h(px(120.0))))
            .child(crate::labelled(t::server::eula(), Checkbox::new("eula").checked(eula).on_click({
                let backend_handle = self.backend_handle.clone();
                let server = self.server.clone();
                let port_input = self.port_input_state.clone();
                let motd_input = self.motd_input_state.clone();
                let extra_env_input = self.extra_env_input_state.clone();
                let memory_min_input = self.memory_min_input_state.clone();
                let memory_max_input = self.memory_max_input_state.clone();
                let memory_override = self.memory_override_enabled;
                move |value, _, cx| {
                    let value = *value;
                    server.update(cx, |entry, _| {
                        entry.configuration.server.eula_accepted = value;
                    });
                    let extra_ports: Vec<bridge::server::ServerPortMapping> = server.read(cx).configuration.server.extra_ports.iter().map(|port| {
                        bridge::server::ServerPortMapping {
                            name: port.name.clone(),
                            host: port.host,
                            container: port.container,
                        }
                    }).collect();
                    let memory = InstanceMemoryConfiguration {
                        enabled: memory_override,
                        min: memory_min_input.read(cx).value().trim().parse().unwrap_or(512),
                        max: memory_max_input.read(cx).value().trim().parse().unwrap_or(4096),
                    };
                    backend_handle.send(MessageToBackend::SetServerInstanceConfiguration {
                        id: server_id,
                        port: port_input.read(cx).value().trim().parse().unwrap_or(25565),
                        motd: {
                            let text = motd_input.read(cx).value().trim().to_string();
                            if text.is_empty() { None } else { Some(text.into()) }
                        },
                        extra_ports: extra_ports.into(),
                        extra_env: extra_env_input.read(cx).value().to_string().into(),
                        memory: Some(memory),
                        eula_accepted: value,
                    });
                }
            })))
            .child(crate::labelled(t::instance::memory(), {
                h_flex().gap_2().items_center()
                    .child(Input::new(&self.memory_min_input_state).w_24())
                    .child(div().text_sm().child("-"))
                    .child(Input::new(&self.memory_max_input_state).w_24())
                    .child(div().text_sm().text_color(theme.muted_foreground).child(t::common::size::mib()))
            }))
            .child(Button::new("delete_server").danger().icon(PandoraIcon::Trash2).label(t::server::delete()).on_click({
                let data = self.data.clone();
                let server = self.server.clone();
                move |_, window, cx| {
                    crate::modals::delete_instance::open_delete_server_instance(server.clone(), data.clone(), window, cx);
                }
            }));

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .overflow_y_scrollbar()
            .child(content)
    }
}
