use bridge::{
    handle::BackendHandle,
    message::MessageToBackend,
    server::ServerStatus,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, h_flex, input::{Input, InputEvent, InputState}, v_flex
};

use crate::{
    component::readonly_text_field::ReadonlyTextField,
    entity::{DataEntities, server::ServerInstanceEntry},
    icon::PandoraIcon,
};

pub struct ServerConsoleSubpage {
    server: Entity<ServerInstanceEntry>,
    backend_handle: BackendHandle,
    text_field: Entity<ReadonlyTextField>,
    log_content: Entity<crate::component::readonly_text_field::ReadonlyTextFieldWithControls>,
    command_input: Entity<InputState>,
    _command_subscription: Subscription,
    _logs_observer: Subscription,
    _server_observer: Subscription,
    _poll_task: Task<()>,
    last_line_count: usize,
}

impl ServerConsoleSubpage {
    pub fn new(
        server: &Entity<ServerInstanceEntry>,
        data: &DataEntities,
        backend_handle: BackendHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {

        let text_field = cx.new(|_| ReadonlyTextField::default());
        let log_content = cx.new(|cx| crate::component::readonly_text_field::ReadonlyTextFieldWithControls::new(
            text_field.clone(),
            Box::new(|div| div),
            window,
            cx,
        ));
        let command_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t::server::command_placeholder())
                .clean_on_escape()
        });

        let _command_subscription = cx.subscribe_in(&command_input, window, Self::on_command_input_event);
        let _logs_observer = cx.observe(&data.server_logs, |this, logs, cx| {
            this.update_log(&logs, cx);
        });
        let _server_observer = cx.observe(&server, |_, _, cx| {
            cx.notify();
        });

        let _poll_task = cx.spawn(async move |page, cx| {
            loop {
                let _ = page.update(cx, |page, cx| {
                    page.poll(cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(1000)).await;
            }
        });

        let mut page = Self {
            server: server.clone(),
            backend_handle,
            text_field,
            command_input,
            log_content,
            _command_subscription,
            _logs_observer,
            _server_observer,
            _poll_task,
            last_line_count: 0,
        };
        page.poll(cx);
        page
    }

    fn update_log(&mut self, logs: &Entity<crate::entity::server::ServerLogs>, cx: &mut Context<Self>) {
        let server_id = self.server.read(cx).id;
        let Some(tail) = logs.read(cx).logs.get(&server_id).cloned() else {
            return;
        };
        let lines: Vec<&str> = tail.lines().collect();

        if lines.len() < self.last_line_count {
            self.text_field = cx.new(|_| ReadonlyTextField::default());
            for line in &lines {
                self.text_field.update(cx, |field, _| field.add((*line).to_string().into()));
            }
            self.last_line_count = lines.len();
            cx.notify();
            return;
        }
        if lines.len() == self.last_line_count {
            return;
        }
        for line in &lines[self.last_line_count..] {
            self.text_field.update(cx, |field, _| field.add((*line).to_string().into()));
        }
        self.last_line_count = lines.len();
        cx.notify();
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let server_id = self.server.read(cx).id;
        self.backend_handle.send(MessageToBackend::RequestServerStats { id: server_id });
        self.backend_handle.send(MessageToBackend::RequestServerLog { id: server_id, tail: 500 });
    }

    fn on_command_input_event(
        &mut self,
        state: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let InputEvent::PressEnter { .. } = event else {
            return;
        };

        let command = state.read(cx).value().trim().to_string();
        if command.is_empty() {
            return;
        }

        state.update(cx, |state, cx| state.set_value("", _window, cx));

        let server_id = self.server.read(cx).id;
        let backend_handle = self.backend_handle.clone();
        let text_field = self.text_field.clone();

        let (send, recv) = tokio::sync::oneshot::channel();
        backend_handle.send(MessageToBackend::SendServerCommand {
            id: server_id,
            command: command.clone().into(),
            channel: send,
        });

        cx.spawn(async move |_, cx| {
            let output = recv.await.unwrap_or_else(|_| Err("no response from server".into()));
            let _ = cx.update_entity(&text_field, |field, _| {
                field.add(format!("> {command}").into());
                match &output {
                    Ok(output) => {
                        for line in output.lines() {
                            field.add(line.to_string().into());
                        }
                    },
                    Err(error) => {
                        field.add(format!("error: {error}").into());
                    },
                }
            });
        }).detach();
    }
}


impl Render for ServerConsoleSubpage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.read(cx);
        let theme = cx.theme();
        let status = server.status;
        let uptime_secs = server.uptime_secs;
        let stats = server.stats.clone();

        let status_icon = match status {
            ServerStatus::Running => PandoraIcon::CircleCheck,
            ServerStatus::Starting | ServerStatus::Error => PandoraIcon::Loader,
            _ => PandoraIcon::CircleX,
        };
        let status_label = match status {
            ServerStatus::Running => t::server::running(),
            ServerStatus::Starting | ServerStatus::Error => t::instance::start::starting(),
            _ => t::server::offline(),
        };

        let stats_row = h_flex()
            .gap_4()
            .items_center()
            .text_sm()
            .child(h_flex().gap_1().items_center().child(status_icon).child(SharedString::from(status_label)))
            .child(h_flex().gap_1().items_center().child(div().text_color(theme.muted_foreground).child(t::server::stats::uptime())).child(format_uptime(uptime_secs)))
            .when_some(stats.as_ref().and_then(|stats| stats.players_online), |this, players| {
                this.child(h_flex().gap_1().items_center().child(div().text_color(theme.muted_foreground).child(t::server::stats::players())).child(format!("{}", players)))
            })
            .when_some(stats.as_ref().and_then(|stats| stats.cpu_percent), |this, cpu| {
                this.child(h_flex().gap_1().items_center().child(div().text_color(theme.muted_foreground).child(t::server::stats::cpu())).child(format!("{:.0}%", cpu)))
            })
            .when_some(stats.as_ref().and_then(|stats| stats.memory_bytes), |this, memory| {
                this.child(h_flex().gap_1().items_center().child(div().text_color(theme.muted_foreground).child(t::server::stats::memory())).child(format_size(memory)))
            });

        let log_view = div()
            .size_full()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(self.log_content.clone());

        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .child(stats_row)
            .child(log_view)
            .child(h_flex().gap_2().child(
                Input::new(&self.command_input)
                    .w_full()
                    .prefix(PandoraIcon::SquareTerminal),
            ))
    }
}

fn format_uptime(secs: u64) -> String {
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    if hours > 0 {
        format!("{}h {}m", hours, minutes)
    } else {
        format!("{}m", minutes)
    }
}

fn format_size(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = MB * 1024;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else {
        format!("{} MB", bytes / MB)
    }
}
