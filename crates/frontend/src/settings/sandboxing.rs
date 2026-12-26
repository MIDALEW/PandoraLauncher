use std::rc::Rc;

use bridge::{handle::BackendHandle, message::MessageToBackend};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputState},
    switch::Switch,
    v_flex,
};
use schema::instance::{InstanceSandboxSettings, SandboxPathRule, SandboxPermission};

use crate::{
    component::sandbox_permissions::{permission_from_flags, permission_short_label},
    icon::PandoraIcon,
    interface_config::InterfaceConfig,
    settings::{SettingGroup, SettingItem, SettingItemWidget, SettingPage, SettingsRoot},
};

/// The R/W/X selection for a path that is about to be added.
struct SandboxPathDraft {
    read: bool,
    write: bool,
    exec: bool,
}

impl Default for SandboxPathDraft {
    fn default() -> Self {
        Self {
            read: true,
            write: true,
            exec: false,
        }
    }
}

impl SandboxPathDraft {
    fn permission(&self) -> SandboxPermission {
        permission_from_flags(self.read, self.write, self.exec)
    }
}

pub(super) fn create_page(backend_handle: BackendHandle) -> SettingPage {
    SettingPage {
        title: t::settings::sandboxing,
        groups: vec![SettingGroup {
            title: None,
            items: vec![
                SettingItem {
                    title: t::settings::general::general::sandbox_all_instances,
                    description: t::settings::general::general::sandbox_all_instances_desc,
                    widget: SettingItemWidget::Any(Rc::new(move |_, cx| {
                        let value = InterfaceConfig::get(cx).sandbox_all_instances;
                        let backend_handle = backend_handle.clone();
                        Switch::new("switch-sandbox-all-instances")
                            .checked(value)
                            .on_click(move |val, _, cx| {
                                InterfaceConfig::get_mut(cx).sandbox_all_instances = *val;
                                backend_handle.send(MessageToBackend::SetGlobalSandboxing {
                                    sandbox_all_instances: *val,
                                });
                                cx.refresh_windows();
                            })
                            .into_any_element()
                    })),
                    ..Default::default()
                },
                SettingItem {
                    title: t::instance::security::sandbox_network,
                    description: t::instance::security::sandbox_network::tooltip,
                    widget: SettingItemWidget::Backend(Rc::new(|backend, _, cx| {
                        Switch::new("switch-sandbox-defaults-network")
                            .checked(backend.sandbox_defaults.allow_network)
                            .on_click(cx.listener(|root, value, _, cx| {
                                let value = *value;
                                root.update_sandbox_defaults(cx, |defaults| defaults.allow_network = value);
                            }))
                            .into_any_element()
                    })),
                    ..Default::default()
                },
                SettingItem {
                    title: t::instance::security::sandbox_default_rules,
                    description: t::instance::security::sandbox_default_rules::tooltip,
                    widget: SettingItemWidget::Backend(Rc::new(|backend, _, cx| {
                        Switch::new("switch-sandbox-defaults-rules")
                            .checked(backend.sandbox_defaults.default_rules)
                            .on_click(cx.listener(|root, value, _, cx| {
                                let value = *value;
                                root.update_sandbox_defaults(cx, |defaults| defaults.default_rules = value);
                            }))
                            .into_any_element()
                    })),
                    ..Default::default()
                },
                SettingItem {
                    title: t::instance::security::sandbox_default_deny,
                    description: t::instance::security::sandbox_default_deny::tooltip,
                    widget: SettingItemWidget::Backend(Rc::new(|backend, _, cx| {
                        Switch::new("switch-sandbox-defaults-deny")
                            .checked(backend.sandbox_defaults.default_deny)
                            .on_click(cx.listener(|root, value, _, cx| {
                                let value = *value;
                                root.update_sandbox_defaults(cx, |defaults| defaults.default_deny = value);
                            }))
                            .into_any_element()
                    })),
                    ..Default::default()
                },
                SettingItem {
                    title: t::instance::security::sandbox_allow_minecraft_paths,
                    description: t::instance::security::sandbox_allow_minecraft_paths::tooltip,
                    widget: SettingItemWidget::Backend(Rc::new(|backend, _, cx| {
                        Switch::new("switch-sandbox-defaults-minecraft-paths")
                            .checked(backend.sandbox_defaults.allow_minecraft_paths)
                            .on_click(cx.listener(|root, value, _, cx| {
                                let value = *value;
                                root.update_sandbox_defaults(cx, |defaults| {
                                    defaults.allow_minecraft_paths = value;
                                });
                            }))
                            .into_any_element()
                    })),
                    ..Default::default()
                },
                SettingItem {
                    title: t::instance::security::sandbox_allowed_paths,
                    description: t::settings::sandboxing::allowed_paths_desc,
                    widget: SettingItemWidget::BackendFullWidth(Rc::new(|backend, window, cx| {
                        render_allowed_paths(&backend.sandbox_defaults, window, cx)
                    })),
                    ..Default::default()
                },
            ]
            .into(),
            searched_items: None,
        }]
        .into(),
        searched_groups: None,
    }
}

fn add_path(defaults: &mut InstanceSandboxSettings, path: String, permission: SandboxPermission) {
    if let Some(existing) = defaults.allowed_paths.iter_mut().find(|rule| &*rule.path == path) {
        existing.permission = permission;
    } else {
        defaults.allowed_paths.push(SandboxPathRule {
            path: path.into(),
            permission,
        });
    }
}

fn render_allowed_paths(
    defaults: &InstanceSandboxSettings,
    window: &mut Window,
    cx: &mut Context<SettingsRoot>,
) -> AnyElement {
    let input = window.use_keyed_state("settings-sandbox-path-input", cx, |window, cx| {
        InputState::new(window, cx).placeholder(t::instance::security::sandbox_enter_path())
    });
    let draft = window.use_keyed_state("settings-sandbox-path-draft", cx, |_, _| SandboxPathDraft::default());

    let (read, write, exec) = {
        let draft = draft.read(cx);
        (draft.read, draft.write, draft.exec)
    };
    let border = cx.theme().border;
    let badge_bg = cx.theme().secondary;
    let badge_fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;

    let mut rows = Vec::with_capacity(defaults.allowed_paths.len());
    for rule in &defaults.allowed_paths {
        let path = rule.path.clone();
        let permission = rule.permission;
        rows.push(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .px_2()
                .py_1p5()
                .border_1()
                .border_color(border)
                .rounded_md()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_sm()
                        .child(SharedString::from(path.to_string())),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(badge_bg)
                        .text_color(badge_fg)
                        .text_xs()
                        .font_medium()
                        .child(permission_short_label(permission)),
                )
                .child(
                    Button::new(format!("settings_sandbox_remove_path_{}", path))
                        .icon(PandoraIcon::Trash2)
                        .ghost()
                        .small()
                        .tooltip(t::common::remove())
                        .on_click(cx.listener(move |root, _, _, cx| {
                            let path = path.clone();
                            root.update_sandbox_defaults(cx, |defaults| {
                                defaults.allowed_paths.retain(|rule| rule.path != path);
                            });
                        })),
                )
                .into_any_element(),
        );
    }

    if rows.is_empty() {
        rows.push(
            div()
                .text_xs()
                .text_color(muted)
                .child(t::instance::security::sandbox_no_paths())
                .into_any_element(),
        );
    }

    let toggle =
        |id: &'static str, label: &'static str, tooltip: &'static str, active: bool, set: fn(&mut SandboxPathDraft)| {
            let mut button = Button::new(id).label(label).small().tooltip(tooltip);
            if active {
                button = button.success();
            }
            let draft = draft.clone();
            button
                .on_click(cx.listener(move |_, _, _, cx| {
                    draft.update(cx, |draft, cx| {
                        set(draft);
                        cx.notify();
                    });
                }))
                .into_any_element()
        };

    let permission_buttons = h_flex()
        .gap_1()
        .child(toggle("settings_sandbox_new_perm_read", "R", "Read", read, |draft| {
            draft.read = !draft.read;
        }))
        .child(toggle("settings_sandbox_new_perm_write", "W", "Write", write, |draft| {
            draft.write = !draft.write;
        }))
        .child(toggle("settings_sandbox_new_perm_exec", "X", "Execute", exec, |draft| {
            draft.exec = !draft.exec;
        }));

    let picker_draft = draft.clone();
    let choose_path = Button::new("settings_sandbox_choose_path")
        .icon(PandoraIcon::Folder)
        .ghost()
        .small()
        .tooltip(t::instance::security::sandbox_choose_path())
        .on_click(cx.listener(move |root, _, window, cx| {
            let permission = picker_draft.read(cx).permission();
            root.select_file(
                t::instance::security::sandbox_choose_path(),
                move |root, path, cx| {
                    if let Some(path) = path {
                        root.update_sandbox_defaults(cx, |defaults| {
                            add_path(defaults, path.to_string_lossy().to_string(), permission);
                        });
                    }
                },
                window,
                cx,
            );
        }));

    let add_draft = draft.clone();
    let add_input = input.clone();
    let add_path_button = Button::new("settings_sandbox_add_path").label(t::common::add()).on_click(cx.listener(
        move |root, _, window, cx| {
            let value = add_input.read(cx).value().to_string();
            if value.trim().is_empty() {
                return;
            }
            let permission = add_draft.read(cx).permission();
            root.update_sandbox_defaults(cx, |defaults| add_path(defaults, value, permission));
            add_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
        },
    ));

    v_flex()
        .gap_1()
        .children(rows)
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&input)))
                .child(permission_buttons)
                .child(choose_path)
                .child(add_path_button),
        )
        .into_any_element()
}
