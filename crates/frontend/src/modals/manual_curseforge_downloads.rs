use std::{collections::HashSet, path::PathBuf, sync::Arc, time::Duration};

use bridge::{
    manual_download::{ManualCurseforgeDownload, ManualCurseforgeDownloadRequest},
    message::MessageToBackend,
    notify_signal::KeepAliveNotifySignal,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::Dialog,
    h_flex,
    scroll::ScrollableElement,
    v_flex,
};

use crate::{
    component::{path_label::PathLabel, shrinking_text::ShrinkingText},
    entity::DataEntities,
    icon::PandoraIcon,
    interface_config::InterfaceConfig,
};

struct ManualCurseforgeDownloadsDialog {
    files: Arc<[ManualCurseforgeDownload]>,
    download_dir_send: Option<tokio::sync::oneshot::Sender<Arc<std::path::Path>>>,
    completed: HashSet<[u8; 20]>,
    download_path_valid: bool,
    download_path: PathLabel,
    cancelled: bool,
    scroll_handle: UniformListScrollHandle,
    launches: Vec<crate::browser::BrowserLaunch>,
    auto_open_on_start: bool,
    close_when_launched: bool,
    backend_handle: bridge::handle::BackendHandle,
    _frontend_alive: KeepAliveNotifySignal,
}

pub fn open(request: ManualCurseforgeDownloadRequest, data: &DataEntities, window: &mut Window, cx: &mut App) {
    let mut auto_start_watching = false;
    let directory = if let Some(saved) = InterfaceConfig::get(cx).manual_curseforge_downloads_dir.as_ref() {
        if saved.is_dir() {
            auto_start_watching = true;
            saved.clone()
        } else {
            let mut directory = directories::UserDirs::new()
                .and_then(|dirs| dirs.download_dir().map(PathBuf::from))
                .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.home_dir().join("Downloads")))
                .unwrap_or(PathBuf::from("."));
            if let Ok(canonicalize) = directory.canonicalize() {
                directory = canonicalize;
            }
            directory
        }
    } else {
        let mut directory = directories::UserDirs::new()
            .and_then(|dirs| dirs.download_dir().map(PathBuf::from))
            .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.home_dir().join("Downloads")))
            .unwrap_or(PathBuf::from("."));
        if let Ok(canonicalize) = directory.canonicalize() {
            directory = canonicalize;
        }
        directory
    };

    let download_path_valid = directory.is_dir();

    let dialog = cx.new(|_| ManualCurseforgeDownloadsDialog {
        files: request.initial_files.clone(),
        download_dir_send: Some(request.download_dir_send),
        completed: Default::default(),
        download_path_valid,
        download_path: PathLabel::new(directory, download_path_valid),
        cancelled: false,
        scroll_handle: UniformListScrollHandle::new(),
        launches: Vec::new(),
        auto_open_on_start: request.auto_open,
        close_when_launched: false,
        backend_handle: data.backend_handle.clone(),
        _frontend_alive: request.frontend_alive,
    });

    if auto_start_watching {
        dialog.update(cx, |this, cx| {
            this.start_watching(cx);
        });
    }

    let modal_open = KeepAliveNotifySignal::new();
    let modal_open_handle = modal_open.create_handle();
    window.open_dialog(cx, {
        let dialog = dialog.clone();
        move |modal, window, cx| {
            dialog.update(cx, |this, cx| {
                _ = &modal_open;
                this.render(modal, window, cx)
            })
        }
    });

    let mut finished_recv = request.finished_recv;
    let mut add_files_recv = request.add_files_recv;
    let backend_alive = request.backend_alive;
    dialog.update(cx, move |_, cx| {
        cx.spawn(async move |dialog, cx| {
            loop {
                tokio::select! {
                    recv = finished_recv.recv() => {
                        let Some(hash) = recv else {
                            break;
                        };

                        _ = dialog.update(cx, |this, cx| {
                            this.completed.insert(hash);
                            if this.files.iter().all(|file| this.completed.contains(&file.sha1)) {
                                let close_download_tab = InterfaceConfig::get(cx).close_download_tab;
                                let mut launches = std::mem::take(&mut this.launches);
                                if launches.is_empty() {
                                    // The session can finish before open_all()
                                    // has stored its BrowserLaunch. Close once it arrives.
                                    this.close_when_launched = true;
                                } else {
                                    cx.spawn(async move |_, _| {
                                        ManualCurseforgeDownloadsDialog::close_launches(&mut launches, close_download_tab).await;
                                    }).detach();
                                }
                            }
                            cx.notify();
                        });
                    },
                    add_files = add_files_recv.recv() => {
                        let Some((new_files, auto_open)) = add_files else {
                            break;
                        };

                        _ = dialog.update(cx, |this, cx| {
                            for new_file in &new_files {
                                this.completed.remove(&new_file.sha1);
                            }

                            let mut files = this.files.to_vec();
                            files.extend(new_files);
                            this.files = files.into();

                            if auto_open {
                                this.open_all(cx);
                            }

                            cx.notify();
                        });
                    },
                    _ = backend_alive.await_notification() => {
                        break;
                    },
                    _ = modal_open_handle.await_notification() => {
                        break;
                    },
                }
            }
            _ = dialog.update(cx, |this, cx| {
                this.cancelled = true;
                cx.notify();
            });
        })
        .detach();
    });
}

impl ManualCurseforgeDownloadsDialog {
    async fn close_launches(launches: &mut [crate::browser::BrowserLaunch], close_download_tab: bool) {
        if close_download_tab {
            for launch in launches.iter() {
                launch.close_tabs().await;
            }
        }
        for launch in launches.iter_mut() {
            launch.close_window_if_owned();
        }
    }

    fn start_watching(&mut self, cx: &mut Context<Self>) {
        if self.download_dir_send.is_none() {
            return;
        }

        let directory = self.download_path.path();
        self.download_path_valid = directory.is_dir();
        if !self.download_path_valid {
            return;
        }

        InterfaceConfig::get_mut(cx).manual_curseforge_downloads_dir = Some(directory.to_path_buf());

        if let Some(send) = self.download_dir_send.take() {
            if send.send(directory).is_err() {
                self.cancelled = true;
            }
        }

        if self.auto_open_on_start {
            self.auto_open_on_start = false;
            self.open_all(cx);
        }

        cx.notify();
    }

    fn download_dir(&self) -> Option<PathBuf> {
        Some(self.download_path.path().to_path_buf())
    }

    fn open_all(&mut self, cx: &mut Context<Self>) {
        let close_download_tab = InterfaceConfig::get(cx).close_download_tab;
        let download_dir = self.download_dir();
        let backend_handle = self.backend_handle.clone();
        let pending: Vec<ManualCurseforgeDownload> =
            self.files.iter().filter(|file| !self.completed.contains(&file.sha1)).cloned().collect();
        let urls: Vec<String> = pending.iter().map(|file| file.page_url.to_string()).collect();

        if urls.is_empty() {
            return;
        }

        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let url_refs: Vec<&str> = urls.iter().map(|url| url.as_str()).collect();
            let launches =
                crate::browser::open_download_pages(&url_refs, download_dir.clone(), executor.clone(), true).await;
            let close_now = this
                .update(cx, |this, _| {
                    let close = this.close_when_launched;
                    this.close_when_launched = false;
                    close
                })
                .unwrap_or(false);
            _ = this.update(cx, |this, cx| {
                this.launches.extend(launches);
                cx.notify();
            });

            if close_now {
                let mut to_close = this
                    .update(cx, |this, cx| {
                        let launches = std::mem::take(&mut this.launches);
                        cx.notify();
                        launches
                    })
                    .unwrap_or_default();
                Self::close_launches(&mut to_close, close_download_tab).await;
            }

            // The filesystem watcher normally imports the file, but do an
            // explicit scan as a fallback in case an event is missed (or the
            // browser saved to a slightly different location).
            let Some(download_dir) = download_dir else {
                return;
            };
            let expected_sizes: Vec<u64> = pending.iter().map(|file| file.size).collect();
            // Snapshot existing files before browser finishes downloading so we don't
            // mistakenly consider untouched leftover files from prior sessions.
            let mut snapshot: HashSet<(PathBuf, u64)> = HashSet::default();
            if let Ok(entries) = std::fs::read_dir(&download_dir) {
                for entry in entries.flatten() {
                    if let Ok(metadata) = entry.metadata() {
                        snapshot.insert((entry.path(), metadata.len()));
                    }
                }
            }

            let mut scanned: HashSet<PathBuf> = HashSet::default();

            for _ in 0..240 {
                executor.timer(Duration::from_millis(500)).await;

                if let Ok(entries) = std::fs::read_dir(&download_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if scanned.contains(&path) {
                            continue;
                        }
                        let Ok(metadata) = entry.metadata() else {
                            continue;
                        };
                        let len = metadata.len();
                        if snapshot.contains(&(path.clone(), len)) {
                            // File existed before the download session started and its size hasn't changed
                            continue;
                        }
                        if expected_sizes.contains(&len) {
                            scanned.insert(path.clone());
                            log::info!("Detected downloaded file for manual CurseForge session: {}", path.display());
                            backend_handle.send(MessageToBackend::ScanManualCurseforgeDownload { path });
                        }
                    }
                }

                let all_done = this
                    .update(cx, |this, _| this.files.iter().all(|file| this.completed.contains(&file.sha1)))
                    .unwrap_or(false);
                if all_done {
                    break;
                }
            }
        })
        .detach();
    }

    fn render(&mut self, modal: Dialog, window: &mut Window, cx: &mut Context<Self>) -> Dialog {
        if self.cancelled {
            window.close_dialog(cx);
            return modal;
        }

        if self.download_dir_send.is_some() {
            let select_folder = cx.listener(|_this, _: &ClickEvent, _, cx| {
                let options = PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(t::instance::content::manual_curseforge_downloads::choose_folder().into()),
                };
                let receiver = cx.prompt_for_paths(options);
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(Some(mut paths))) = receiver.await else {
                        return;
                    };
                    let Some(path) = paths.pop() else {
                        return;
                    };
                    _ = this.update(cx, |this, cx| {
                        this.download_path_valid = path.is_dir();
                        this.download_path = PathLabel::new(path, this.download_path_valid);
                        cx.notify();
                    });
                })
                .detach();
            });

            let start_watching = cx.listener(|this, _: &ClickEvent, _, cx| {
                this.start_watching(cx);
            });
            return modal.title(t::instance::content::manual_curseforge_downloads::title()).child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .min_w_0()
                    .line_height(rems(1.2))
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .child(t::instance::content::manual_curseforge_downloads::description()),
                    )
                    .child(self.download_path.button("choose-folder").on_click(select_folder))
                    // todo: translate
                    .child(
                        h_flex()
                            .gap_2()
                            .w_full()
                            .child(Button::new("skip").flex_1().warning().label(t::common::skip()).on_click(
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                },
                            ))
                            .child(
                                Button::new("start")
                                    .flex_1()
                                    .success()
                                    .label(t::common::cont())
                                    .disabled(!self.download_path_valid)
                                    .on_click(start_watching),
                            ),
                    ),
            );
        }

        let max_list_height = window.viewport_size().height * 0.55;
        let list_height = px(self.files.len() as f32 * 48.0 + 4.0).min(max_list_height);
        let show_auto_close_note = InterfaceConfig::get(cx).close_download_tab;
        let open_all = cx.listener(|this, _: &ClickEvent, _, cx| this.open_all(cx));

        let entity = cx.entity().downgrade();

        let uniform_list = uniform_list("files", self.files.len(), {
            let files = self.files.clone();
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let download_dir = this.download_dir();
                files[range.clone()]
                    .iter()
                    .map(|file| {
                        let completed = this.completed.contains(&file.sha1);
                        if completed {
                            div()
                                .flex_shrink_0()
                                .text_color(cx.theme().success)
                                .child(t::instance::content::manual_curseforge_downloads::downloaded())
                                .into_any_element()
                        } else {
                            let url = file.page_url.clone();
                            let entity = entity.clone();
                            let download_dir = download_dir.clone();
                            let open = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                let url = url.clone();
                                let entity = entity.clone();
                                let download_dir = download_dir.clone();
                                cx.spawn(async move |cx| {
                                    let launch = crate::browser::open_download_page(
                                        url.as_ref(),
                                        download_dir,
                                        cx.background_executor().clone(),
                                        true,
                                    )
                                    .await;
                                    _ = entity.update(cx, |this, _| {
                                        this.launches.push(launch);
                                    });
                                })
                                .detach();
                            };
                            h_flex()
                                .w_full()
                                .gap_2()
                                .px_2()
                                .items_center()
                                .child(
                                    v_flex()
                                        .whitespace_nowrap()
                                        .overflow_x_hidden()
                                        .flex_1()
                                        .child(SharedString::from(&file.name))
                                        .child(
                                            div()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(ShrinkingText::new(SharedString::from(&file.filename))),
                                        ),
                                )
                                .child(Button::new("open").icon(PandoraIcon::ExternalLink).on_click(open))
                                .h_12()
                                .into_any_element()
                        }
                    })
                    .collect::<Vec<gpui::AnyElement>>()
            })
        })
        .track_scroll(&self.scroll_handle)
        .size_full();

        let elements = div()
            .border_1()
            .rounded(cx.theme().radius_lg)
            .border_color(cx.theme().border)
            .w_full()
            .h(list_height)
            .child(uniform_list)
            .vertical_scrollbar(&self.scroll_handle);

        modal
            .title(t::instance::content::manual_curseforge_downloads::title())
            .child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .min_w_0()
                    .line_height(rems(1.2))
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .child(t::instance::content::manual_curseforge_downloads::description()),
                    )
                    .when(show_auto_close_note, |this| {
                        this.child(
                            div()
                                .w_full()
                                .whitespace_normal()
                                .text_color(cx.theme().muted_foreground)
                                .child(t::instance::content::manual_curseforge_downloads::auto_close_note()),
                        )
                    })
                    .child(elements),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .w_full()
                    .child(Button::new("skip").flex_1().warning().label(t::common::skip()).on_click(
                        move |_, window, cx| {
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("open-all")
                            .flex_1()
                            .info()
                            .icon(PandoraIcon::ExternalLink)
                            .label(t::instance::content::manual_curseforge_downloads::open_all())
                            .on_click(open_all),
                    ),
            )
    }
}
