use bridge::server::ServerStatus;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Sizable, button::{Button, ButtonVariants}, h_flex, v_flex
};

use crate::{
    entity::{DataEntities, server::{ServerInstanceAddedEvent, ServerInstanceEntry, ServerInstanceModifiedEvent, ServerInstanceRemovedEvent}},
    icon::PandoraIcon,
    root,
    ui,
};

pub struct ServerList {
    pub items: Vec<ServerInstanceEntry>,
    data: DataEntities,
    _added: Subscription,
    _removed: Subscription,
    _modified: Subscription,
}

impl ServerList {
    pub fn create(data: &DataEntities, window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let servers = data.servers.clone();
            let items = servers.read(cx).entries.values().map(|entry| entry.read(cx).clone()).collect();
            let added = cx.subscribe_in::<_, ServerInstanceAddedEvent>(&servers, window, |this: &mut Self, _, _, _, cx| {
                this.refresh(cx);
                cx.notify();
            });
            let removed = cx.subscribe_in::<_, ServerInstanceRemovedEvent>(&servers, window, |this: &mut Self, _, event, _, cx| {
                this.items.retain(|item| item.id != event.id);
                cx.notify();
            });
            let modified = cx.subscribe_in::<_, ServerInstanceModifiedEvent>(&servers, window, |this: &mut Self, _, event, _, cx| {
                if let Some(entry) = this.items.iter_mut().find(|entry| entry.id == event.id) {
                    if let Some(updated) = this.data.servers.read(cx).entries.get(&event.id) {
                        *entry = updated.read(cx).clone();
                    }
                }
                cx.notify();
            });
            Self {
                items,
                data: data.clone(),
                _added: added,
                _removed: removed,
                _modified: modified,
            }
        })
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.items = self.data.servers.read(cx).entries.values().map(|entry| entry.read(cx).clone()).collect();
    }

    pub fn render_cards(&self, cx: &mut App) -> Vec<Div> {
        self.items.iter().map(|item| self.render_card(item, cx)).collect()
    }

    fn render_card(&self, item: &ServerInstanceEntry, cx: &mut App) -> Div {
        let index = item.id.index;
        let loader_and_version = format!(
            "{} {}",
            item.loader.pretty_name(),
            item.minecraft_version,
        );

        let icon = Icon::default().path("icons/server.svg").size_16().min_w_16().min_h_16().into_any_element();

        let name = item.name.clone();
        let id = item.id;
        let status = item.status;
        let data = self.data.clone();

        let start_stop = match status {
            ServerStatus::NotCreated | ServerStatus::Stopped | ServerStatus::Error => {
                Button::new(("start_server", index))
                    .success()
                    .icon(PandoraIcon::Play)
                    .label(t::server::start())
                    .on_click({
                        let data = data.clone();
                        let name = name.clone();
                        move |_, window, cx| {
                            let modal_action = bridge::modal_action::ModalAction::default();
                            let tracker = modal_action.push_tracker(t::server::working().into());
                            tracker.add_total(1);
                            data.backend_handle.send(bridge::message::MessageToBackend::StartServerInstance { id, modal_action: modal_action.clone() });
                            crate::modals::generic::show_notification(window, cx, t::instance::content::install::error().into(), modal_action);
                            let _ = name;
                        }
                    })
            },
            ServerStatus::Starting | ServerStatus::Running => {
                Button::new(("stop_server", index))
                    .danger()
                    .icon(PandoraIcon::Close)
                    .label(t::server::stop())
                    .on_click({
                        let data = data.clone();
                        move |_, _, _| {
                            data.backend_handle.send(bridge::message::MessageToBackend::StopServerInstance { id });
                        }
                    })
            },
        };

        let eula_disabled = status == ServerStatus::NotCreated && !item.configuration.server.eula_accepted;
        let start_stop = start_stop.tooltip(if eula_disabled { t::server::not_eula() } else { t::server::start() });

        v_flex()
            .flex_1()
            .p_2()
            .gap_2()
            .w_full()
            .min_w_64()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .child(h_flex()
                .w_full()
                .gap_2()
                .child(icon)
                .child(v_flex()
                    .truncate()
                    .w_full()
                    .child(item.name.clone())
                    .child(loader_and_version)
                    .pr_6()
                ))
            .child(h_flex()
                .gap_2()
                .child(start_stop.flex_1().small())
                .child(Button::new(("view", index)).flex_1().small().info().label(t::instance::view()).on_click({
                    let name = item.name.clone();
                    move |_, window, cx| {
                        root::switch_page(ui::PageType::ServerInstance { name: name.clone() },
                            &[ui::PageType::Instances], window, cx);
                    }
                })))
    }
}
