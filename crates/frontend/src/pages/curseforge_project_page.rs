use std::sync::Arc;

use bridge::{instance::{ContentFolder, InstanceID}, message::MessageToBackend, meta::MetadataRequest, modal_action::ModalAction};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, WindowExt, button::{Button, ButtonVariants}, h_flex, notification::NotificationType, skeleton::Skeleton, tab::{Tab, TabBar}, text::TextView, v_flex
};
use schema::{content::ContentSource, curseforge::{CurseforgeClassId, CurseforgeDescriptionRequest, CurseforgeDescriptionResult, CurseforgeModLoaderType, CurseforgeProject, CurseforgeProjectRequest}};
use strum::IntoEnumIterator;

use crate::{
    component::error_alert::ErrorAlert, entity::{
        DataEntities, instance::ContentStates, metadata::{AsMetadataResult, FrontendMetadata, FrontendMetadataResult, FrontendMetadataState}
    }, format_downloads, icon::PandoraIcon, pages::curseforge_page::{InstalledContent, PrimaryAction, get_primary_action}
};

pub struct CurseforgeProjectPage {
    data: DataEntities,
    project_id: u32,
    install_for: Option<InstanceID>,
    project: Option<Arc<CurseforgeProject>>,
    description: Option<Arc<str>>,
    error: Option<SharedString>,
    description_error: Option<SharedString>,
    active_tab: usize,
    can_install_latest: bool,
    specific_installed_content: enum_map::EnumMap<ContentFolder, Vec<InstalledContent>>,
    all_installed_content: Vec<InstalledContent>,
    content_states: Option<ContentStates>,
    _project_retry_task: Task<()>,
    _description_retry_task: Task<()>,
    _project_subscription: Option<Subscription>,
    _description_subscription: Option<Subscription>,
}

impl CurseforgeProjectPage {
    pub fn new(
        project_id: u32,
        install_for: Option<InstanceID>,
        data: &DataEntities,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut can_install_latest = false;
        let mut specific_installed_content: enum_map::EnumMap<ContentFolder, Vec<InstalledContent>> = Default::default();
        let mut all_installed_content = Vec::new();
        let mut content_states = None;

        if let Some(install_for) = install_for {
            if let Some(entry) = data.instances.read(cx).entries.get(&install_for) {
                let instance = entry.read(cx);
                let instance_content = instance.content.clone();
                content_states = Some(instance.content_states.clone());
                let loader = instance.configuration.loader;
                let minecraft_version = instance.configuration.minecraft_version;
                can_install_latest = instance.configuration.loader != schema::loader::Loader::Vanilla;

                for content_folder in ContentFolder::iter() {
                    if let Some(content) = instance_content[content_folder].read(cx) {
                        for summary in content.iter() {
                            let ContentSource::CurseforgeProject { project_id: other_project_id } = &summary.content_source else {
                                continue;
                            };

                            if project_id != *other_project_id {
                                continue;
                            }

                            let installed_content = InstalledContent {
                                content_id: summary.id,
                                status: summary.update.status_if_matches(loader, minecraft_version.as_str()),
                            };
                            all_installed_content.push(installed_content);
                            specific_installed_content[content_folder].push(installed_content);
                        }
                    }

                    let content = instance_content[content_folder].clone();
                    cx.observe(&content, move |page, entity, cx| {
                        let specific = &mut page.specific_installed_content[content_folder];

                        specific.clear();

                        if let Some(content) = entity.read(cx) {
                            for summary in content.iter() {
                                let ContentSource::CurseforgeProject { project_id: other_project_id } = &summary.content_source else {
                                    continue;
                                };

                                if project_id != *other_project_id {
                                    continue;
                                }

                                specific.push(InstalledContent {
                                    content_id: summary.id,
                                    status: summary.update.status_if_matches(loader, minecraft_version.as_str()),
                                });
                            }
                        }

                        page.all_installed_content.clear();
                        for content_folder in ContentFolder::iter() {
                            page.all_installed_content.extend_from_slice(page.specific_installed_content[content_folder].as_slice());
                        }
                    }).detach();
                }
            }
        }

        let mut page = Self {
            data: data.clone(),
            project_id,
            install_for,
            project: None,
            description: None,
            error: None,
            description_error: None,
            active_tab: 0,
            can_install_latest,
            specific_installed_content,
            all_installed_content,
            content_states,
            _project_retry_task: Task::ready(()),
            _description_retry_task: Task::ready(()),
            _project_subscription: None,
            _description_subscription: None,
        };
        page.fetch_project(cx);
        page.fetch_description(cx);
        page
    }

    fn get_primary_action(&self, cx: &App) -> PrimaryAction {
        let mut installed_content_by_project = rustc_hash::FxHashMap::default();
        if !self.all_installed_content.is_empty() {
            installed_content_by_project.insert(self.project_id, self.all_installed_content.clone());
        }
        get_primary_action(self.project_id, self.can_install_latest, &installed_content_by_project, cx)
    }

    fn fetch_project(&mut self, cx: &mut Context<Self>) {
        let request = MetadataRequest::CurseforgeProject(CurseforgeProjectRequest {
            project_id: self.project_id,
        });

        let state = FrontendMetadata::request(&self.data.metadata, request, cx);

        self._project_subscription = Some(cx.observe(&state, |page, state, cx| {
            page.update_project_from_metadata(state, cx);
            cx.notify();
        }));
        self.update_project_from_metadata(state, cx);
    }

    fn update_project_from_metadata(&mut self, state: Entity<FrontendMetadataState>, cx: &mut Context<Self>) {
        self.project = None;
        self.error = None;

        let result: FrontendMetadataResult<CurseforgeProject> = state.read(cx).result();
        match result {
            FrontendMetadataResult::Loading => {}
            FrontendMetadataResult::Loaded(project) => {
                self.project = Some(Arc::new(project.clone()));
            }
            FrontendMetadataResult::Error(error, alive) => {
                self.error = Some(error);

                if let Some(alive) = alive {
                    self._project_retry_task = cx.spawn(async move |page, cx| {
                        alive.await_notification().await;
                        let _ = page.update(cx, |page, cx| {
                            page.fetch_project(cx);
                            cx.notify();
                        });
                    });
                }
            }
        }
    }

    fn fetch_description(&mut self, cx: &mut Context<Self>) {
        let request = MetadataRequest::CurseforgeDescription(CurseforgeDescriptionRequest {
            project_id: self.project_id,
        });

        let state = FrontendMetadata::request(&self.data.metadata, request, cx);

        self._description_subscription = Some(cx.observe(&state, |page, state, cx| {
            page.update_description_from_metadata(state, cx);
            cx.notify();
        }));
        self.update_description_from_metadata(state, cx);
    }

    fn update_description_from_metadata(&mut self, state: Entity<FrontendMetadataState>, cx: &mut Context<Self>) {
        self.description = None;
        self.description_error = None;

        let result: FrontendMetadataResult<CurseforgeDescriptionResult> = state.read(cx).result();
        match result {
            FrontendMetadataResult::Loading => {}
            FrontendMetadataResult::Loaded(result) => {
                self.description = result.data.clone();
            }
            FrontendMetadataResult::Error(error, alive) => {
                self.description_error = Some(error);

                if let Some(alive) = alive {
                    self._description_retry_task = cx.spawn(async move |page, cx| {
                        alive.await_notification().await;
                        let _ = page.update(cx, |page, cx| {
                            page.fetch_description(cx);
                            cx.notify();
                        });
                    });
                }
            }
        }
    }
}

use crate::pages::page::Page;

impl Page for CurseforgeProjectPage {
    fn controls(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }

    fn scrollable(&self, _cx: &App) -> bool {
        true
    }
}

impl Render for CurseforgeProjectPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(content_states) = &self.content_states {
            content_states.observe_all();
        }

        let content: AnyElement = if let Some(error) = &self.error {
            v_flex()
                .p_4()
                .child(ErrorAlert::new(
                    t::instance::content::error_loading().into(),
                    error.clone(),
                ))
                .into_any_element()
        } else if let Some(project) = &self.project {
            let project = Arc::clone(project);

            let icon = if let Some(logo) = &project.logo && !logo.thumbnail_url.is_empty() {
                gpui::img(SharedUri::from(logo.thumbnail_url.clone()))
                    .with_fallback(|| Skeleton::new().rounded_lg().size_20().into_any_element())
            } else {
                gpui::img(ImageSource::Resource(Resource::Embedded(
                    "images/default_mod.png".into(),
                )))
                .with_fallback(|| Skeleton::new().rounded_lg().size_20().into_any_element())
            };

            let categories_el: Option<AnyElement> = {
                let text = project.categories.iter()
                    .filter(|category| !category.is_class)
                    .map(|category| category.name.as_ref())
                    .collect::<Vec<_>>()
                    .join(", ");

                if text.is_empty() {
                    None
                } else {
                    Some(h_flex()
                        .gap_1()
                        .text_sm()
                        .child(PandoraIcon::Tags)
                        .child(text)
                        .into_any_element())
                }
            };

            let stats = h_flex()
                .gap_4()
                .child(h_flex().gap_1()
                    .child(PandoraIcon::Download)
                    .child(format_downloads(project.download_count.unwrap_or(0))))
                .when_some(categories_el, |this, el| this.child(el));

            let info_bar = h_flex()
                .gap_4()
                .items_center()
                .text_sm()
                .child(stats);

            let mut link_row = h_flex().gap_1().flex_wrap();

            let install_button: AnyElement = {
                let data = self.data.clone();
                let install_for = self.install_for;
                let project_name: SharedString = project.name.to_string().into();

                let primary_action = if install_for.is_some() {
                    self.get_primary_action(cx)
                } else {
                    PrimaryAction::Install
                };

                Button::new("install_project")
                    .label(primary_action.text())
                    .icon(primary_action.icon())
                    .with_variant(primary_action.button_variant())
                    .my_auto()
                    .px_6()
                    .on_click({
                        let project = project.clone();
                        move |_, window, cx| {
                            let project_type = project.class_id
                                .map(CurseforgeClassId::from_u32)
                                .unwrap_or_default();

                            if project_type == CurseforgeClassId::Other {
                                window.push_notification(
                                    (NotificationType::Error, t::instance::content::install::unknown_type()),
                                    cx,
                                );
                                return;
                            }

                            match primary_action {
                                PrimaryAction::Install | PrimaryAction::Reinstall => {
                                    crate::modals::curseforge_install::open_for_project(
                                        &project,
                                        install_for,
                                        &data,
                                        window,
                                        cx,
                                    );
                                },
                                PrimaryAction::InstallLatest => {
                                    let Some(install_for) = install_for else {
                                        window.push_notification((NotificationType::Error, t::instance::unable_to_find()), cx);
                                        return;
                                    };

                                    let Some(entry) = data.instances.read(cx).entries.get(&install_for) else {
                                        window.push_notification((NotificationType::Error, t::instance::unable_to_find()), cx);
                                        return;
                                    };

                                    let instance = entry.read(cx);
                                    let loader = instance.configuration.loader;
                                    let minecraft_version = instance.configuration.minecraft_version;

                                    use bridge::install::{ContentDownload, ContentInstall, ContentInstallFile, InstallTarget};
                                    use schema::content::{ContentInstallReason, ContentSource};

                                    let content_install = ContentInstall {
                                        target: InstallTarget::Instance(instance.id),
                                        loader,
                                        minecraft_version,
                                        servers: [].into(),
                                        files: [
                                            ContentInstallFile {
                                                replace_old: None,
                                                path: bridge::install::ContentInstallPath::Automatic,
                                                download: ContentDownload::Curseforge {
                                                    project_id: project.id,
                                                    install_dependencies: true,
                                                },
                                                content_source: ContentSource::CurseforgeProject {
                                                    project_id: project.id,
                                                },
                                                reason: ContentInstallReason::Standalone,
                                            }
                                        ].into(),
                                    };

                                    crate::root::start_install(content_install, &data.backend_handle, window, cx);
                                },
                                PrimaryAction::CheckForUpdates => {
                                    let Some(install_for) = install_for else {
                                        return;
                                    };

                                    let modal_action = ModalAction::default();
                                    data.backend_handle.send(MessageToBackend::UpdateCheck {
                                        instance: install_for,
                                        modal_action: modal_action.clone(),
                                    });
                                    crate::modals::generic::show_notification(window, cx,
                                        t::instance::content::update::check::error().into(), modal_action);
                                },
                                PrimaryAction::ErrorCheckingForUpdates | PrimaryAction::UpToDate => {},
                                PrimaryAction::Update(ref ids) => {
                                    let Some(install_for) = install_for else {
                                        return;
                                    };

                                    for id in ids {
                                        let modal_action = ModalAction::default();
                                        data.backend_handle.send(MessageToBackend::UpdateContent {
                                            instance: install_for,
                                            content_id: *id,
                                            modal_action: modal_action.clone(),
                                        });
                                        crate::modals::generic::show_notification(window, cx,
                                            t::instance::content::update::error().into(), modal_action);
                                    }
                                },
                            }

                            let _ = project_name;
                        }
                    })
                    .into_any_element()
            };
            link_row = link_row.child(install_button);

            link_row = link_row.child(
                Button::new("curseforge_web")
                    .label(t::curseforge::name())
                    .icon(PandoraIcon::ExternalLink)
                    .info()
                    .on_click({
                        let url = project.links.website_url.clone();
                        move |_, _, cx| {
                            if !url.is_empty() {
                                cx.open_url(&url);
                            }
                        }
                    }),
            );

            if let Some(url) = &project.links.source_url {
                let url = url.clone();
                link_row = link_row.child(
                    Button::new("source")
                        .label(t::instance::content::links::source())
                        .icon(PandoraIcon::CodeXml)
                        .info()
                        .on_click(move |_, _, cx| { cx.open_url(&url); }),
                );
            }
            if let Some(url) = &project.links.issues_url {
                let url = url.clone();
                link_row = link_row.child(
                    Button::new("issues")
                        .label(t::instance::content::links::issues())
                        .icon(PandoraIcon::Bug)
                        .info()
                        .on_click(move |_, _, cx| { cx.open_url(&url); }),
                );
            }
            if let Some(url) = &project.links.wiki_url {
                let url = url.clone();
                link_row = link_row.child(
                    Button::new("wiki")
                        .label(t::instance::content::links::wiki())
                        .icon(PandoraIcon::BookOpen)
                        .info()
                        .on_click(move |_, _, cx| { cx.open_url(&url); }),
                );
            }

            let authors_el: Option<AnyElement> = if project.authors.is_empty() {
                None
            } else {
                let text = project.authors.iter()
                    .map(|author| author.name.as_ref())
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(h_flex()
                    .gap_1()
                    .text_sm()
                    .child(PandoraIcon::CircleUser)
                    .child(text)
                    .into_any_element())
            };

            let mut game_versions: Vec<&str> = project.latest_files_indexes.iter()
                .map(|index| index.game_version.as_str())
                .collect();
            game_versions.sort_unstable();
            game_versions.dedup();
            let versions_el: Option<AnyElement> = if game_versions.is_empty() {
                None
            } else {
                let text = if game_versions.len() <= 5 {
                    game_versions.join(", ")
                } else {
                    format!("{} – {} ({})", game_versions.first().copied().unwrap_or_default(), game_versions.last().copied().unwrap_or_default(), game_versions.len())
                };
                Some(h_flex()
                    .gap_1()
                    .text_sm()
                    .child(PandoraIcon::Layers)
                    .child(text)
                    .into_any_element())
            };

            let mut loaders: Vec<&'static str> = project.latest_files_indexes.iter()
                .filter_map(|index| index.mod_loader)
                .map(|loader| CurseforgeModLoaderType::from_u32(loader).pretty_name())
                .collect();
            loaders.sort_unstable();
            loaders.dedup();
            let loaders_el: Option<AnyElement> = if loaders.is_empty() {
                None
            } else {
                Some(h_flex()
                    .gap_1()
                    .text_sm()
                    .children(loaders.into_iter().map(|loader| {
                        h_flex().gap_1().child(loader).into_any_element()
                    }))
                    .into_any_element())
            };

            let info_el: AnyElement = h_flex().gap_4()
                .when_some(authors_el, |this, el| this.child(el))
                .when_some(versions_el, |this, el| this.child(el))
                .when_some(loaders_el, |this, el| this.child(el))
                .into_any_element();

            let gallery: Option<&[schema::curseforge::CurseforgeModAsset]> = {
                let s: &[schema::curseforge::CurseforgeModAsset] = project.screenshots.as_ref();
                if s.is_empty() { None } else { Some(s) }
            };
            let active_tab = if self.active_tab == 1 && gallery.is_some() { 1 } else { 0 };
            let tabs_el: AnyElement = TabBar::new("content_tabs").underline()
                .selected_index(active_tab)
                .on_click(cx.listener(|this, selected_index: &usize, _window, cx| {
                    this.active_tab = *selected_index;
                    cx.notify();
                }))
                .child(Tab::new().label(t::instance::content::tabs::description()))
                .when(gallery.is_some(), |this| {
                    this.child(Tab::new().label(t::instance::content::tabs::gallery()))
                })
                .into_any_element();

            let body_el: AnyElement = if active_tab == 1 {
                v_flex()
                    .mt_2().pt_2()
                    .child(h_flex()
                        .flex_wrap()
                        .gap_3()
                        .children(gallery.into_iter().flatten().enumerate().map(|(idx, img)| {
                            v_flex().rounded_lg().h_80()
                                .child(gpui::img(SharedUri::from(img.url.as_deref().unwrap_or_default()))
                                    .w_full()
                                    .h_72()
                                    .cursor_pointer()
                                    .rounded_t_lg()
                                    .id(("gallery_img", idx))
                                    .on_click({
                                        let url = img.url.clone().unwrap_or_default();
                                        move |_, _, cx| { cx.open_url(&url); }
                                    }))
                                .child(v_flex().p_1().max_w_full().min_w_0()
                                    .child(div().text_sm().child(SharedString::new(img.title.as_deref().unwrap_or_default())))
                                )
                        })))
                    .into_any_element()
            } else if let Some(description) = &self.description && !description.is_empty() {
                v_flex()
                    .child(TextView::html("cf_description", description.to_string()).gap_4())
                    .into_any_element()
            } else if let Some(description_error) = &self.description_error {
                v_flex()
                    .mt_2().pt_2()
                    .child(ErrorAlert::new(
                        t::instance::content::error_loading().into(),
                        description_error.clone(),
                    ))
                    .into_any_element()
            } else if self.description.is_some() {
                v_flex()
                    .mt_2().pt_2()
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t::instance::content::no_description()))
                    .into_any_element()
            } else {
                v_flex()
                    .mt_2().pt_2()
                    .child(Skeleton::new().h_6().w_full().rounded_md())
                    .child(Skeleton::new().h_6().w_full().rounded_md())
                    .child(Skeleton::new().h_6().w_64().rounded_md())
                    .into_any_element()
            };

            v_flex().p_4().gap_3().w_full()
                .child(h_flex().gap_4()
                    .child(icon.rounded_lg().size_24().min_w_24().min_h_24())
                    .child(v_flex().w_full().line_height(relative(1.1)).gap_2()
                        .child(div().text_xl().overflow_hidden().child(SharedString::new(project.name.to_string())))
                        .child(div().max_w(rems(40.0)).min_w_0().child(project.summary.clone().unwrap_or_default().to_string()))
                        .child(info_bar))
                )
                .child(link_row)
                .child(info_el)
                .child(tabs_el)
                .child(body_el)
                .into_any_element()
        } else {
            v_flex().p_4().gap_3().w_full()
                .child(h_flex().gap_4()
                    .child(Skeleton::new().rounded_lg().size_24().min_w_24().min_h_24())
                    .child(v_flex().w_full()
                        .child(h_flex().gap_4().mr_4().justify_between()
                            .child(v_flex().w_full().gap_2().mr_auto()
                                .child(Skeleton::new().h_6())
                                .child(Skeleton::new().h_12())
                            )
                            .child(Skeleton::new().h_12().w_32().rounded_md())
                        )
                        .child(Skeleton::new().h_6().w_full().rounded_md())
                    )
                )
                .child(Skeleton::new().h_6().w_64().rounded_md())
                .child(Skeleton::new().h_6().w_64().rounded_lg())
                .child(Skeleton::new().h_6().w_64().rounded_md())
                .into_any_element()
        };

        content
    }
}
