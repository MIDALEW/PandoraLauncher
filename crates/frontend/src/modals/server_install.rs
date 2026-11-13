use std::sync::Arc;

use bridge::{install::{ContentInstall, InstallServer, InstallTarget}, message::MessageToBackend};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Disableable, WindowExt, button::{Button, ButtonVariants}, h_flex, select::Select, separator::Separator, v_flex};
use schema::{loader::Loader, modrinth::{ModrinthProjectType, ModrinthServerContent, ModrinthServerHit}}; // ModrinthServerContent is used in match patterns below

use crate::{
    component::instance_dropdown::InstanceDropdown,
    entity::DataEntities,
    icon::PandoraIcon,
    root,
};

pub fn open(hit: ModrinthServerHit, data: &DataEntities, window: &mut Window, cx: &mut App) {
    let Some(java) = hit.minecraft_java_server.clone() else {
        return;
    };

    let entries: Arc<[crate::entity::instance::InstanceEntry]> = data.instances.read(cx).entries
        .iter()
        .map(|(_, instance)| instance.read(cx).clone())
        .collect();
    let has_instances = !entries.is_empty();
    let instances = if has_instances {
        let dropdown = InstanceDropdown::create(entries, window, cx);
        dropdown.update(cx, |dropdown, cx| {
            dropdown.set_selected_index(Some(gpui_component::IndexPath::default()), window, cx);
        });
        Some(dropdown)
    } else {
        None
    };

    let server_name: SharedString = hit.name.clone().map(SharedString::new).unwrap_or_else(|| t::common::unknown().into());
    let server_address: SharedString = java.address.clone().into();
    let description: SharedString = hit.summary.clone().map(SharedString::new).unwrap_or_default();
    let icon_url = hit.icon_url.clone();
    let players_online = java.ping.as_ref().and_then(|ping| ping.data.as_ref()).map(|data| (data.players_online, data.players_max));
    let content = java.content.clone();
    let verified_plays = java.verified_plays_2w;

    let data_for_dialog = data.clone();
    let server_name_for_dialog = server_name.clone();

    window.open_dialog(cx, move |dialog, _window, cx| {
        let servers: Arc<[InstallServer]> = [InstallServer {
            name: server_name.clone().into(),
            address: server_address.clone().into(),
        }]
        .into();

        let image = if let Some(icon_url) = &icon_url
            && !icon_url.is_empty()
        {
            gpui::img(SharedUri::from(icon_url))
                .with_fallback(|| skeleton_fallback())
        } else {
            gpui::img(ImageSource::Resource(Resource::Embedded(
                "images/default_mod.png".into(),
            )))
        };

        let players = match &players_online {
            Some((online, max)) => h_flex().gap_1().items_center().child(PandoraIcon::Users).child(t::modrinth::servers::players_online(*online, *max)),
            None => h_flex().gap_1().items_center().child(PandoraIcon::Users).child(t::modrinth::servers::offline()),
        };

        let header = h_flex()
            .gap_3()
            .items_center()
            .child(image.rounded_lg().size_16().min_w_16().min_h_16())
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().line_clamp(1).child(server_name.clone()))
                    .child(div().text_sm().line_clamp(2).text_color(cx.theme().muted_foreground).child(description.clone()))
                    .child(h_flex().gap_3().text_sm().text_color(cx.theme().muted_foreground).child(players)),
            );

        let address_row = h_flex()
            .gap_2()
            .items_center()
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(t::modrinth::servers::address()))
            .child(div().text_sm().child(server_address.clone()))
            .child(
                Button::new("copy-address")
                    .ghost()
                    .icon(PandoraIcon::Copy)
                    .tooltip(t::modrinth::servers::copy_address())
                    .on_click({
                        let server_address = server_address.clone();
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(server_address.to_string()));
                        }
                    }),
            );

        let mut rows = v_flex().w_full().gap_2().child(header).child(address_row);
        if let Some(verified_plays) = verified_plays {
            rows = rows.child(h_flex().gap_1().text_xs().text_color(cx.theme().muted_foreground).child(t::modrinth::servers::verified_plays(verified_plays)));
        }

        rows = rows.child(Separator::horizontal());

        if let Some(instances) = &instances {
            rows = rows.child(
                h_flex()
                    .gap_2()
                    .w_full()
                    .items_center()
                    .child(Select::new(instances).w_full())
                    .child(
                        Button::new("add-server")
                            .outline()
                            .label(t::modrinth::servers::add_server())
                            .on_click({
                                let servers = servers.clone();
                                let instances = instances.clone();
                                let data = data_for_dialog.clone();
                                move |_, window, cx| {
                                    let Some(instance) = instances.read(cx).selected_value().cloned() else {
                                        return;
                                    };
                                    let Some(server) = servers.first() else {
                                        return;
                                    };
                                    data.backend_handle.send(MessageToBackend::AddServer {
                                        id: instance.id,
                                        name: server.name.clone(),
                                        address: server.address.clone(),
                                    });
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            );
        }

        match &content {
            ModrinthServerContent::Modpack { project_id, project_name, .. } => {
                rows = rows.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(PandoraIcon::PackageOpen)
                        .child(div().child(t::modrinth::servers::required_content(project_name))),
                );
                rows = rows.child(
                    Button::new("new-instance")
                        .success()
                        .icon(PandoraIcon::Download)
                        .label(t::modrinth::servers::create_instance())
                        .on_click({
                            let data = data_for_dialog.clone();
                            let servers = servers.clone();
                            let server_name = server_name_for_dialog.clone();
                            let project_id = project_id.clone();
                            move |_, window, cx| {
                                crate::modals::modrinth_install::open_with_servers(
                                    server_name.clone(),
                                    project_id.clone(),
                                    ModrinthProjectType::Modpack,
                                    None,
                                    servers.clone(),
                                    &data,
                                    window,
                                    cx,
                                );
                            }
                        }),
                );
                if instances.is_some() {
                    rows = rows.child(
                        Button::new("install-into")
                            .outline()
                            .label(t::modrinth::servers::install_into())
                            .on_click({
                                let data = data_for_dialog.clone();
                                let servers = servers.clone();
                                let server_name = server_name_for_dialog.clone();
                                let project_id = project_id.clone();
                                let instances = instances.clone();
                                move |_, window, cx| {
                                    let Some(instances) = instances.as_ref() else {
                                        return;
                                    };
                                    let Some(instance) = instances.read(cx).selected_value().cloned() else {
                                        return;
                                    };
                                    crate::modals::modrinth_install::open_with_servers(
                                        server_name.clone(),
                                        project_id.clone(),
                                        ModrinthProjectType::Modpack,
                                        Some(instance.id),
                                        servers.clone(),
                                        &data,
                                        window,
                                        cx,
                                    );
                                }
                            }),
                    );
                }
            },
            ModrinthServerContent::Vanilla { recommended_game_version, .. } => {
                let label = match recommended_game_version {
                    Some(version) => t::modrinth::servers::vanilla_server(version),
                    None => t::modrinth::servers::vanilla_server_unknown().to_string(),
                };
                rows = rows.child(h_flex().gap_2().text_sm().child(PandoraIcon::Box).child(div().child(label)));
                rows = rows.child(
                    Button::new("new-instance")
                        .success()
                        .icon(PandoraIcon::Download)
                        .label(t::modrinth::servers::create_fabric_instance())
                        .disabled(recommended_game_version.is_none())
                        .on_click({
                            let data = data_for_dialog.clone();
                            let servers = servers.clone();
                            let server_name = server_name_for_dialog.clone();
                            let recommended_game_version = recommended_game_version.clone();
                            move |_, window, cx| {
                                let Some(version) = recommended_game_version.as_ref() else {
                                    return;
                                };
                                let content_install = ContentInstall {
                                    target: InstallTarget::NewInstance {
                                        name: Some(server_name.as_str().into()),
                                    },
                                    loader: Loader::Fabric,
                                    minecraft_version: version.as_ref().into(),
                                    files: [].into(),
                                    servers: servers.clone(),
                                };
                                window.close_dialog(cx);
                                root::start_install(content_install, &data.backend_handle, window, cx);
                            }
                        }),
                );
            },
        }


        dialog
            .title(server_name_for_dialog.clone())
            .child(rows)
            .footer(h_flex().w_full().justify_end().child(Button::new("close").label(t::common::ok()).on_click(|_, window, cx| {
                window.close_dialog(cx);
            })))
    });
}

fn skeleton_fallback() -> AnyElement {
    gpui_component::skeleton::Skeleton::new().rounded_lg().size_16().into_any_element()
}
