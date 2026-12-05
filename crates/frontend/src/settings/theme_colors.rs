use std::collections::HashMap;

use gpui::{prelude::FluentBuilder, *};
use gpui_component::{
    ActiveTheme, Theme, ThemeToken,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    v_flex,
};

use crate::{icon::PandoraIcon, interface_config::InterfaceConfig};

macro_rules! for_each_theme_color {
    ($macro:ident) => {
        $macro! {
            accent, accent_foreground, accordion, background, border,
            button, button_active, button_foreground, button_hover,
            button_danger, button_danger_active, button_danger_foreground, button_danger_hover,
            button_info, button_info_active, button_info_foreground, button_info_hover,
            button_primary, button_primary_active, button_primary_foreground, button_primary_hover,
            button_secondary, button_secondary_active, button_secondary_foreground, button_secondary_hover,
            button_success, button_success_active, button_success_foreground, button_success_hover,
            button_warning, button_warning_active, button_warning_foreground, button_warning_hover,
            group_box, group_box_foreground, caret,
            chart_1, chart_2, chart_3, chart_4, chart_5, chart_bullish, chart_bearish,
            danger, danger_active, danger_foreground, danger_hover,
            description_list_label, description_list_label_foreground,
            drag_border, drop_target, foreground,
            info, info_active, info_foreground, info_hover, input,
            link, link_active, link_hover,
            list, list_active, list_active_border, list_even, list_head, list_hover,
            muted, muted_foreground, popover, popover_foreground,
            primary, primary_active, primary_foreground, primary_hover,
            progress_bar, ring, scrollbar, scrollbar_thumb, scrollbar_thumb_hover,
            secondary, secondary_active, secondary_foreground, secondary_hover,
            selection,
            sidebar, sidebar_accent, sidebar_accent_foreground, sidebar_border, sidebar_foreground, sidebar_primary, sidebar_primary_foreground,
            skeleton, slider_bar, slider_thumb,
            success, success_foreground, success_hover, success_active,
            switch, switch_thumb,
            tab, tab_active, tab_active_foreground, tab_bar, tab_bar_segmented, tab_foreground,
            table, table_active, table_active_border, table_even, table_head, table_head_foreground, table_foot, table_foot_foreground, table_hover, table_row_border,
            title_bar, title_bar_border, status_bar, status_bar_border, tiles,
            warning, warning_active, warning_hover, warning_foreground,
            overlay, window_border,
            red, red_light, green, green_light, blue, blue_light, yellow, yellow_light, magenta, magenta_light, cyan, cyan_light,
        }
    };
}

macro_rules! theme_color_names {
    ($($field:ident),+ $(,)?) => {
        pub const THEME_COLOR_NAMES: &[&'static str] = &[$(stringify!($field)),+];
    };
}
for_each_theme_color!(theme_color_names);

macro_rules! theme_color_get {
    ($($field:ident),+ $(,)?) => {
        fn theme_color(theme: &Theme, name: &str) -> Option<Hsla> {
            match name {
                $(stringify!($field) => Some(theme.colors.$field),)+
                _ => None,
            }
        }
    };
}
for_each_theme_color!(theme_color_get);

macro_rules! theme_color_apply {
    ($($field:ident),+ $(,)?) => {
        fn apply_override(theme: &mut Theme, name: &str, color: Hsla) {
            match name {
                $(stringify!($field) => {
                    theme.colors.$field = color;
                    theme.tokens.$field = ThemeToken::from(color);
                },)+
                _ => {},
            }
        }
    };
}
for_each_theme_color!(theme_color_apply);

pub fn apply_theme_color_overrides(theme: &mut Theme, overrides: &HashMap<String, [u8; 4]>) {
    for (name, rgba) in overrides {
        apply_override(theme, name, hsla_from_u8s(*rgba));
    }
}

fn hsla_from_u8s(rgba: [u8; 4]) -> Hsla {
    Rgba {
        r: rgba[0] as f32 / 255.0,
        g: rgba[1] as f32 / 255.0,
        b: rgba[2] as f32 / 255.0,
        a: rgba[3] as f32 / 255.0,
    }
    .into()
}

fn u8s_from_hsla(color: Hsla) -> [u8; 4] {
    let rgba: Rgba = color.into();
    [
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn humanize(field: &str) -> String {
    let mut result = field.replace('_', " ");
    if let Some(first) = result.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    result
}

fn current_override(cx: &App, field: &str) -> Option<[u8; 4]> {
    InterfaceConfig::get(cx).theme_color_overrides.get(field).copied()
}

fn current_color_u8s(cx: &App, field: &str) -> [u8; 4] {
    if let Some(override_rgba) = current_override(cx, field) {
        return override_rgba;
    }
    theme_color(cx.theme(), field).map(u8s_from_hsla).unwrap_or([0, 0, 0, 255])
}

const CHANNELS: [&'static str; 4] = ["R", "G", "B", "A"];

pub struct ThemeColorsEditor {
    search_state: Entity<InputState>,
    query: String,
}

impl ThemeColorsEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_state = cx.new(|cx| InputState::new(window, cx).placeholder(t::common::search()));

        cx.subscribe(&search_state, |this: &mut Self, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.query = this.search_state.read(cx).value().to_string();
                cx.notify();
            }
        })
        .detach();

        Self {
            search_state,
            query: String::new(),
        }
    }
}

impl Render for ThemeColorsEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = casefold::simple_fold(self.query.clone());

        let matching: Vec<usize> = THEME_COLOR_NAMES
            .iter()
            .enumerate()
            .filter(|(_, field)| {
                let field = *field;
                query.is_empty() || casefold::simple_fold(humanize(field)).contains(&*query) || field.contains(&*query)
            })
            .map(|(index, _)| index)
            .collect();

        let mut rows = Vec::with_capacity(matching.len());
        for field_ix in matching {
            rows.push(render_color_row(field_ix, window, cx));
        }

        v_flex()
            .w_full()
            .gap_3()
            .child(Input::new(&self.search_state).prefix(PandoraIcon::Search).w_full())
            .when(rows.is_empty(), |this| {
                this.child(div().text_sm().text_color(cx.theme().muted_foreground).child(t::common::no_results()))
            })
            .children(rows)
    }
}

fn render_color_row(field_ix: usize, window: &mut Window, cx: &mut Context<ThemeColorsEditor>) -> AnyElement {
    let field = THEME_COLOR_NAMES[field_ix];
    let rgba = current_color_u8s(cx, field);
    let overridden = current_override(cx, field).is_some();
    let swatch_color = hsla_from_u8s(rgba);

    let mut sliders = Vec::with_capacity(4);
    for channel in 0..4 {
        let state = window.use_keyed_state(("theme-color-slider", field_ix * 4 + channel), cx, |_, _| {
            SliderState::new().min(0.0).max(255.0).step(1.0).default_value(rgba[channel] as f32)
        });

        sliders.push(state);
    }

    // Subscribe each slider exactly once. `use_keyed_state` returns the existing entity
    // on subsequent renders; we use a separate marker keyed state to subscribe one time.
    for channel in 0..4 {
        let subscribed =
            window.use_keyed_state(("theme-color-slider-subscribed", field_ix * 4 + channel), cx, |_, _| false);
        if !*subscribed.read(cx) {
            subscribed.update(cx, |flag, _| *flag = true);
            let sliders_for_sub: [Entity<SliderState>; 4] = [
                sliders[0].clone(),
                sliders[1].clone(),
                sliders[2].clone(),
                sliders[3].clone(),
            ];
            cx.subscribe_in(&sliders[channel], window, move |_, _, event: &SliderEvent, _window, cx| {
                if !matches!(event, SliderEvent::Change(_) | SliderEvent::Release(_)) {
                    return;
                }
                let mut rgba = [0u8; 4];
                for (index, slider) in sliders_for_sub.iter().enumerate() {
                    rgba[index] = match slider.read(cx).value() {
                        SliderValue::Single(value) => value.round().clamp(0.0, 255.0) as u8,
                        SliderValue::Range(value, _) => value.round().clamp(0.0, 255.0) as u8,
                    };
                }
                InterfaceConfig::get_mut(cx).theme_color_overrides.insert(field.to_string(), rgba);
                InterfaceConfig::apply_theme(cx, false);
                cx.notify();
            })
            .detach();
        }
    }

    let label = humanize(field);

    let mut slider_elements = Vec::with_capacity(4);
    for channel in 0..4 {
        let value = match sliders[channel].read(cx).value() {
            SliderValue::Single(value) => value.round().clamp(0.0, 255.0) as u8,
            SliderValue::Range(value, _) => value.round().clamp(0.0, 255.0) as u8,
        };
        slider_elements.push(
            h_flex()
                .id(("theme-color-channel", field_ix * 4 + channel))
                .gap_1()
                .items_center()
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(CHANNELS[channel]))
                .child(Slider::new(&sliders[channel]).w(px(72.0)))
                .child(div().text_xs().w(px(22.0)).child(format!("{}", value))),
        );
    }

    let mut row = h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            div()
                .id(("theme-color-swatch", field_ix))
                .w(px(28.0))
                .h(px(20.0))
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .bg(swatch_color),
        )
        .child(div().w(px(150.0)).text_sm().overflow_x_hidden().whitespace_nowrap().child(label))
        .child(h_flex().flex_1().flex_wrap().gap_2().children(slider_elements));

    if overridden {
        let sliders_for_reset: [Entity<SliderState>; 4] = [
            sliders[0].clone(),
            sliders[1].clone(),
            sliders[2].clone(),
            sliders[3].clone(),
        ];
        row = row.child(
            Button::new(("theme-color-reset", field_ix))
                .ghost()
                .icon(PandoraIcon::Close)
                .tooltip(t::common::reset())
                .on_click(move |_, window, cx| {
                    InterfaceConfig::get_mut(cx).theme_color_overrides.remove(field);
                    InterfaceConfig::apply_theme(cx, false);
                    let base = theme_color(cx.theme(), field).map(u8s_from_hsla).unwrap_or([0, 0, 0, 255]);
                    for (channel, slider) in sliders_for_reset.iter().enumerate() {
                        slider.update(cx, |state, cx| {
                            state.set_value(base[channel] as f32, window, cx);
                        });
                    }
                }),
        );
    }

    row.into_any_element()
}
