use std::sync::Arc;

use bridge::{
    handle::BackendHandle,
    message::MessageToBackend,
    server::ServerInstanceID,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Disableable, Sizable, WindowExt, button::{Button, ButtonVariants}, checkbox::Checkbox, h_flex, input::{Input, InputState, TextareaState, Textarea}, notification::NotificationType, select::{Select, SelectState}, v_flex
};

use crate::{
    component::named_dropdown::{DropdownName, NamedDropdown, NamedDropdownItem},
    entity::{DataEntities, server::ServerInstanceEntry},
    icon::PandoraIcon,
};

pub struct ServerWorldsSubpage {
    server: Entity<ServerInstanceEntry>,
    data: DataEntities,
    backend_handle: BackendHandle,
    _observer: Subscription,
    _poll_task: Task<()>,
}

impl ServerWorldsSubpage {
    pub fn new(
        server: &Entity<ServerInstanceEntry>,
        data: &DataEntities,
        backend_handle: BackendHandle,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {

        let _observer = cx.observe(server, |_, _, cx| {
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

        let mut subpage = Self {
            server: server.clone(),
            data: data.clone(),
            backend_handle,
            _observer,
            _poll_task,
        };
        subpage.reload(cx);
        subpage
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let server_id = self.server.read(cx).id;
        self.backend_handle.send(MessageToBackend::RequestServerWorlds { id: server_id });
    }
}

impl Render for ServerWorldsSubpage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.read(cx);
        let server_id = server.id;
        let active_world = server.active_world.clone();
        let worlds = server.worlds.clone().unwrap_or_default();
        let status = server.status;

        let theme = cx.theme();
        let create_button = Button::new("create_world")
            .success()
            .icon(PandoraIcon::Plus)
            .label(t::server::worlds::create())
            .on_click({
                let data = self.data.clone();
                move |_, window, cx| {
                    open_create_world(server_id, data.clone(), window, cx);
                }
            });

        let mut rows = v_flex().w_full().gap_2();

        if worlds.is_empty() {
            rows = rows.child(h_flex().justify_center().size_full().min_h(px(200.0)).text_sm().text_color(theme.muted_foreground).child(t::server::worlds::empty()));
        } else {
            for (world_index, world) in worlds.iter().enumerate() {
                let size = world.size_bytes.map(format_size);
                let active = world.active;

                let switch_button = Button::new(("switch_world", world_index))
                    .small()
                    .outline()
                    .icon(PandoraIcon::RefreshCcw)
                    .label(t::server::worlds::switch())
                    .disabled(active)
                    .on_click({
                        let data = self.data.clone();
                        let world = world.name.clone();
                        move |_, window, cx| {
                            let modal_action = bridge::modal_action::ModalAction::default();
                        let tracker = modal_action.push_tracker(t::server::working().into());
                        tracker.add_total(1);
                            let tracker = modal_action.push_tracker(t::server::working().into());
                            tracker.add_total(1);
                            data.backend_handle.send(MessageToBackend::SwitchServerWorld { id: server_id, world: world.clone().into(), modal_action: modal_action.clone() });
                            crate::modals::generic::show_notification(window, cx, t::instance::content::install::error().into(), modal_action);
                        }
                    });

                let delete_button = Button::new(("delete_world", world_index))
                    .small()
                    .ghost()
                    .icon(PandoraIcon::Trash2)
                    .label(t::server::worlds::delete())
                    .disabled(active)
                    .on_click({
                        let data = self.data.clone();
                        let world = world.name.clone();
                        move |_, window, cx| {
                            open_delete_world(server_id, world.clone(), data.clone(), window, cx);
                        }
                    });

                rows = rows.child(
                    h_flex()
                        .w_full()
                        .gap_3()
                        .items_center()
                        .p_2()
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius)
                        .child(PandoraIcon::Globe)
                        .child(v_flex().truncate().w_full()
                            .child(h_flex().gap_2().items_center()
                                .child(SharedString::from(world.name.clone()))
                                .when(active, |this| this.child(div().text_xs().px_1p5().rounded(theme.radius_full()).bg(theme.success).text_color(theme.success_foreground).child(t::server::worlds::active()))))
                            .when_some(size, |this, size| this.child(div().text_xs().text_color(theme.muted_foreground).child(format!("{}: {}", t::server::worlds::size(), size)))))
                        .child(delete_button)
                        .child(switch_button),
                );
            }
        }

        let footer = h_flex().w_full().justify_between().children(vec![
            create_button.into_any_element(),
            h_flex().gap_2().text_sm().text_color(theme.muted_foreground)
                .child(div().child(t::server::worlds::active()))
                .child(div().child(active_world))
                .into_any_element(),
        ]);

        let _ = status;

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(h_flex().gap_3().child(div().text_lg().child(t::server::worlds())))
            .child(rows)
            .child(div().flex_1())
            .child(footer)
    }
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{} KB", bytes / KB)
    }
}
struct CreateWorldState {
    server_id: ServerInstanceID,
    data: DataEntities,
    name_input: Entity<InputState>,
    seed_input: Entity<InputState>,
    extra_props: Entity<TextareaState>,
    structures: Entity<bool>,
    game_mode: Entity<SelectState<NamedDropdown<String>>>,
    difficulty: Entity<SelectState<NamedDropdown<String>>>,
    level_type: Entity<SelectState<NamedDropdown<String>>>,
}

fn open_create_world(
    server_id: ServerInstanceID,
    data: DataEntities,
    window: &mut Window,
    cx: &mut App,
) {
    let state = cx.new(|cx| {
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(t::server::worlds::create_placeholder()));
        let seed_input = cx.new(|cx| InputState::new(window, cx).placeholder(""));
        let extra_props = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).default_value(""));

        let game_mode = NamedDropdown::create_and_select(vec![
            NamedDropdownItem { name: DropdownName::Literal("Survival".into()), item: "survival".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Creative".into()), item: "creative".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Adventure".into()), item: "adventure".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Spectator".into()), item: "spectator".to_string() },
        ], "survival".to_string(), window, cx);
        let difficulty = NamedDropdown::create_and_select(vec![
            NamedDropdownItem { name: DropdownName::Literal("Peaceful".into()), item: "peaceful".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Easy".into()), item: "easy".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Normal".into()), item: "normal".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Hard".into()), item: "hard".to_string() },
        ], "easy".to_string(), window, cx);
        let level_type = NamedDropdown::create_and_select(vec![
            NamedDropdownItem { name: DropdownName::Literal("Normal".into()), item: "minecraft:normal".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Flat".into()), item: "minecraft:flat".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Large Biomes".into()), item: "minecraft:large_biomes".to_string() },
            NamedDropdownItem { name: DropdownName::Literal("Amplified".into()), item: "minecraft:amplified".to_string() },
        ], "minecraft:normal".to_string(), window, cx);

        CreateWorldState {
            server_id,
            data,
            name_input,
            seed_input,
            extra_props,
            structures: cx.new(|_| true),
            game_mode,
            difficulty,
            level_type,
        }
    });

    window.open_dialog(cx, move |dialog, _window, cx| {
        cx.update_entity(&state, |state, cx| {
            let structures = *state.structures.read(cx);
            let name_input = state.name_input.clone();
            let seed_input = state.seed_input.clone();
            let extra_props = state.extra_props.clone();
            let game_mode_dropdown = state.game_mode.clone();
            let difficulty_dropdown = state.difficulty.clone();
            let level_type_dropdown = state.level_type.clone();
            let server_id = state.server_id;
            let data = state.data.clone();
            let structures_entity = state.structures.clone();

            let content = v_flex()
                .gap_3()
                .child(crate::labelled(t::server::worlds(), Input::new(&name_input)))
                .child(crate::labelled("Seed", Input::new(&seed_input)))
                .child(crate::labelled("Game mode", Select::new(&game_mode_dropdown).w_full()))
                .child(crate::labelled("Difficulty", Select::new(&difficulty_dropdown).w_full()))
                .child(crate::labelled("Level type", Select::new(&level_type_dropdown).w_full()))
                .child(Checkbox::new("generate_structures").label("Generate structures").checked(structures).on_click({
                    let structures_entity = structures_entity.clone();
                    move |value, _, cx| {
                        structures_entity.update(cx, |current, _| *current = *value);
                    }
                }))
                .child(crate::labelled("Extra server.properties (KEY=VALUE)", Textarea::new(&extra_props).h(px(100.0))));

            dialog
                .title(t::server::worlds::create())
                .child(content)
                .overlay_closable(false)
                .footer(h_flex().gap_2().w_full()
                    .child(Button::new("cancel").flex_1().label(t::common::cancel()).on_click(|_, window, cx| {
                        window.close_dialog(cx);
                    }))
                    .child(Button::new("create").flex_1().success().label(t::common::ok()).on_click({
                        move |_, window, cx| {
                            let name = name_input.read(cx).value().to_string();
                            if name.trim().is_empty() {
                                window.push_notification((NotificationType::Error, SharedString::new("World name cannot be empty")), cx);
                                return;
                            }
                            let seed = seed_input.read(cx).value().to_string();
                            let extra_properties = extra_props.read(cx).value().to_string();
                            let game_mode = game_mode_dropdown.read(cx).selected_value().cloned().unwrap_or_else(|| "survival".to_string());
                            let difficulty = difficulty_dropdown.read(cx).selected_value().cloned().unwrap_or_else(|| "easy".to_string());
                            let level_type = level_type_dropdown.read(cx).selected_value().cloned().unwrap_or_else(|| "minecraft:normal".to_string());
                            let generate_structures = *structures_entity.read(cx);

                            let world = bridge::server::ServerWorldCreate {
                                id: server_id,
                                name: name.trim().to_string(),
                                seed,
                                game_mode,
                                difficulty,
                                level_type,
                                generate_structures,
                                extra_properties,
                            };

                            let modal_action = bridge::modal_action::ModalAction::default();
                            let tracker = modal_action.push_tracker(t::server::working().into());
                            tracker.add_total(1);
                            data.backend_handle.send(MessageToBackend::CreateServerWorld { world, modal_action: modal_action.clone() });
                            window.close_dialog(cx);
                            crate::modals::generic::show_notification(window, cx, t::instance::content::install::error().into(), modal_action);
                        }
                    })))
        })
    });
}

fn open_delete_world(
    server_id: ServerInstanceID,
    world_name: Arc<str>,
    data: DataEntities,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title(t::server::worlds::delete())
            .overlay_closable(false)
            .child(div().child(format!("Delete world '{}'? This cannot be undone.", world_name)))
            .footer(h_flex().gap_2().w_full()
                .child(Button::new("cancel").flex_1().label(t::common::cancel()).on_click(|_, window, cx| {
                    window.close_dialog(cx);
                }))
                .child(Button::new("delete").flex_1().danger().label(t::common::ok()).on_click({
                    let data = data.clone();
                    let world = world_name.clone();
                    move |_, window, cx| {
                        data.backend_handle.send(MessageToBackend::DeleteServerWorld { id: server_id, world: world.clone().into() });
                        window.close_dialog(cx);
                    }
                })))
    });
}
