use std::sync::Arc;

use bridge::{handle::BackendHandle, instance::InstanceID, message::MessageToBackend};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, WindowExt,
    button::{Button, ButtonVariants},
    dialog::Dialog,
    h_flex, v_flex,
};

struct AutomodpackFingerprintModalState {
    id: InstanceID,
    server_address: Arc<str>,
    fingerprint: Arc<str>,
    previous_fingerprint: Option<Arc<str>>,
    backend_handle: BackendHandle,
    decided: bool,
}

impl AutomodpackFingerprintModalState {
    fn decide(&mut self, trusted: bool) {
        if self.decided {
            return;
        }
        self.decided = true;
        if trusted {
            self.backend_handle.send(MessageToBackend::AutomodpackTrustFingerprint {
                id: self.id,
                fingerprint: self.fingerprint.clone(),
            });
        } else {
            self.backend_handle.send(MessageToBackend::AutomodpackRejectFingerprint { id: self.id });
        }
    }

    fn render(&mut self, modal: Dialog, _window: &mut Window, cx: &mut Context<Self>) -> Dialog {
        let changed = self
            .previous_fingerprint
            .as_deref()
            .is_some_and(|previous| previous != self.fingerprint.as_ref());

        let mut content = v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .child(t::automodpack::fingerprint::connecting(self.server_address.as_ref())),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t::automodpack::fingerprint::certificate()),
                    )
                    .child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(cx.theme().muted)
                            .font_family("monospace")
                            .text_sm()
                            .child(self.fingerprint.to_string()),
                    ),
            );

        if changed {
            content = content.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(t::automodpack::fingerprint::changed()),
            );
        } else {
            content = content.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t::automodpack::fingerprint::first_connect()),
            );
        }

        modal
            .title(t::automodpack::fingerprint::title())
            .overlay_closable(false)
            .keyboard(false)
            .close_button(false)
            .on_close(cx.listener(|this, _, window, cx| {
                this.decide(false);
                window.close_dialog(cx);
            }))
            .child(content)
            .footer(
                h_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        Button::new("automodpack-reject")
                            .flex_1()
                            .label(t::common::cancel())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.decide(false);
                                window.close_dialog(cx);
                            })),
                    )
                    .child(
                        Button::new("automodpack-trust")
                            .flex_1()
                            .primary()
                            .label(t::automodpack::fingerprint::trust())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.decide(true);
                                window.close_dialog(cx);
                            })),
                    ),
            )
    }
}

pub fn open_automodpack_fingerprint(
    id: InstanceID,
    server_address: Arc<str>,
    fingerprint: Arc<str>,
    previous_fingerprint: Option<Arc<str>>,
    backend_handle: BackendHandle,
    window: &mut Window,
    cx: &mut App,
) {
    let state = cx.new(|_| AutomodpackFingerprintModalState {
        id,
        server_address,
        fingerprint,
        previous_fingerprint,
        backend_handle,
        decided: false,
    });

    window.open_dialog(cx, move |modal, window, cx| {
        cx.update_entity(&state, |state, cx| state.render(modal, window, cx))
    });
}
