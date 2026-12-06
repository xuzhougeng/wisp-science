//! The dialog that brings the WebView desktop's (Wisp 1.x) projects,
//! settings and lists here. Its database is found where the WebView keeps
//! it, or chosen; it is only read, through a copy, as is the favorites
//! library beside it. Each ticked project is copied into a new folder,
//! named after it under a parent folder the user can change, or one chosen
//! for it alone; before anything is copied the dialog shows why a folder is
//! refused, the size of the copy and the free space on each disk, and while
//! copying, how far it has got, with a Cancel. The groups of settings and
//! lists that can come are ticked too, each list saying what of it would
//! stay behind and why, and one press brings them. It opens by itself once,
//! on a first launch that finds 1.x data and no projects here; putting it
//! away is remembered. It is `Layer::WebViewImport`; a copy under way keeps
//! it open.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::i18n::tr;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use wisp_server::desktop::{
    ArchiveProgress, WebViewChoice, WebViewGroup, WebViewModel, WebViewOutcome, WebViewPlan,
    WebViewProject,
};

use super::{
    Workspace,
    shell::{error_banner, glyph},
    surfaces::{self, DialogWidth},
};
use crate::{backend::receive, home, layers::Layer, present::Tone, webview_import};

/// The dialog's state.
#[derive(Default)]
pub(super) struct WebViewImports {
    /// The database read, once there is one.
    pub database: Option<PathBuf>,
    /// Its projects; `None` while they are read.
    pub found: Option<Vec<WebViewProject>>,
    /// Its saved models.
    pub models: Vec<WebViewModel>,
    /// The groups of its settings that can come.
    pub settings: Vec<String>,
    /// Its lists this desktop has none of, with what of each would come.
    pub groups: Vec<WebViewGroup>,
    pub error: Option<String>,
    pub picks: BTreeSet<String>,
    pub setting_picks: BTreeSet<String>,
    pub model_picks: BTreeSet<String>,
    pub group_picks: BTreeSet<String>,
    pub busy: bool,
    /// How the last import went.
    pub done: Option<WebViewOutcome>,
    /// The folder each project's new folder is made in; `None` is the
    /// default workspace.
    pub parent: Option<PathBuf>,
    /// The folders chosen for single projects instead.
    pub overrides: BTreeMap<String, PathBuf>,
    /// Where each ticked project goes, worked out when the ticks or
    /// folders change.
    pub choices: Vec<WebViewChoice>,
    /// The host's check of `choices`; `None` until it answers.
    pub plan: Option<WebViewPlan>,
    /// Counts the checks asked for, so an older answer is dropped.
    pub plan_asked: u64,
    /// How far the copy under way has got.
    pub progress: Option<ArchiveProgress>,
    /// Cancel was pressed and the copy is stopping.
    pub cancelling: bool,
    /// It opened by itself at launch, so putting it away is remembered.
    pub first_launch: bool,
}

impl WebViewImports {
    /// The folder new folders are made in.
    pub fn parent(&self) -> PathBuf {
        self.parent
            .clone()
            .or_else(crate::settings::default_workspace)
            .or_else(dirs::home_dir)
            .unwrap_or_default()
    }
}

impl Workspace {
    /// Opens the dialog on the WebView's database where it keeps it.
    pub(super) fn open_webview_import(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.show_webview_import(cx);
    }

    fn show_webview_import(&mut self, cx: &mut Context<Self>) {
        self.layers.close(Layer::Palette);
        self.layers.open(Layer::WebViewImport);
        self.webview_imports = WebViewImports::default();
        match webview_import::database().filter(|path| path.is_file()) {
            Some(database) => self.read_webview(database, cx),
            None => self.webview_imports.found = Some(Vec::new()),
        }
        cx.notify();
    }

    /// On a first launch, opens the dialog by itself when 1.x data is where
    /// 1.x keeps it and the host has neither made the offer before nor any
    /// project of the user's own. Called once the first-run guide is done
    /// or put away.
    pub(super) fn offer_webview_import(&mut self, cx: &mut Context<Self>) {
        let found = webview_import::database().is_some_and(|path| path.is_file());
        if !found {
            return;
        }
        let reply = self.backend.webview_import_offer();
        cx.spawn(async move |this, cx| {
            let offers = receive(reply).await.unwrap_or(false);
            let _ = this.update(cx, |this, cx| {
                if webview_import::offer_at_launch(
                    offers,
                    found,
                    this.layers.contains(Layer::Onboarding),
                ) && !this.layers.contains(Layer::WebViewImport)
                {
                    this.show_webview_import(cx);
                    this.webview_imports.first_launch = true;
                }
            });
        })
        .detach();
    }

    /// Lists the projects and settings in `database`, ticking the ones
    /// that can come.
    fn read_webview(&mut self, database: PathBuf, cx: &mut Context<Self>) {
        self.webview_imports.database = Some(database.clone());
        self.webview_imports.found = None;
        self.webview_imports.error = None;
        self.webview_imports.plan = None;
        let reply = self.backend.webview_data(database.clone());
        cx.spawn(async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                let imports = &mut this.webview_imports;
                if !this.layers.contains(Layer::WebViewImport)
                    || imports.database.as_ref() != Some(&database)
                {
                    return;
                }
                match result {
                    Ok(data) => {
                        imports.picks = webview_import::first_picks(&data.projects);
                        imports.setting_picks = data.settings.iter().cloned().collect();
                        imports.model_picks = webview_import::first_model_picks(&data.models);
                        imports.group_picks = webview_import::first_group_picks(&data.groups);
                        imports.models = data.models;
                        imports.found = Some(data.projects);
                        imports.settings = data.settings;
                        imports.groups = data.groups;
                        this.refresh_webview_plan(cx);
                    }
                    Err(error) => {
                        imports.found = Some(Vec::new());
                        imports.settings.clear();
                        imports.models.clear();
                        imports.groups.clear();
                        imports.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for another database file, in the system's dialog.
    fn choose_webview_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Read").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.layers.contains(Layer::WebViewImport) {
                    this.webview_imports.done = None;
                    this.read_webview(path, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Works out where each ticked project goes and has the host check it:
    /// refused folders, the size of each copy and the free space.
    pub(super) fn refresh_webview_plan(&mut self, cx: &mut Context<Self>) {
        let imports = &mut self.webview_imports;
        let (Some(database), Some(found)) = (imports.database.clone(), imports.found.clone())
        else {
            return;
        };
        imports.choices = webview_import::destinations(
            &imports.parent(),
            &found,
            &imports.picks,
            &imports.overrides,
            |path| path.exists(),
        );
        imports.plan_asked += 1;
        let asked = imports.plan_asked;
        if imports.choices.is_empty() {
            imports.plan = None;
            cx.notify();
            return;
        }
        let reply = self
            .backend
            .plan_webview_import(database, found, imports.choices.clone());
        cx.spawn(async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                let imports = &mut this.webview_imports;
                if imports.plan_asked != asked || !this.layers.contains(Layer::WebViewImport) {
                    return;
                }
                match result {
                    Ok(plan) => imports.plan = Some(plan),
                    Err(error) => imports.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks, in the system's dialog, for the folder new folders are made
    /// in (`project` empty), or for one project's own new folder.
    fn choose_webview_destination(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Choose").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let imports = &mut this.webview_imports;
                if !this.layers.contains(Layer::WebViewImport) || imports.busy {
                    return;
                }
                match project {
                    Some(id) => {
                        imports.overrides.insert(id, path);
                    }
                    None => imports.parent = Some(path),
                }
                this.refresh_webview_plan(cx);
            });
        })
        .detach();
    }

    /// Reads how far the copy has got every moment until it ends.
    fn follow_webview_copy(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                let progress = receive(backend.archive_progress()).await.ok().flatten();
                let going = this.update(cx, |this, cx| {
                    let imports = &mut this.webview_imports;
                    if !imports.busy {
                        return false;
                    }
                    if progress.is_some() {
                        imports.progress = progress.clone();
                        cx.notify();
                    }
                    true
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Stops the copy under way after the file at hand; what was copied of
    /// that project is removed.
    fn cancel_webview_copy(&mut self, cx: &mut Context<Self>) {
        if !self.webview_imports.busy || self.webview_imports.cancelling {
            return;
        }
        self.webview_imports.cancelling = true;
        let reply = self.backend.cancel_webview_import();
        cx.background_spawn(async move {
            let _ = receive(reply).await;
        })
        .detach();
        cx.notify();
    }

    /// Brings the ticked projects and settings over, then lists what is
    /// left again.
    fn bring_webview_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let imports = &mut self.webview_imports;
        let (Some(database), Some(found)) = (imports.database.clone(), &imports.found) else {
            return;
        };
        let choices = webview_import::destinations(
            &imports.parent(),
            found,
            &imports.picks,
            &imports.overrides,
            |path| path.exists(),
        );
        // Only what the host checked, and refused nothing of, is copied.
        if choices != imports.choices || !webview_import::ready(imports.plan.as_ref(), &choices) {
            return;
        }
        // The host takes the lists among the groups.
        let settings: Vec<String> = imports
            .settings
            .iter()
            .filter(|group| imports.setting_picks.contains(*group))
            .cloned()
            .chain(webview_import::chosen_groups(
                &imports.groups,
                &imports.group_picks,
            ))
            .collect();
        let models = webview_import::chosen_models(&imports.models, &imports.model_picks);
        if imports.busy || (choices.is_empty() && settings.is_empty() && models.is_empty()) {
            return;
        }
        imports.busy = true;
        imports.cancelling = false;
        imports.progress = None;
        imports.error = None;
        imports.done = None;
        let reply = self
            .backend
            .import_webview(database.clone(), choices, settings, models);
        self.follow_webview_copy(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ =
                this.update_in(cx, |this, window, cx| {
                    if result.as_ref().is_ok_and(|done| {
                        done.settings.iter().any(|group| group == "selection_popup")
                    }) {
                        this.load_selection_popup(window, cx);
                    }
                    if result.as_ref().is_ok_and(|done| {
                        done.settings
                            .iter()
                            .any(|group| matches!(group.as_str(), "appearance" | "send_key"))
                    }) {
                        this.load_visual_preferences(window, cx);
                    }
                    if result.as_ref().is_ok_and(|done| {
                        done.settings.iter().any(|group| group == "notifications")
                    }) {
                        this.load_notifications(window, cx);
                    }
                    if result.as_ref().is_ok_and(|done| {
                        done.settings.iter().any(|group| group == "resume_project")
                    }) {
                        this.load_project_resume(window, cx);
                    }
                    if result
                        .as_ref()
                        .is_ok_and(|done| done.settings.iter().any(|group| group == "language"))
                    {
                        crate::language_preference(cx).imported();
                        this.load_language(window, cx);
                    }
                    if result
                        .as_ref()
                        .is_ok_and(|done| done.settings.iter().any(|group| group == "pet"))
                    {
                        crate::desktop_pet::imported(cx);
                        this.load_pet(window, cx);
                    }
                    if !this.layers.contains(Layer::WebViewImport) {
                        // Closed meanwhile: the home page still shows them.
                        this.load_projects(window, cx);
                        this.load_recent(window, cx);
                        return;
                    }
                    let imports = &mut this.webview_imports;
                    imports.busy = false;
                    imports.cancelling = false;
                    imports.progress = None;
                    match result {
                        Ok(done) => {
                            // Folders chosen for projects that came are spent.
                            for came in done.projects.iter().filter(|done| done.error.is_none()) {
                                imports.overrides.remove(&came.id);
                            }
                            imports.done = Some(done);
                            this.read_webview(database, cx);
                            this.load_projects(window, cx);
                            this.load_recent(window, cx);
                        }
                        Err(error) => this.webview_imports.error = Some(error),
                    }
                    cx.notify();
                });
        })
        .detach();
        cx.notify();
    }

    /// Closes the dialog, unless a copy is under way.
    pub(super) fn close_webview_import(&mut self, cx: &mut Context<Self>) {
        if self.webview_imports.busy {
            return;
        }
        if self.layers.close(Layer::WebViewImport) {
            self.webview_imports_closed(cx);
        }
    }

    /// After the dialog left the stack: an offer made at launch is not made
    /// again, and the dialog's state goes.
    pub(super) fn webview_imports_closed(&mut self, cx: &mut Context<Self>) {
        if self.webview_imports.first_launch {
            let reply = self.backend.mark_webview_import_offered();
            cx.background_spawn(async move {
                let _ = receive(reply).await;
            })
            .detach();
        }
        self.webview_imports = WebViewImports::default();
        cx.notify();
    }

    pub(super) fn render_webview_import(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let imports = &self.webview_imports;
        let home_dir = dirs::home_dir().map(|path| path.to_string_lossy().into_owned());
        let mut card = surfaces::dialog(
            "webview-import",
            DialogWidth::Regular,
            tr("Bring over from the WebView desktop"),
        )
        .close_on_click_outside(cx.listener(|this, _, _, cx| {
            if !this.webview_imports.busy {
                this.close_webview_import(cx)
            }
        }))
        .child(div().text_sm().text_color(muted).child(tr(
            "The projects and settings of Wisp 1.x (the WebView desktop) on this computer. \
                 Nothing of 1.x is changed: its database and its project folders are only read, \
                 so 1.x still opens them. Each project is copied, with its records, into a new \
                 folder you choose, which must not be its 1.x folder or inside it. A group of \
                 settings comes only while none of it is set here. A saved model comes with its \
                 key, from the keychain to the keychain.",
        )));
        card = card.child(div().text_xs().text_color(muted).child(tr(
            "Custom theme CSS is not supported by the native desktop and is not imported.",
        )));
        let place = imports.database.as_ref().map_or_else(
            || tr("No WebView data was found on this computer.").to_owned(),
            |path| home::short_path(&path.to_string_lossy(), home_dir.as_deref()),
        );
        card = card.child(
            div()
                .h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(muted)
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(place),
                )
                .child(
                    Button::new("webview-import-choose")
                        .label(tr("Choose its database…"))
                        .xsmall()
                        .ghost()
                        .disabled(imports.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choose_webview_database(window, cx)
                        })),
                ),
        );
        let parent = imports.parent();
        card = card.child(
            div()
                .h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(muted)
                        .child(tr("New folders in")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(muted)
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(home::short_path(
                            &parent.to_string_lossy(),
                            home_dir.as_deref(),
                        )),
                )
                .child(
                    Button::new("webview-import-parent")
                        .label(tr("Change…"))
                        .xsmall()
                        .ghost()
                        .disabled(imports.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choose_webview_destination(None, window, cx)
                        })),
                ),
        );
        if let Some(error) = &imports.error {
            card = card.child(error_banner(error, cx));
        }
        if imports.busy {
            let line = imports
                .progress
                .as_ref()
                .map_or_else(|| tr("Copying").to_owned(), crate::organise::archive_line);
            card = card.child(div().text_xs().text_color(muted).truncate().child(
                if imports.cancelling {
                    tr("Cancelling: removing what was copied of this project…").to_owned()
                } else {
                    line
                },
            ));
        }
        if let Some(outcome) = &imports.done {
            card = card.child(div().text_sm().child(webview_import::summary(outcome)));
            for done in outcome.projects.iter().filter(|done| done.error.is_some()) {
                card = card.child(div().text_xs().text_color(cx.theme().danger).child(format!(
                    "{}: {}",
                    done.name,
                    done.error.as_deref().unwrap_or_default()
                )));
            }
            // What of each list chosen stayed behind, and why.
            for group in &outcome.groups {
                for (name, hold) in &group.held {
                    card = card.child(div().text_xs().text_color(muted).child(format!(
                        "{}: {}",
                        webview_import::group_label(&group.group),
                        webview_import::held_line(name, hold)
                    )));
                }
            }
        }
        match &imports.found {
            None => {
                card = card.child(div().text_sm().text_color(muted).child(tr("Looking…")));
            }
            Some(found) if found.is_empty() => {
                if imports.database.is_some() && imports.error.is_none() {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(tr("The WebView has no projects.")),
                    );
                }
            }
            Some(found) => {
                for (index, project) in found.iter().enumerate() {
                    let hold = webview_import::hold(project);
                    let picked = hold.is_none() && imports.picks.contains(&project.id);
                    let id = project.id.clone();
                    let mut line = div().h_flex().gap_1().text_xs().text_color(muted).child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(home::short_path(&project.folder, home_dir.as_deref())),
                    );
                    let detail = webview_import::detail(project);
                    if !detail.is_empty() {
                        line = line.child("·").child(div().flex_shrink_0().child(detail));
                    }
                    // Where a ticked one goes, and why that folder is
                    // refused when it is.
                    let goes = imports
                        .choices
                        .iter()
                        .find(|choice| picked && choice.id == project.id)
                        .map(|choice| {
                            let planned = imports
                                .plan
                                .as_ref()
                                .filter(|plan| webview_import::plan_matches(plan, &imports.choices))
                                .and_then(|plan| webview_import::planned(Some(plan), &project.id));
                            let mut to = div()
                                .h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(muted)
                                .child(div().flex_shrink_0().child("→"))
                                .child(div().min_w_0().truncate().child(home::short_path(
                                    &choice.destination.to_string_lossy(),
                                    home_dir.as_deref(),
                                )));
                            if let Some(row) = planned.filter(|row| row.refused.is_none()) {
                                to = to.child("·").child(
                                    div()
                                        .flex_shrink_0()
                                        .child(crate::files::size_label(row.bytes)),
                                );
                            }
                            let refused = planned
                                .and_then(|row| row.refused.as_ref())
                                .map(webview_import::refusal);
                            (to, refused)
                        });
                    let mut row = div()
                        .id(("webview-project", index))
                        .h_flex()
                        .gap_3()
                        .px_2()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(
                            glyph(match (hold, picked) {
                                (Some(_), _) => "circle-minus",
                                (None, true) => "check-square",
                                (None, false) => "circle",
                            })
                            .small(),
                        )
                        .child(
                            div()
                                .v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .h_flex()
                                        .gap_1()
                                        .text_sm()
                                        .child(div().truncate().child(project.name.clone()))
                                        .when(project.starred, |name| {
                                            name.child(glyph("star-filled").xsmall())
                                        }),
                                )
                                .child(line)
                                .when_some(goes, |about, (to, refused)| {
                                    about.child(to).when_some(refused, |about, refused| {
                                        about.child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().danger)
                                                .child(refused),
                                        )
                                    })
                                }),
                        );
                    if picked && !imports.busy {
                        let (id, own) = (
                            project.id.clone(),
                            imports.overrides.contains_key(&project.id),
                        );
                        row = row.child(
                            Button::new(("webview-project-folder", index))
                                .label(tr("Folder…"))
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.choose_webview_destination(Some(id.clone()), window, cx)
                                })),
                        );
                        if own {
                            let id = project.id.clone();
                            row = row.child(
                                Button::new(("webview-project-default", index))
                                    .label(tr("Default"))
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.webview_imports.overrides.remove(&id);
                                        this.refresh_webview_plan(cx);
                                    })),
                            );
                        }
                    }
                    if let Some(hold) = hold {
                        row =
                            row.child(super::surfaces::status(hold.to_owned(), Tone::Neutral, cx));
                    } else {
                        row = row
                            .cursor_pointer()
                            .hover(|row| row.bg(cx.theme().list_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.webview_imports.busy {
                                    return;
                                }
                                let picks = &mut this.webview_imports.picks;
                                if !picks.remove(&id) {
                                    picks.insert(id.clone());
                                }
                                this.refresh_webview_plan(cx);
                            }));
                    }
                    card = card.child(row);
                }
            }
        }
        // What the copies need on each disk, and what is free there.
        if let Some(plan) = imports
            .plan
            .as_ref()
            .filter(|plan| webview_import::plan_matches(plan, &imports.choices))
        {
            for volume in &plan.volumes {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(webview_import::volume_line(volume, home_dir.as_deref())),
                );
            }
        } else if !imports.choices.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("Checking the folders and the free space…")),
            );
        }
        if !imports.models.is_empty() {
            card = card.child(div().pt_3().text_sm().child(tr("Saved models")));
            for (index, model) in imports.models.iter().enumerate() {
                let picked = !model.here && imports.model_picks.contains(&model.id);
                let id = model.id.clone();
                let mut row = div()
                    .id(("webview-model", index))
                    .h_flex()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded(cx.theme().radius)
                    .child(
                        glyph(match (model.here, picked) {
                            (true, _) => "circle-minus",
                            (false, true) => "check-square",
                            (false, false) => "circle",
                        })
                        .small(),
                    )
                    .child(
                        div()
                            .v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_sm().child(model.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(webview_import::model_detail(model)),
                            ),
                    );
                if model.here {
                    row = row.child(super::surfaces::status(
                        tr("Already here"),
                        Tone::Neutral,
                        cx,
                    ));
                } else {
                    row = row
                        .cursor_pointer()
                        .hover(|row| row.bg(cx.theme().list_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let picks = &mut this.webview_imports.model_picks;
                            if !picks.remove(&id) {
                                picks.insert(id.clone());
                            }
                            cx.notify();
                        }));
                }
                card = card.child(row);
            }
        }
        if !imports.groups.is_empty() {
            card = card
                .child(div().pt_3().text_sm().child(tr("More from the WebView")))
                .child(div().text_xs().text_color(muted).child(tr(
                    "Each comes only while this desktop has none of its own, and each item only \
                     as the WebView has it; what cannot come is left behind, with why.",
                )));
            for (index, group) in imports.groups.iter().enumerate() {
                let open = !group.items.is_empty();
                let picked = open && imports.group_picks.contains(&group.group);
                let key = group.group.clone();
                let mut about = div()
                    .v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .child(webview_import::group_label(&group.group)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(webview_import::group_detail(group)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(webview_import::group_note(&group.group)),
                    );
                for (name, hold) in &group.held {
                    about = about.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(webview_import::held_line(name, hold)),
                    );
                }
                let mut row = div()
                    .id(("webview-list", index))
                    .h_flex()
                    .items_start()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded(cx.theme().radius)
                    .child(
                        glyph(match (open, picked) {
                            (false, _) => "circle-minus",
                            (true, true) => "check-square",
                            (true, false) => "circle",
                        })
                        .small(),
                    )
                    .child(about);
                if open {
                    row = row
                        .cursor_pointer()
                        .hover(|row| row.bg(cx.theme().list_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let picks = &mut this.webview_imports.group_picks;
                            if !picks.remove(&key) {
                                picks.insert(key.clone());
                            }
                            cx.notify();
                        }));
                }
                card = card.child(row);
            }
        }
        if !imports.settings.is_empty() {
            card = card.child(div().pt_3().text_sm().child(tr("Settings")));
            for (index, group) in imports.settings.iter().enumerate() {
                let picked = imports.setting_picks.contains(group);
                let group = group.clone();
                card = card.child(
                    div()
                        .id(("webview-setting", index))
                        .h_flex()
                        .gap_3()
                        .px_2()
                        .py_1()
                        .rounded(cx.theme().radius)
                        .cursor_pointer()
                        .hover(|row| row.bg(cx.theme().list_hover))
                        .child(glyph(if picked { "check-square" } else { "circle" }).small())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(webview_import::setting_label(&group)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let picks = &mut this.webview_imports.setting_picks;
                            if !picks.remove(&group) {
                                picks.insert(group.clone());
                            }
                            cx.notify();
                        })),
                );
            }
        }
        let chosen = imports.choices.len()
            + imports
                .settings
                .iter()
                .filter(|group| imports.setting_picks.contains(*group))
                .count()
            + webview_import::chosen_models(&imports.models, &imports.model_picks).len()
            + webview_import::chosen_groups(&imports.groups, &imports.group_picks).len();
        let can_come = !imports.settings.is_empty()
            || imports.models.iter().any(|model| !model.here)
            || imports.groups.iter().any(|group| !group.items.is_empty())
            || imports
                .found
                .as_deref()
                .is_some_and(|found| !webview_import::first_picks(found).is_empty());
        card.when(can_come, |card| {
            card.aside(
                Button::new("webview-import-all")
                    .label(tr("Select all"))
                    .small()
                    .ghost()
                    .disabled(imports.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let imports = &mut this.webview_imports;
                        if let Some(found) = &imports.found {
                            imports.picks = webview_import::first_picks(found);
                        }
                        imports.setting_picks = imports.settings.iter().cloned().collect();
                        imports.model_picks = webview_import::first_model_picks(&imports.models);
                        imports.group_picks = webview_import::first_group_picks(&imports.groups);
                        this.refresh_webview_plan(cx);
                    })),
            )
        })
        .action(if imports.busy {
            Button::new("webview-import-cancel")
                .label(tr("Cancel"))
                .small()
                .disabled(imports.cancelling)
                .on_click(cx.listener(|this, _, _, cx| this.cancel_webview_copy(cx)))
        } else {
            Button::new("webview-import-close")
                .label(tr("Close"))
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.close_webview_import(cx)))
        })
        .when(can_come, |card| {
            card.action(
                Button::new("webview-import-bring")
                    .label(if imports.busy {
                        tr("Bringing over…").to_owned()
                    } else {
                        crate::i18n::fill(tr("Bring over {}"), &[&chosen])
                    })
                    .small()
                    .primary()
                    .disabled(
                        imports.busy
                            || chosen == 0
                            || !webview_import::ready(imports.plan.as_ref(), &imports.choices),
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.bring_webview_projects(window, cx)),
                    ),
            )
        })
    }
}
