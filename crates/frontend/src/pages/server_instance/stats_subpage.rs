use bridge::{
    handle::BackendHandle,
    message::MessageToBackend,
    server::ServerStatus,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, h_flex, v_flex
};

use crate::{
    entity::{DataEntities, server::ServerInstanceEntry},
    icon::PandoraIcon,
};

pub struct ServerStatsSubpage {
    server: Entity<ServerInstanceEntry>,
    backend_handle: BackendHandle,
    _server_observer: Subscription,
    _poll_task: Task<()>,
}

impl ServerStatsSubpage {
    pub fn new(
        server: &Entity<ServerInstanceEntry>,
        _data: &DataEntities,
        backend_handle: BackendHandle,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let _server_observer = cx.observe(server, |_, _, cx| {
            cx.notify();
        });

        let _poll_task = cx.spawn(async move |this, cx| {
            loop {
                let _ = this.update(cx, |page, cx| {
                    page.poll(cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(2000)).await;
            }
        });

        let mut page = Self {
            server: server.clone(),
            backend_handle,
            _server_observer,
            _poll_task,
        };
        page.poll(cx);
        page
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let server_id = self.server.read(cx).id;
        self.backend_handle.send(MessageToBackend::RequestServerStats { id: server_id });
    }
}

impl Render for ServerStatsSubpage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.read(cx);
        let theme = cx.theme().clone();
        let status = server.status;
        let uptime_secs = server.uptime_secs;
        let stats = server.stats.clone();

        let status_label = match status {
            ServerStatus::Running => SharedString::from(t::server::running()),
            ServerStatus::Starting | ServerStatus::Error => SharedString::from(t::instance::start::starting()),
            _ => SharedString::from(t::server::offline()),
        };
        let status_icon = match status {
            ServerStatus::Running => PandoraIcon::CircleCheck,
            ServerStatus::Starting | ServerStatus::Error => PandoraIcon::Loader,
            _ => PandoraIcon::CircleX,
        };

        let mut cards: Vec<gpui::AnyElement> = Vec::new();

        cards.push(stat_card(
            &theme,
            t::server::stats().into(),
            h_flex().gap_1().items_center()
                .child(status_icon)
                .child(div().text_xl().child(status_label))
                .into_any_element(),
        ));
        cards.push(stat_card(
            &theme,
            t::server::stats::uptime().into(),
            div().text_xl().child(SharedString::from(format_uptime(uptime_secs))).into_any_element(),
        ));
        if let Some(players) = stats.as_ref().and_then(|s| s.players_online.zip(s.players_max)) {
            cards.push(stat_card(
                &theme,
                t::server::stats::players().into(),
                div().text_xl().child(SharedString::from(format!("{} / {}", players.0, players.1))).into_any_element(),
            ));
        }
        if let Some(cpu) = stats.as_ref().and_then(|s| s.cpu_percent) {
            cards.push(stat_card(
                &theme,
                t::server::stats::cpu().into(),
                div().text_xl().child(SharedString::from(format!("{:.0}%", cpu))).into_any_element(),
            ));
        }
        if let Some(memory) = stats.as_ref().and_then(|s| s.memory_bytes) {
            cards.push(stat_card(
                &theme,
                t::server::stats::memory().into(),
                div().text_xl().child(SharedString::from(format_size(memory))).into_any_element(),
            ));
        }

        let load = stats.as_ref().map(|s| &s.load);
        let has_load = load.map(|load| {
            load.tps_1m.is_some() || load.tps_5m.is_some() || load.tps_15m.is_some() || load.mspt_1m.is_some()
        }).unwrap_or(false);

        let load_cards: Vec<gpui::AnyElement> = if has_load {
            let load = load.unwrap();
            vec![
                load_card(&theme, t::server::stats::tps().into(), [load.tps_1m, load.tps_5m, load.tps_15m]),
                load_card(&theme, t::server::stats::mspt().into(), [load.mspt_1m, load.mspt_5m, load.mspt_15m]),
            ]
        } else {
            Vec::new()
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_4()
            .child(div().text_lg().child(t::server::stats()))
            .child(h_flex().gap_4().flex_wrap().children(cards))
            .when(has_load, |this| {
                this.child(div().text_sm().text_color(theme.muted_foreground).child(t::server::stats::load()))
                    .child(h_flex().gap_4().flex_wrap().children(load_cards))
            })
    }
}

fn stat_card(theme: &gpui_component::Theme, title: SharedString, value: gpui::AnyElement) -> gpui::AnyElement {
    div()
        .min_w(px(180.0))
        .p_3()
        .gap_1()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .child(div().text_sm().text_color(theme.muted_foreground).child(title))
        .child(value)
        .into_any_element()
}

fn load_card(theme: &gpui_component::Theme, title: SharedString, values: [Option<f32>; 3]) -> gpui::AnyElement {
    let [one, five, fifteen] = values;
    let fmt = |value: Option<f32>| value.map(|v| format!("{:.1}", v)).unwrap_or_else(|| "—".to_string());

    div()
        .min_w(px(220.0))
        .p_3()
        .gap_1()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .child(div().text_sm().text_color(theme.muted_foreground).child(title))
        .child(h_flex().gap_2().items_center()
            .child(div().text_xl().child(fmt(one)))
            .child(div().text_xs().text_color(theme.muted_foreground).child("1m"))
            .child(div().text_lg().child(fmt(five)))
            .child(div().text_xs().text_color(theme.muted_foreground).child("5m"))
            .child(div().text_lg().child(fmt(fifteen)))
            .child(div().text_xs().text_color(theme.muted_foreground).child("15m")))
        .into_any_element()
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
