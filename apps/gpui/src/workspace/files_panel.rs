//! Project file browser beside the transcript: one directory at a time and a
//! preview, both served by the host's confined project file access. The
//! preview is read-only except for R and Python scripts, which are edited
//! in place (`file_editor_view`).
use crate::i18n::tr;
use std::ops::Range;

use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    input::InputState,
};

use super::{
    Workspace,
    favorites_view::image_format,
    shell::{error_banner, glyph},
    surfaces,
};
use crate::{
    backend::{Reply, receive},
    files::{self, Naming, PreviewMode},
    layers::Layer,
    panel::PanelTab,
};

impl Workspace {
    pub(super) fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_side_panel() {
            // The panel's preview goes with it; a document in the centre
            // stays where it is.
            if !self.preview_in_centre() {
                self.files.close_preview();
                self.file_rich_preview = None;
                self.file_workbook = None;
            }
            self.restore_focus(window, cx);
        } else {
            self.layers.open(Layer::FilesPanel);
            // After its last tab was taken away, it opens on that tab.
            self.keep_panel_tab(self.panel_tab, window, cx);
            self.ensure_files(window, cx);
            self.reload_artifacts(window, cx);
        }
        cx.notify();
    }

    /// Lists the folder the panel is pointed at (the project root at first)
    /// once the panel is open and showing the listing.
    pub(super) fn ensure_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layers.contains(Layer::FilesPanel)
            && self.panel_tab == PanelTab::Files
            && !self.layers.contains(Layer::FilePreview)
            && !self.files.loaded
            && !self.files.loading
        {
            self.load_directory(self.files.path.clone(), window, cx);
        }
    }

    /// Opens a file found outside the panel: shows the panel on the file's
    /// folder with the preview over it.
    /// The previewed file on disk, when it is a file of the open project.
    fn preview_on_disk(&self) -> Option<std::path::PathBuf> {
        let relative = self.files.preview_path.clone()?;
        let root = self
            .state
            .project
            .as_ref()
            .and_then(|id| self.projects.iter().find(|project| &project.id == id))
            .map(|project| std::path::PathBuf::from(&project.workspace_dir))?;
        files::on_disk(&root, &relative)
    }

    /// The preview header's More: what else can be done with the file, each
    /// an icon and a word: copy its path, keep it as an artifact, ask aside
    /// about the selected text, where it came from, show it in the file
    /// manager, open it with the system's application.
    fn file_preview_menu(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        type Run = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;
        let item = |id: &'static str,
                    icon_name: &str,
                    label: &'static str,
                    run: Run,
                    cx: &mut Context<Self>| {
            Self::menu_item(id, icon_name, tr(label), cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.layers.close(Layer::FilePreviewMenu);
                    run(this, window, cx);
                    cx.notify();
                },
            ))
        };
        let mut menu = div()
            .id("file-preview-menu")
            .absolute()
            .top(px(surfaces::ICON_BUTTON + 4.))
            .right_0()
            .w(px(280.))
            .max_h(surfaces::menu_room(None, false))
            .overflow_y_scroll()
            .v_flex()
            .p_1()
            .occlude()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(surfaces::surface_border(cx))
            .bg(cx.theme().popover)
            .shadow_md();
        if let Some(path) = self.preview_on_disk() {
            let copied = path.to_string_lossy().into_owned();
            menu = menu.child(item(
                "file-copy-path",
                "copy",
                "Copy the file's path",
                Box::new(move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    this.file_notice = Some(tr("Path copied.").to_owned());
                }),
                cx,
            ));
        }
        if self.state.session.is_some() {
            if let Some(kept) = self.files.preview_path.clone() {
                menu = menu.child(item(
                    "file-keep-artifact",
                    "layers",
                    "Keep as an artifact of this conversation",
                    Box::new(move |this, window, cx| {
                        this.keep_as_artifact(kept.clone(), window, cx)
                    }),
                    cx,
                ));
            }
            // A passage selected in the text can be asked about aside, as
            // the WebView quotes a selection into its side chat.
            if self.preview_text_selectable() || self.preview_rendered_selectable() {
                if self.state.session.is_some() && self.read_only().is_none() {
                    menu = menu.child(item(
                        "file-quote-chat",
                        "quote",
                        "Add to chat",
                        Box::new(|this, window, cx| this.quote_file_into_chat(window, cx)),
                        cx,
                    ));
                    menu = menu.child(item(
                        "file-quick-action",
                        "file-play",
                        "Quick actions on selected text",
                        Box::new(|this, window, cx| {
                            if let Some((path, text)) = this.selected_file_passage(window, cx) {
                                this.open_passage_quick_actions(
                                    wisp_dto::QuickActionSelection {
                                        selection: text,
                                        source_path: Some(path),
                                    },
                                    window,
                                    cx,
                                );
                            }
                        }),
                        cx,
                    ));
                }
                if self.state.session.is_some() {
                    menu = menu.child(item(
                        "file-highlight-selection",
                        "star",
                        "Save highlight",
                        Box::new(|this, window, cx| this.save_file_highlight(window, cx)),
                        cx,
                    ));
                }
                menu = menu.child(item(
                    "file-quote-aside",
                    "bubble",
                    "Ask aside about the selected text",
                    Box::new(|this, window, cx| this.quote_selection_aside(window, cx)),
                    cx,
                ));
            }
        }
        menu = menu.child(item(
            "file-preview-origin",
            "research-trail",
            "Which tool call wrote this file, and in which conversation",
            Box::new(|this, window, cx| this.load_file_origin(window, cx)),
            cx,
        ));
        if let Some(path) = self.preview_on_disk() {
            let (shown, opened) = (path.clone(), path);
            menu = menu
                .child(item(
                    "file-reveal",
                    "folder",
                    "Show in the file manager",
                    Box::new(move |_, _, cx| cx.reveal_path(&shown)),
                    cx,
                ))
                .child(item(
                    "file-open-system",
                    "monitor",
                    "Open with the system's application",
                    Box::new(move |_, _, cx| cx.open_with_system(&opened)),
                    cx,
                ));
        }
        menu
    }

    /// The preview header's actions after the file's name, at most four
    /// with Back (spec §9.4): where to show it (`place`: open in the centre
    /// from the side panel, chat beside it in the centre), attach it to the
    /// message, and More for the rest (`file_preview_menu`).
    fn file_actions(&self, place: Option<AnyElement>, cx: &mut Context<Self>) -> Div {
        let mut actions = div()
            .h_flex()
            .items_center()
            .flex_shrink_0()
            .children(place);
        if self.state.session.is_some() {
            if let Some(relative) = self.files.preview_path.clone() {
                actions = actions.child(
                    surfaces::icon_action(
                        "file-attach",
                        "attach",
                        tr("Attach to the message"),
                        surfaces::IconTone::Faded,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.attach(crate::compose::Chip::File(relative.clone()), cx);
                        this.file_notice = Some(tr("Attached to the message.").to_owned());
                    })),
                );
            }
        }
        let open = self.layers.contains(Layer::FilePreviewMenu);
        let mut more = div().relative().flex_none().child(
            surfaces::icon_action(
                "file-preview-more",
                "more",
                tr("More for this file"),
                if open {
                    surfaces::IconTone::Ink
                } else {
                    surfaces::IconTone::Faded
                },
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.layers.close(Layer::FilePreviewMenu) {
                    this.layers.open(Layer::FilePreviewMenu);
                }
                cx.notify();
            })),
        );
        if open {
            more = more.child(deferred(self.file_preview_menu(cx)));
        }
        actions.child(more)
    }

    /// Keeps the previewed file as an artifact of the open conversation.
    fn keep_as_artifact(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(session)) =
            (self.state.project.clone(), self.state.session.clone())
        else {
            return;
        };
        let reply = self.backend.register_artifact(project, session, path);
        cx.spawn_in(window, async move |this, cx| {
            let result = crate::backend::receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        // An unchanged file is the same version as before,
                        // listed under the conversation that first kept it.
                        this.file_notice = Some(
                            tr("Kept as an artifact. If it is unchanged since it was first kept, it stays under that conversation.")
                                .to_owned(),
                        );
                        this.reload_artifacts(window, cx);
                    }
                    Err(error) => this.file_notice = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Looks for files named like what is typed in the Files panel, after
    /// a pause so fast typing costs one search.
    pub(super) fn search_files_by_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.file_search.read(cx).value().to_string();
        let Some((ticket, query)) = self.files.search.begin(&typed) else {
            cx.notify();
            return;
        };
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let current = this
                .update(cx, |this, _| this.files.search.query == query)
                .unwrap_or(false);
            if !current {
                return;
            }
            let found = receive(backend.find_files(Some(project), query, files::NAME_HITS)).await;
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(found) => {
                        let paths = found.into_iter().map(|hit| hit.path).collect();
                        this.files.search.accept(ticket, paths);
                    }
                    Err(error) => this.files.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks which files to copy into the folder shown, copies them, and
    /// says how it went.
    fn upload_into_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let folder = self.files.path.clone();
        self.file_notice = None;
        self.file_problem = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("Upload").into()),
        });
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let picked = picker
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                match picked.filter(|paths| !paths.is_empty()) {
                    Some(paths) => receive(backend.upload_files(project, folder, paths))
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            }
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Some(results)) => {
                        this.file_notice = Some(files::upload_note(&results));
                        this.reload_files(window, cx);
                    }
                    Ok(None) => {}
                    Err(error) => this.file_problem = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// One file found by name: its name, and the folder it is in.
    fn file_hit_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(path) = self
            .files
            .search
            .hits
            .as_ref()
            .and_then(|hits| hits.get(index))
            .cloned()
        else {
            return div().into_any_element();
        };
        let folder = files::parent(&path).unwrap_or_default();
        let hover = cx.theme().list_hover;
        // A file found: its name, and the folder it is in after it.
        div()
            .w_full()
            .px_2()
            .child(
                surfaces::record_row(("file-hit", index), files::file_name(&path).to_owned())
                    .icon("doc")
                    .suffix(if folder.is_empty() {
                        tr("Project root").to_owned()
                    } else {
                        folder
                    })
                    .h(px(surfaces::PANEL_ROW_HEIGHT))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.reveal_file(path.clone(), window, cx)
                    })),
            )
            .into_any_element()
    }

    /// The conversation's tool calls with how each went; a call opens to
    /// what it was given and what it returned, and can be shown in the
    /// conversation.
    fn render_provenance_tab(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let hover = cx.theme().list_hover;
        let mut list = div()
            .id("provenance-list")
            .v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let calls = crate::panel::provenance(&self.rows);
        if calls.is_empty() {
            return list.child(surfaces::panel_empty(
                tr("No tool has run in the loaded part of this conversation."),
                cx,
            ));
        }
        let block = |label: &'static str, text: &str| {
            let shown: String = text.chars().take(4_000).collect();
            div()
                .v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(label))
                .child(
                    div()
                        .p_2()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .text_xs()
                        .font_family(mono.clone())
                        .child(shown),
                )
        };
        // Each call is a record row, as in the conversation: the icon of
        // what it works on, its name, its outcome as a stamp and its time;
        // it opens to what it was given and returned.
        let running = self.state.snapshot.as_ref().is_some_and(|s| s.running);
        let mut rows = Vec::new();
        for index in calls {
            let row = &self.rows[index];
            let key = crate::present::tool_key(row, index);
            let open = self
                .provenance_open
                .get(&key)
                .copied()
                .unwrap_or_else(|| crate::panel::provenance_open(row));
            let mut record = surfaces::record_row(
                SharedString::from(format!("provenance-{key}")),
                row.tool_name.clone().unwrap_or_default(),
            )
            .icon(crate::present::tool_icon(row))
            .mono()
            .value_column();
            if let Some((word, tone)) = crate::present::tool_outcome(row, running)
                && let Some(kind) = surfaces::StampKind::from_tone(tone)
            {
                record = record.stamp(kind, word);
            }
            if let Some(ms) = row.duration_ms {
                record = record.value(crate::present::duration_label(ms));
            }
            let below = open.then(|| {
                let mut item = div().v_flex().gap_2();
                if let Some(input) = row
                    .input
                    .as_deref()
                    .filter(|input| !input.trim().is_empty())
                {
                    item = item.child(block(tr("Input"), input));
                }
                if !row.text.trim().is_empty() {
                    item = item.child(block(tr("Output"), &row.text));
                }
                item.child(
                    div().h_flex().child(
                        surfaces::labelled_action(
                            SharedString::from(format!("provenance-show-{key}")),
                            "chat",
                            tr("Show in the conversation"),
                            surfaces::IconSize::Inline,
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.list.scroll_to_reveal_item(index);
                            cx.notify();
                        })),
                    ),
                )
                .into_any_element()
            });
            let toggled = key.clone();
            rows.push(
                record
                    .expandable(open)
                    .below(below)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.provenance_open.insert(toggled.clone(), !open);
                        cx.notify();
                    })),
            );
        }
        list = list.child(div().px_2().child(surfaces::record_group(rows, cx)));
        list
    }

    pub(super) fn reveal_file(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.layers.close(Layer::FilePreview);
        self.files.close_preview();
        self.file_rich_preview = None;
        self.file_workbook = None;
        self.files
            .look_in(&files::parent(&path).unwrap_or_default());
        self.layers.open(Layer::FilesPanel);
        self.panel_tab = PanelTab::Files;
        self.open_file(path, window, cx);
    }

    /// Re-lists the open directory, for example after a turn wrote files.
    pub(super) fn reload_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layers.contains(Layer::FilesPanel) && !self.layers.contains(Layer::FilePreview) {
            self.load_directory(self.files.path.clone(), window, cx);
        }
    }

    /// Opens the name field for a new folder or file, or to rename.
    fn start_naming(&mut self, naming: Naming, window: &mut Window, cx: &mut Context<Self>) {
        self.layers.close(Layer::ConfirmTrashFile);
        self.file_trashing = None;
        self.file_problem = None;
        self.file_notice = None;
        let start = naming.start().to_owned();
        self.file_naming = Some(naming);
        self.layers.open(Layer::FileName);
        self.file_name_input.update(cx, |input, cx| {
            input.set_value(start, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// Runs one change to the project's files, then lists the folder again.
    /// A refusal is shown and leaves whatever was open as it was.
    fn change_files(
        &mut self,
        reply: Reply<String>,
        then: impl FnOnce(&mut Self, String) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_problem = None;
        let project = self.state.project.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // The answer is about the project that was open when asked.
                if this.state.project != project {
                    return;
                }
                match result {
                    Ok(path) => then(this, path),
                    Err(error) => this.file_problem = Some(error),
                }
                // A document in the centre that was renamed is read again
                // under its new name.
                this.follow_centre_document(window, cx);
                this.reload_files(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn save_file_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.layers.contains(Layer::FileName) {
            return;
        }
        let (Some(project), Some(naming)) = (self.state.project.clone(), self.file_naming.clone())
        else {
            return;
        };
        let name = self.file_name_input.read(cx).value().to_string();
        let folder = self.files.path.clone();
        // The centre's tabs of a renamed file, or of the files in a renamed
        // folder, follow it, as the WebView's do.
        let renamed = match &naming {
            Naming::Rename(path) => Some(path.clone()),
            _ => None,
        };
        let reply = match naming {
            Naming::Folder => self
                .backend
                .create_project_entry(project, folder, name, true),
            Naming::File => self
                .backend
                .create_project_entry(project, folder, name, false),
            Naming::Rename(path) => self.backend.rename_project_entry(project, path, name),
        };
        self.change_files(
            reply,
            move |this, to| {
                this.layers.close(Layer::FileName);
                this.file_naming = None;
                if let Some(from) = renamed {
                    this.centre.renamed(&from, &to);
                }
            },
            window,
            cx,
        );
    }

    fn ask_trash_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.layers.close(Layer::FileName);
        self.file_naming = None;
        self.file_problem = None;
        self.file_notice = None;
        self.file_trashing = Some(path);
        self.layers.open(Layer::ConfirmTrashFile);
        cx.notify();
    }

    fn trash_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.layers.contains(Layer::ConfirmTrashFile) {
            return;
        }
        let (Some(project), Some(path)) = (self.state.project.clone(), self.file_trashing.clone())
        else {
            return;
        };
        let reply = self.backend.trash_project_entry(project, path);
        self.change_files(
            reply,
            |this, to| {
                this.layers.close(Layer::ConfirmTrashFile);
                this.file_trashing = None;
                this.file_notice = Some(files::trashed_note(&to));
            },
            window,
            cx,
        );
    }

    fn load_directory(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ticket) = self.files.begin(&path) else {
            return;
        };
        let reply = self.backend.project_directory(ticket.project.clone(), path);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                let applied = match result {
                    Ok(directory) => this.files.accept_directory(&ticket, directory),
                    Err(error) => this.files.fail(&ticket, error),
                };
                if applied {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Previews a file in the Files tab. There is one preview: a document
    /// the centre was showing gives it up and steps back to the
    /// conversation, its tab kept.
    pub(super) fn open_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.centre_steps_back();
        self.load_file(path, true, window, cx);
    }

    /// Reads a file into the one preview, which the Files tab shows when
    /// `beside`, and the centre otherwise.
    pub(super) fn load_file(
        &mut self,
        path: String,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_file = self.files.preview_path.as_deref() == Some(path.as_str());
        let Some(ticket) = self.files.begin_preview(&path) else {
            return;
        };
        self.file_origin_request = self.file_origin_request.wrapping_add(1);
        self.file_origin = None;
        self.reset_picture(same_file);
        // An edit of the file shown before stays as its draft.
        self.file_edit = None;
        self.layers.close(Layer::FileChangedOnDisk);
        if beside {
            self.layers.open(Layer::FilePreview);
        }
        self.file_image = None;
        self.file_rich_preview = None;
        self.file_workbook = None;
        self.file_document = None;
        self.docx_review = None;
        self.file_pages = None;
        self.file_sequences = None;
        self.file_structure = None;
        self.file_problem = None;
        self.document_passage = None;
        self.file_as_text = false;
        // A PDF's first pages are drawn, off the window's thread.
        if crate::pdf_pages::is_pdf(&path) {
            let reply = self
                .backend
                .project_pdf(ticket.project.clone(), path.clone());
            let wanted = path.clone();
            let ticket_pdf = ticket.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    if !this.files.current(&ticket_pdf)
                        || this.files.preview_path.as_deref() != Some(wanted.as_str())
                    {
                        return;
                    }
                    this.file_pages = Some((
                        wanted,
                        result.map(|bytes| super::pdf_reader::Reader::open(bytes, cx)),
                    ));
                    cx.notify();
                });
            })
            .detach();
        }
        if wisp_app::workbook::is_workbook(&path) {
            let reply = self
                .backend
                .workbook_preview(ticket.project.clone(), path.clone());
            let book_ticket = ticket.clone();
            let wanted = path.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    if !this.files.current(&book_ticket)
                        || this.files.preview_path.as_deref() != Some(wanted.as_str())
                    {
                        return;
                    }
                    this.file_workbook =
                        Some((wanted, super::workbook_view::Reader::new(result, cx)));
                    cx.notify();
                });
            })
            .detach();
        }
        if wisp_app::document_preview::is_supported(&path) {
            let reply = self
                .backend
                .rich_file_preview(ticket.project.clone(), path.clone());
            let wanted = path.clone();
            let document_ticket = ticket.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    if !this.files.current(&document_ticket)
                        || this.files.preview_path.as_deref() != Some(wanted.as_str())
                    {
                        return;
                    }
                    this.file_rich_preview = Some((
                        wanted,
                        super::notebook_reader::Reader::from_parts(result, cx),
                    ));
                    cx.notify();
                });
            })
            .detach();
        }
        // A document is turned into text by the host, beside the preview
        // that tells its size.
        if files::is_document(&path)
            && !wisp_app::workbook::is_workbook(&path)
            && !wisp_app::document_preview::is_supported(&path)
        {
            let reply = self
                .backend
                .document_preview(ticket.project.clone(), path.clone());
            let wanted = path.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    if this.files.preview_path.as_deref() != Some(wanted.as_str()) {
                        return;
                    }
                    let read = match result {
                        Ok(Some(text)) => Ok(text),
                        Ok(None) => {
                            Err(tr("This file is not text. Preview is not available.").into())
                        }
                        Err(error) => Err(error),
                    };
                    this.file_document = Some((wanted, read));
                    cx.notify();
                });
            })
            .detach();
        }
        // A picture is fetched whole, beside the text preview that tells
        // its size.
        if crate::favorites::is_image(&path) {
            let reply = self
                .backend
                .project_image(ticket.project.clone(), path.clone());
            let wanted = path.clone();
            let image_ticket = ticket.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    // Another file, or none, is being looked at by now.
                    if !this.files.current(&image_ticket)
                        || this.files.preview_path.as_deref() != Some(wanted.as_str())
                    {
                        return;
                    }
                    match result {
                        Ok((kind, bytes)) => {
                            this.file_image = image_format(Some(&kind)).map(|format| {
                                (
                                    wanted,
                                    crate::picture_image::Picture::open(format, bytes, cx),
                                )
                            });
                            if this.file_image.is_none() {
                                this.file_problem =
                                    Some(tr("This kind of picture cannot be shown here.").into());
                            }
                        }
                        Err(error) => this.file_problem = Some(error),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        let reply = self.backend.project_file(ticket.project.clone(), path);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let applied = match result {
                    Ok(preview) => this.files.accept_preview(&ticket, preview),
                    Err(error) => this.files.fail(&ticket, error),
                };
                if !applied {
                    return;
                }
                let mut editing = None;
                if let Some(content) = &this.files.preview {
                    if files::preview_mode(content) == PreviewMode::Text {
                        let text = content.text.clone().unwrap_or_default();
                        if wisp_app::notebook::is_notebook(&content.path) {
                            this.file_rich_preview = Some((
                                content.path.clone(),
                                super::notebook_reader::Reader::open(
                                    wisp_dto::notebook_preview::DocumentSource::Project {
                                        project: ticket.project.clone(),
                                        path: content.path.clone(),
                                    },
                                    text.clone(),
                                    content.truncated,
                                    &this.backend,
                                    cx,
                                ),
                            ));
                        }
                        if files::html_page(content) {
                            this.file_rich_preview = Some((
                                content.path.clone(),
                                super::notebook_reader::Reader::open_html(
                                    wisp_dto::notebook_preview::DocumentSource::Project {
                                        project: ticket.project.clone(),
                                        path: content.path.clone(),
                                    },
                                    text.clone(),
                                    content.truncated,
                                    &this.backend,
                                    cx,
                                ),
                            ));
                        }
                        this.file_workbook =
                            files::table_preview(&content.path, &text, content.truncated).map(
                                |table| {
                                    (
                                        content.path.clone(),
                                        super::workbook_view::Reader::from_table(
                                            files::file_name(&content.path),
                                            table,
                                            content.truncated,
                                            cx,
                                        ),
                                    )
                                },
                            );
                        // An alignment or FASTA file is read once, not at
                        // every frame.
                        this.file_sequences =
                            crate::sequences::preview(&content.path, &text, content.truncated).map(
                                |read| {
                                    (
                                        content.path.clone(),
                                        super::sequence_reader::Reader::new(read, cx),
                                    )
                                },
                            );
                        this.file_structure = super::molecule_reader::supported(&content.path)
                            .then(|| {
                                (
                                    content.path.clone(),
                                    super::molecule_reader::Reader::open(
                                        content.path.clone(),
                                        text.clone(),
                                        content.truncated,
                                        cx,
                                    ),
                                )
                            });
                        // An R or Python script loaded whole is edited
                        // where it is shown; anything else is only read.
                        match files::editable(content) {
                            Some(Ok(script)) => {
                                editing = Some((script, content.path.clone(), text))
                            }
                            _ => this.file_view.update(cx, |input, cx| {
                                input.set_highlighter("text", cx);
                                input.set_value(text, window, cx);
                            }),
                        }
                    }
                }
                if let Some((script, path, text)) = editing {
                    this.begin_editing(script, path, text, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layers.close(Layer::FilePreview) {
            // An unsaved edit stays as the file's draft.
            self.file_edit = None;
            self.files.close_preview();
            self.file_image = None;
            self.file_rich_preview = None;
            self.file_workbook = None;
            self.file_problem = None;
            self.file_origin = None;
            self.document_passage = None;
            self.file_as_text = false;
            // A note about the previewed file is not about the list.
            self.file_notice = None;
            self.restore_focus(window, cx);
            // A file revealed from the palette has no listing under it yet.
            self.ensure_files(window, cx);
            cx.notify();
        }
    }

    /// One entry of the folder shown, as a record row: a folder's or a
    /// file's icon, its name, a file's size as the value; its actions (open
    /// in the centre, rename, move to the trash, last and in the danger
    /// colour) are icon buttons that show under the pointer. A click opens
    /// a folder, or previews a file.
    fn file_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        /// The hover group of one file's row and its actions.
        const FILE_ROW: &str = "file-row";
        let Some(entry) = self.files.entries.get(index) else {
            return div().into_any_element();
        };
        let path = files::join(&self.files.path, &entry.name);
        let is_dir = entry.is_dir;
        let hover = cx.theme().list_hover;
        let (renamed, trashed) = (path.clone(), path.clone());
        // A file opens in the centre beside the conversation's tab, as the
        // WebView's Open in center on a file row does.
        let centre = (!is_dir && self.state.session.is_some()).then(|| {
            let opened = path.clone();
            surfaces::icon_action(
                ("file-centre", index),
                "external-link",
                tr("Open in centre"),
                surfaces::IconTone::Faded,
                cx,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_in_centre(opened.clone(), window, cx)
            }))
        });
        // The actions lie over the row's right end under the pointer, on
        // the row's hover ground, so they take no width: the size sits
        // flush right until they show.
        let actions = div()
            .absolute()
            .top_0()
            .right(px(12.))
            .h(px(surfaces::PANEL_ROW_HEIGHT))
            .h_flex()
            .items_center()
            .bg(hover)
            .invisible()
            .group_hover(FILE_ROW, |style| style.visible())
            .children(centre)
            .child(
                surfaces::icon_action(
                    ("file-rename", index),
                    "edit",
                    tr("Rename"),
                    surfaces::IconTone::Faded,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    // The row underneath opens the entry.
                    cx.stop_propagation();
                    this.start_naming(Naming::Rename(renamed.clone()), window, cx)
                })),
            )
            .child(
                surfaces::danger_action(
                    ("file-trash", index),
                    "trash",
                    tr("Move to the project's trash"),
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.ask_trash_file(trashed.clone(), cx)
                })),
            );
        let mut row = surfaces::record_row(("file-entry", index), entry.name.clone())
            .icon(if is_dir { "folder" } else { "doc" })
            .value_column();
        if !is_dir {
            row = row.value(files::size_label(entry.size));
        }
        // The panel's inset with the row's own; one height for the list.
        div()
            .relative()
            .group(FILE_ROW)
            .w_full()
            .px_2()
            .child(
                row.h(px(surfaces::PANEL_ROW_HEIGHT))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // What was said about the last change is about another place now.
                        this.file_notice = None;
                        this.file_problem = None;
                        if is_dir {
                            this.load_directory(path.clone(), window, cx);
                        } else {
                            this.open_file(path.clone(), window, cx);
                        }
                    })),
            )
            // Over the row, so painted after it.
            .child(actions)
            .into_any_element()
    }

    fn render_preview(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.bind_local_text_selection(window, cx);
        if let (Some(ticket), Some((path, reader))) =
            (self.files.preview_ticket(), &self.file_sequences)
        {
            if ticket.path == *path {
                self.bind_sequence_reader(
                    reader.clone(),
                    self.document_owner(crate::document_selection::Preview::Project(ticket)),
                    cx,
                );
            }
        }

        if let (Some(ticket), Some((path, Ok(reader)))) =
            (self.files.preview_ticket(), &self.file_pages)
        {
            if ticket.path == *path {
                self.bind_pdf_reader(
                    reader.clone(),
                    self.document_owner(crate::document_selection::Preview::Project(ticket)),
                    cx,
                );
            }
        }

        if let (Some(ticket), Some((path, reader))) =
            (self.files.preview_ticket(), &self.file_workbook)
        {
            if ticket.path == *path {
                self.bind_workbook_reader(
                    reader.clone(),
                    self.document_owner(crate::document_selection::Preview::Project(ticket)),
                    cx,
                );
            }
        }
        if let (Some(ticket), Some((path, reader))) =
            (self.files.preview_ticket(), &self.file_rich_preview)
        {
            if ticket.path == *path {
                self.bind_document_reader(
                    reader.clone(),
                    self.document_owner(crate::document_selection::Preview::Project(ticket)),
                    cx,
                );
            }
        }
        let message = |text: &'static str| surfaces::panel_empty(text, cx).into_any_element();
        if let Some((path, image)) = self
            .file_image
            .as_ref()
            .filter(|(path, _)| self.files.preview_path.as_deref() == Some(path.as_str()))
        {
            return self.render_picture(path, image.clone(), window, cx);
        }
        let Some(content) = &self.files.preview else {
            return match &self.files.error {
                Some(error) => div()
                    .p_3()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(crate::i18n::host(error))
                    .into_any_element(),
                None => message(tr("Loading preview…")),
            };
        };
        let preview = match files::preview_mode(content) {
            PreviewMode::Binary if crate::favorites::is_image(&content.path) => {
                match &self.file_problem {
                    Some(problem) => div()
                        .p_3()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(problem))
                        .into_any_element(),
                    None => message(tr("Loading the picture…")),
                }
            }
            PreviewMode::Binary
                if crate::pdf_pages::is_pdf(&content.path) && !self.file_as_text =>
            {
                self.render_pdf_pages(&content.path, cx)
            }
            PreviewMode::Binary if wisp_app::workbook::is_workbook(&content.path) => {
                match self
                    .file_workbook
                    .as_ref()
                    .filter(|(path, _)| *path == content.path)
                {
                    Some((_, book)) => div()
                        .flex_1()
                        .min_h_0()
                        .child(book.clone())
                        .into_any_element(),
                    None => message(tr("Loading workbook…")),
                }
            }
            PreviewMode::Binary if wisp_app::document_preview::is_supported(&content.path) => {
                match self
                    .file_rich_preview
                    .as_ref()
                    .filter(|(path, _)| *path == content.path)
                {
                    Some((_, reader)) => div()
                        .flex_1()
                        .min_h_0()
                        .child(reader.clone())
                        .into_any_element(),
                    None => message(tr("Loading preview…")),
                }
            }
            PreviewMode::Binary if files::is_document(&content.path) => {
                match self
                    .file_document
                    .as_ref()
                    .filter(|(path, _)| *path == content.path)
                {
                    None => message(tr("Turning the document into text…")),
                    Some((_, Err(problem))) => div()
                        .p_3()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(problem))
                        .into_any_element(),
                    Some((path, Ok(text))) => div()
                        .v_flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .h_flex()
                                .gap_2()
                                .px_3()
                                .pt_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(if crate::pdf_pages::is_pdf(path) {
                                            tr("The PDF's text and tables, to read and copy.")
                                        } else {
                                            tr("The document's text and tables, to read; its layout and pictures are not shown. Open it with the system's application for the original.")
                                        }),
                                )
                                .when(crate::pdf_pages::is_pdf(path), |bar| {
                                    bar.child(
                                        Button::new("file-pdf-pages")
                                            .label(tr("Show the pages"))
                                            .xsmall()
                                            .ghost()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.document_passage = None;
                this.file_as_text = false;
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                        .child(
                            div().flex_1().min_h_0().p_3().child(
                                surfaces::markdown(
                                    SharedString::from(format!("document-{path}")),
                                    text.clone(),
                                    window,
                                    cx,
                                )
                                .selectable(true)
                                .on_selection(self.local_document_listener(cx))
                                .scrollable(true),
                            ),
                        )
                        .into_any_element(),
                }
            }
            PreviewMode::Binary if files::is_video(&content.path) => {
                let path = self.preview_on_disk();
                div()
                    .v_flex()
                    .gap_3()
                    .p_3()
                    .child(surfaces::settings_note(
                        tr("Play this video with the system's media player."),
                        cx,
                    ))
                    .when_some(path, |view, path| {
                        view.child(
                            surfaces::outlined_action(
                                "file-play-video",
                                "video",
                                tr("Open in system player"),
                                cx,
                            )
                            .on_click(move |_, _, cx| cx.open_with_system(&path)),
                        )
                    })
                    .into_any_element()
            }
            PreviewMode::Binary => message(tr("This file is not text. Preview is not available.")),
            PreviewMode::Markdown => div()
                .flex_1()
                .min_h_0()
                .p_3()
                .child(
                    surfaces::markdown(
                        SharedString::from(format!("file-preview-{}", content.path)),
                        content.text.clone().unwrap_or_default(),
                        window,
                        cx,
                    )
                    .selectable(true)
                    .on_selection(self.local_document_listener(cx))
                    .scrollable(true),
                )
                .into_any_element(),
            PreviewMode::Text => {
                if let Some((_, read)) = self
                    .file_sequences
                    .as_ref()
                    .filter(|(path, _)| *path == content.path)
                {
                    return self.render_sequences(read.clone(), &self.file_view, cx);
                }
                if let Some((_, read)) = self
                    .file_structure
                    .as_ref()
                    .filter(|(path, _)| *path == content.path)
                {
                    return self.render_structure(read.clone(), &self.file_view, cx);
                }
                if let Some((_, book)) = self
                    .file_rich_preview
                    .as_ref()
                    .filter(|(path, _)| path == &content.path)
                {
                    return if files::is_html(&content.path) {
                        self.render_html(book, &self.file_view, cx)
                    } else {
                        self.render_notebook(book, &self.file_view, cx)
                    };
                }
                if let Some((_, table)) = self
                    .file_workbook
                    .as_ref()
                    .filter(|(path, _)| path == &content.path)
                {
                    self.render_table(table.clone(), &self.file_view, cx)
                } else if self.live_edit().is_some() {
                    self.render_file_editor(cx).into_any_element()
                } else {
                    self.render_text_preview()
                }
            }
        };
        if std::path::Path::new(&content.path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
        {
            self.with_docx_review(&content.path, preview, cx)
        } else {
            preview
        }
    }

    /// Verbatim text. Disabled keeps selection, copy and keyboard scrolling
    /// but no edits.
    fn render_text_preview(&self) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .child(
                gpui_component::input::Input::new(&self.file_view)
                    .disabled(true)
                    .h_full(),
            )
            .into_any_element()
    }

    /// A native HTML page and its original source share the same preview lifetime.
    pub(super) fn render_html(
        &self,
        page: &Entity<super::notebook_reader::Reader>,
        text: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let switch = Button::new("file-html-switch")
            .label(if self.file_as_text {
                tr("Show the page")
            } else {
                tr("Show the source")
            })
            .xsmall()
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.document_passage = None;
                this.file_as_text = !this.file_as_text;
                cx.notify();
            }));
        let bar=div().h_flex().gap_2().px_3().py_1().child(
            div().flex_1().text_xs().text_color(cx.theme().muted_foreground)
                .child(tr("Native page preview with embedded, file and HTTP images. Scripts, interactive controls and styles are not supported.")),
        ).child(switch);
        let body = if self.file_as_text {
            div()
                .flex_1()
                .min_h_0()
                .child(surfaces::input(text, cx).disabled(true).h_full())
                .into_any_element()
        } else {
            div()
                .v_flex()
                .flex_1()
                .min_h_0()
                .child(page.clone())
                .into_any_element()
        };
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(bar)
            .child(body)
            .into_any_element()
    }

    /// The native model reader has the same source switch for local/SSH files.
    pub(super) fn render_structure(
        &self,
        reader: Entity<super::molecule_reader::Reader>,
        input: &Entity<gpui_component::input::InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let switch = Button::new("file-structure-switch")
            .label(if self.file_as_text {
                tr("Show the drawing")
            } else {
                tr("Show as text")
            })
            .xsmall()
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.document_passage = None;
                this.file_as_text = !this.file_as_text;
                cx.notify();
            }));
        let body = if self.file_as_text {
            super::surfaces::input(input, cx)
                .disabled(true)
                .h_full()
                .into_any_element()
        } else {
            reader.into_any_element()
        };
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(div().h_flex().px_3().py_1().child(switch))
            .child(body)
            .into_any_element()
    }

    /// The same selectable sequence reader is used by local and SSH previews.
    pub(super) fn render_sequences(
        &self,
        reader: Entity<super::sequence_reader::Reader>,
        input: &Entity<gpui_component::input::InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let switch = Button::new("file-sequences-switch")
            .label(if self.file_as_text {
                tr("Show as sequences")
            } else {
                tr("Show as text")
            })
            .xsmall()
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.document_passage = None;
                this.file_as_text = !this.file_as_text;
                cx.notify();
            }));
        let body = if self.file_as_text {
            super::surfaces::input(input, cx)
                .disabled(true)
                .h_full()
                .into_any_element()
        } else {
            reader.into_any_element()
        };
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(div().h_flex().px_3().py_1().child(switch))
            .child(body)
            .into_any_element()
    }

    /// A PDF's first pages, drawn, with a switch to its text.
    fn render_pdf_pages(&self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let switch = Button::new("file-pdf-switch")
            .label(tr("Show the text"))
            .xsmall()
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.document_passage = None;
                this.file_as_text = true;
                cx.notify();
            }));
        let pages = self
            .file_pages
            .as_ref()
            .filter(|(shown, _)| shown == path)
            .map(|(_, pages)| pages);
        let body = match pages {
            None => surfaces::panel_empty(tr("Drawing the pages…"), cx).into_any_element(),
            Some(Err(error)) => div()
                .text_color(cx.theme().danger)
                .p_3()
                .child(crate::i18n::host(error))
                .into_any_element(),
            Some(Ok(reader)) => reader.clone().into_any_element(),
        };
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(div().h_flex().justify_end().child(switch))
            .child(body)
            .into_any_element()
    }

    /// A notebook as its cells and outputs, with a switch to its text.
    pub(super) fn render_notebook(
        &self,
        book: &Entity<super::notebook_reader::Reader>,
        text: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bar = div().h_flex().px_3().py_1().child(
            Button::new("file-notebook-switch")
                .label(if self.file_as_text {
                    tr("Show as a notebook")
                } else {
                    tr("Show as text")
                })
                .xsmall()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.document_passage = None;
                    this.file_as_text = !this.file_as_text;
                    cx.notify();
                })),
        );
        let body = if self.file_as_text {
            div()
                .flex_1()
                .min_h_0()
                .child(surfaces::input(text, cx).disabled(true).h_full())
                .into_any_element()
        } else {
            div()
                .v_flex()
                .flex_1()
                .min_h_0()
                .child(book.clone())
                .into_any_element()
        };
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(bar)
            .child(body)
            .into_any_element()
    }

    /// CSV/TSV uses the same native range/cell reader as workbook previews.
    pub(super) fn render_table(
        &self,
        reader: Entity<super::workbook_view::Reader>,
        text: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bar = div().h_flex().gap_3().px_3().py_1().child(
            Button::new("file-table-switch")
                .label(if self.file_as_text {
                    tr("Show as a table")
                } else {
                    tr("Show as text")
                })
                .xsmall()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.document_passage = None;
                    this.file_as_text = !this.file_as_text;
                    cx.notify();
                })),
        );
        let body = if self.file_as_text {
            super::surfaces::input(text, cx)
                .disabled(true)
                .h_full()
                .into_any_element()
        } else {
            reader.into_any_element()
        };
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(bar)
            .child(body)
            .into_any_element()
    }

    /// Rendered readers supply passages through their current preview owner,
    /// rather than reading the hidden source input.
    pub(super) fn preview_rendered_selectable(&self) -> bool {
        let Some(content) = &self.files.preview else {
            return false;
        };
        match files::preview_mode(content) {
            PreviewMode::Markdown => true,
            PreviewMode::Binary => {
                files::is_document(&content.path) || wisp_app::workbook::is_workbook(&content.path)
            }
            PreviewMode::Text => {
                !self.file_as_text
                    && (files::html_page(content)
                        || wisp_app::notebook::is_notebook(&content.path)
                        || self
                            .file_sequences
                            .as_ref()
                            .is_some_and(|(path, _)| path == &content.path)
                        || self
                            .file_workbook
                            .as_ref()
                            .is_some_and(|(path, _)| path == &content.path))
            }
        }
    }

    pub(super) fn preview_text_selectable(&self) -> bool {
        let Some(content) = &self.files.preview else {
            return false;
        };
        let shown = |other: Option<&String>| other.is_some_and(|other| other == &content.path);
        let rendered = shown(self.file_sequences.as_ref().map(|(at, _)| at))
            || shown(self.file_structure.as_ref().map(|(at, _)| at))
            || shown(self.file_workbook.as_ref().map(|(at, _)| at));
        files::text_preview_selectable(content, self.file_as_text, rendered)
    }

    /// Looks up which tool call wrote the file being previewed.
    fn load_file_origin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(path)) =
            (self.state.project.clone(), self.files.preview_path.clone())
        else {
            return;
        };
        let reply = self
            .backend
            .file_origin(project, self.state.session.clone(), path.clone());
        self.receive_file_origin(path, reply, window, cx);
    }

    fn receive_file_origin(
        &mut self,
        path: String,
        reply: Reply<Option<wisp_server::desktop::FileOrigin>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.state.selection();
        self.file_origin_request = self.file_origin_request.wrapping_add(1);
        let request = self.file_origin_request;
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                if this.file_origin_request == request
                    && this.state.current(&selection)
                    && this.files.preview_path.as_deref() == Some(path.as_str())
                {
                    this.file_origin = Some((path, result));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Links to the producing call at the time each generated input was read.
    pub(super) fn upstream_inputs(
        &self,
        origin: &wisp_server::desktop::FileOrigin,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let project = self.state.project.as_ref()?;
        if origin.upstream.is_empty() {
            return None;
        }
        let mut group = div().v_flex().items_start().gap_1().child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(tr("Earlier producing calls")),
        );
        for (index, path) in origin.upstream.iter().enumerate() {
            let project = project.clone();
            let path = path.clone();
            let session = origin.session.clone();
            let before = origin.cell_index;
            group = group.child(
                Button::new(("origin-input", index))
                    .label(path.clone())
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_panel_tab(PanelTab::Files, window, cx);
                        this.open_file(path.clone(), window, cx);
                        let reply = this.backend.upstream_file_origin(
                            project.clone(),
                            session.clone(),
                            path.clone(),
                            before,
                        );
                        this.receive_file_origin(path.clone(), reply, window, cx);
                    })),
            );
        }
        Some(group)
    }

    /// Where the previewed file came from, once it was asked.
    fn render_file_origin(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let (path, found) = self.file_origin.as_ref()?;
        if self.files.preview_path.as_deref() != Some(path.as_str()) {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let mut block = div()
            .v_flex()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(cx.theme().border);
        match found {
            Err(problem) => {
                block = block.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(problem)),
                );
            }
            Ok(origin) => {
                block = block.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(files::origin_line(origin.as_ref())),
                );
                if let Some(origin) = origin {
                    let detail = files::origin_detail(origin);
                    if !detail.is_empty() {
                        block = block.child(
                            div()
                                .id("file-origin-scroll")
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .child(
                                    surfaces::markdown("file-origin-detail", detail, window, cx)
                                        .selectable(true),
                                ),
                        );
                    }
                    block = block.children(self.upstream_inputs(origin, cx));
                    if let Some(project) = self.state.project.clone() {
                        let session = origin.session.clone();
                        block = block.child(
                            div().h_flex().child(
                                Button::new("file-origin-open")
                                    .label(tr("Open the conversation"))
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_session(
                                            project.clone(),
                                            session.clone(),
                                            window,
                                            cx,
                                        )
                                    })),
                            ),
                        );
                    }
                }
            }
        }
        Some(block)
    }

    /// The previewed file as the Files tab draws it, and the centre too:
    /// a header with its name, what is known of it, its actions and `last`
    /// (Back to files in the Files tab), where it came from once asked, a
    /// note on the last action, the editor's and the picture's bars, and
    /// the preview itself.
    pub(super) fn preview_parts(
        &self,
        back: Option<AnyElement>,
        place: Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let name = self.files.preview_path.as_deref().unwrap_or_default();
        let name = files::file_name(name).to_string();
        let mut note = self
            .files
            .preview
            .as_ref()
            .map(files::preview_note)
            .unwrap_or_default();
        // The WebView's Save shows only while there is something to save;
        // the line under the name says so as well.
        if self.live_edit().is_some_and(|edit| edit.dirty) {
            if !note.is_empty() {
                note.push_str(" · ");
            }
            note.push_str(tr("Not saved"));
        }
        let note = (!note.is_empty()).then(|| note.into());
        // Back first, at the left of the name, in every kind of preview;
        // then where to show it, attach, and More.
        let header =
            surfaces::panel_header_led(back, name, note, cx).child(self.file_actions(place, cx));
        let mut parts = vec![header.into_any_element()];
        parts.extend(
            self.render_file_origin(window, cx)
                .map(IntoElement::into_any_element),
        );
        // What an action on the file just did.
        parts.extend(self.file_notice.as_ref().map(|notice| {
            div()
                .px_3()
                .py_1()
                .text_xs()
                .text_color(muted)
                .child(notice.clone())
                .into_any_element()
        }));
        parts.extend(
            self.render_file_editor_bar(cx)
                .map(IntoElement::into_any_element),
        );
        parts.extend(
            self.render_picture_bar(cx)
                .map(IntoElement::into_any_element),
        );
        parts.extend(
            self.document_actions(false, cx)
                .map(IntoElement::into_any_element),
        );
        parts.push(
            div()
                .v_flex()
                .flex_1()
                .min_h_0()
                .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.button == MouseButton::Right {
                        this.open_document_selection_actions(false, cx);
                    }
                }))
                .child(self.render_preview(window, cx))
                .into_any_element(),
        );
        parts
    }

    /// The rest of what can be done in the folder shown, under the Files
    /// header's More button: each an icon and a word.
    fn files_menu(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        type Run = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let item = |id: &'static str,
                    icon_name: &str,
                    label: &'static str,
                    run: Run,
                    cx: &mut Context<Self>| {
            Self::menu_item(id, icon_name, label, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.layers.close(Layer::FilesMenu);
                    run(this, window, cx);
                    cx.notify();
                },
            ))
        };
        div()
            .id("files-menu")
            .absolute()
            .top(px(surfaces::ICON_BUTTON + 4.))
            .right_0()
            .w(px(240.))
            .max_h(surfaces::menu_room(None, false))
            .overflow_y_scroll()
            .v_flex()
            .p_1()
            .occlude()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(surfaces::surface_border(cx))
            .bg(cx.theme().popover)
            .shadow_md()
            .child(item(
                "files-upload",
                "upload",
                tr("Upload files into this folder"),
                |this, window, cx| this.upload_into_folder(window, cx),
                cx,
            ))
            .child(item(
                "files-reload",
                "refresh",
                tr("Reload"),
                |this, window, cx| this.reload_files(window, cx),
                cx,
            ))
            .child(item(
                "files-terminal",
                "terminal",
                tr("Open a terminal in this folder"),
                |this, window, cx| this.open_terminal_here(window, cx),
                cx,
            ))
    }

    pub(super) fn render_files(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let previewing = self.layers.contains(Layer::FilePreview);
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let panel = surfaces::side_panel(cx)
            .w(px(if previewing { 480. } else { 340. }))
            .min_w(px(240.));

        if previewing {
            let back = surfaces::icon_action(
                "file-preview-back",
                "arrow-left",
                tr("Back to files"),
                surfaces::IconTone::Faded,
                cx,
            )
            .on_click(cx.listener(|this, _, window, cx| this.close_preview(window, cx)));
            // From the side panel the file can open in the centre.
            let centre = self
                .state
                .session
                .is_some()
                .then(|| self.files.preview_path.clone())
                .flatten()
                .map(|path| {
                    surfaces::icon_action(
                        "file-preview-centre",
                        "external-link",
                        tr("Open in centre"),
                        surfaces::IconTone::Faded,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_in_centre(path.clone(), window, cx)
                    }))
                    .into_any_element()
                });
            return panel
                .children(self.preview_parts(Some(back.into_any_element()), centre, window, cx))
                .into_any_element();
        }

        let panel = panel.child(self.panel_tabs(cx));
        match self.panel_tab {
            PanelTab::Runs => {
                return panel
                    .child(self.render_runs_tab(window, cx))
                    .into_any_element();
            }
            PanelTab::Environments => {
                return panel.child(self.render_hosts_tab(cx)).into_any_element();
            }
            PanelTab::Artifacts => {
                return panel
                    .child(self.render_artifacts_tab(window, cx))
                    .into_any_element();
            }
            PanelTab::Memos => {
                return panel.child(self.render_memos_tab(cx)).into_any_element();
            }
            PanelTab::Memory => {
                return panel.child(self.render_memory_tab(cx)).into_any_element();
            }
            PanelTab::Highlights => {
                return panel
                    .child(self.render_highlights_tab(cx))
                    .into_any_element();
            }
            PanelTab::Notebook => {
                return panel
                    .child(self.render_notebook_tab(window, cx))
                    .into_any_element();
            }
            PanelTab::Agents => {
                return panel
                    .child(self.render_agents_tab(window, cx))
                    .into_any_element();
            }
            PanelTab::Aside => {
                return panel
                    .child(self.render_aside_tab(window, cx))
                    .into_any_element();
            }
            PanelTab::Provenance => {
                return panel
                    .child(self.render_provenance_tab(cx))
                    .into_any_element();
            }
            PanelTab::Files => {}
        }
        let panel = panel.children(self.render_locations(cx));
        if let Some(remote) = self.render_remote_files(window, cx) {
            return panel.child(remote).into_any_element();
        }
        let location = if self.files.path.is_empty() {
            tr("Project root").to_string()
        } else {
            self.files.path.clone()
        };
        let parent = files::parent(&self.files.path);
        // The folder shown is the header's title; going up, reading it
        // again and adding to it are its actions. How the folder is laid
        // out and the name to look for are the line under it.
        // The header's actions: up, a new file, a new folder, and More for
        // the rest (upload, reload, a terminal here). The search, the view
        // and the order are the line under it.
        let menu_open = self.layers.contains(Layer::FilesMenu);
        let mut more = div().relative().flex_none().child(
            surfaces::icon_action(
                "files-more",
                "more",
                tr("More for this folder"),
                if menu_open {
                    surfaces::IconTone::Ink
                } else {
                    surfaces::IconTone::Faded
                },
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.layers.close(Layer::FilesMenu) {
                    this.layers.open(Layer::FilesMenu);
                }
                cx.notify();
            })),
        );
        if menu_open {
            more = more.child(deferred(self.files_menu(cx)));
        }
        let mut panel = panel
            .child(
                surfaces::panel_header(location, None, cx)
                    .child(
                        surfaces::icon_action(
                            "files-up",
                            "up",
                            tr("Up"),
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .disabled(parent.is_none())
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if let Some(parent) = parent.clone() {
                                    this.load_directory(parent, window, cx);
                                }
                            },
                        )),
                    )
                    .child(
                        surfaces::icon_action(
                            "files-new-file",
                            "note-plus",
                            tr("New file here"),
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_naming(Naming::File, window, cx)
                        })),
                    )
                    .child(
                        surfaces::icon_action(
                            "files-new-folder",
                            "folder-plus",
                            tr("New folder here"),
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_naming(Naming::Folder, window, cx)
                        })),
                    )
                    .child(more),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        // White, with the fields' line (turning teal on focus), as every field is.
                        surfaces::field_focused(
                            self.file_search.focus_handle(cx).is_focused(window),
                            cx,
                        )
                        .flex_1()
                        .min_w_0()
                        .child(
                            super::surfaces::input(&self.file_search, cx)
                                .small()
                                .appearance(false)
                                .cleanable(true),
                        ),
                    )
                    .child(
                        surfaces::icon_action(
                            "files-view",
                            if self.files.grid { "list" } else { "grid" },
                            if self.files.grid {
                                tr("Show as a list")
                            } else {
                                tr("Show as tiles")
                            },
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.files.grid = !this.files.grid;
                            this.save_files_view(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        surfaces::icon_action(
                            "files-sort",
                            "sort",
                            crate::i18n::fill(
                                tr("Change the order (now: {})"),
                                &[&self.files.sort.label()],
                            ),
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let next = this.files.sort.next();
                            this.files.set_sort(next);
                            this.save_files_sort(window, cx);
                            cx.notify();
                        })),
                    ),
            );
        if let Some(problem) = &self.file_problem {
            panel = panel.child(div().px_3().pt_2().child(error_banner(problem, cx)));
        }
        if let Some(naming) = self
            .file_naming
            .as_ref()
            .filter(|_| self.layers.contains(Layer::FileName))
        {
            panel = panel.child(
                div()
                    .v_flex()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(border)
                    .child(div().text_xs().text_color(muted).child(naming.title()))
                    .child(super::surfaces::input(&self.file_name_input, cx).small())
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(
                                Button::new("file-name-save")
                                    .label(tr("Save"))
                                    .small()
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_file_name(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("file-name-cancel")
                                    .label(tr("Cancel"))
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.layers.close(Layer::FileName);
                                        this.file_naming = None;
                                        this.file_problem = None;
                                        this.focus_composer(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        if let Some(path) = self
            .file_trashing
            .as_ref()
            .filter(|_| self.layers.contains(Layer::ConfirmTrashFile))
        {
            panel = panel.child(
                div()
                    .v_flex()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(border)
                    .child(div().text_sm().child(crate::i18n::fill(tr("Move {} to the project's trash? It is kept in .wisp/trash, not erased."), &[&files::file_name(path)])))
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(
                                Button::new("file-trash-confirm")
                                    .icon(glyph("trash"))
                                    .label(tr("Move to trash"))
                                    .small()
                                    .danger()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.trash_file(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("file-trash-cancel")
                                    .label(tr("Keep"))
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.layers.close(Layer::ConfirmTrashFile);
                                        this.file_trashing = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        if let Some(notice) = &self.file_notice {
            panel = panel.child(
                div()
                    .px_3()
                    .pt_2()
                    .text_xs()
                    .text_color(muted)
                    .child(notice.clone()),
            );
        }
        if let Some(error) = &self.files.error {
            panel = panel.child(
                div()
                    .px_3()
                    .py_3()
                    .text_color(cx.theme().danger)
                    .child(crate::i18n::host(error)),
            );
        }
        // While a name is looked for, what was found stands in for the folder.
        if self.files.search.active() {
            let hits = self.files.search.hits.as_ref().map_or(0, Vec::len);
            let hint = match &self.files.search.hits {
                None => Some(tr("Searching…")),
                Some(found) if found.is_empty() => {
                    Some(tr("No file in this project has that name."))
                }
                Some(_) => None,
            };
            if let Some(hint) = hint {
                return panel
                    .child(surfaces::panel_empty(hint, cx))
                    .into_any_element();
            }
            return panel
                .child(
                    uniform_list(
                        "file-hits",
                        hits,
                        cx.processor(|this, range: Range<usize>, _window, cx| {
                            range
                                .map(|index| this.file_hit_row(index, cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
                .into_any_element();
        }
        let hint = if self.files.loading && self.files.entries.is_empty() {
            Some(tr("Loading…"))
        } else if self.files.loaded && self.files.entries.is_empty() {
            Some(tr("This folder is empty."))
        } else {
            None
        };
        if let Some(hint) = hint {
            return panel
                .child(surfaces::panel_empty(hint, cx))
                .into_any_element();
        }
        if self.files.grid {
            return panel.child(self.file_grid(cx)).into_any_element();
        }
        panel
            .child(
                uniform_list(
                    "file-entries",
                    self.files.entries.len(),
                    cx.processor(|this, range: Range<usize>, _window, cx| {
                        range
                            .map(|index| this.file_row(index, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
            .into_any_element()
    }

    /// The folder as tiles: a picture as itself, anything else as its kind,
    /// with its name under it. A click opens it as a row's does.
    fn file_grid(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let muted = cx.theme().muted_foreground;
        let hover = cx.theme().list_hover;
        let root = self
            .state
            .project
            .as_ref()
            .and_then(|id| self.projects.iter().find(|project| &project.id == id))
            .map(|project| std::path::PathBuf::from(&project.workspace_dir))
            .filter(|root| !root.as_os_str().is_empty());
        let mut tiles = div().flex().flex_wrap().gap_2().p_2();
        for (index, entry) in self
            .files
            .entries
            .iter()
            .enumerate()
            .take(files::GRID_LIMIT)
        {
            let path = files::join(&self.files.path, &entry.name);
            let is_dir = entry.is_dir;
            let picture = (!is_dir && files::thumbnail(&entry.name, entry.size))
                .then(|| root.as_ref().and_then(|root| files::on_disk(root, &path)))
                .flatten();
            let face = match picture {
                Some(file) => div()
                    .size(px(72.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .child(
                        img(file)
                            .max_w_full()
                            .max_h_full()
                            .object_fit(ObjectFit::Contain),
                    ),
                None => div()
                    .size(px(72.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .child(
                        crate::assets::icon(if is_dir { "folder" } else { "doc" })
                            .size_8()
                            .text_color(muted),
                    ),
            };
            let name = if is_dir {
                format!("{}/", entry.name)
            } else {
                entry.name.clone()
            };
            tiles = tiles.child(
                div()
                    .id(("file-tile", index))
                    .v_flex()
                    .items_center()
                    .gap_1()
                    .w(px(96.))
                    .p_1()
                    .rounded(cx.theme().radius)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(face)
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_center()
                            .text_xs()
                            .child(name),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.file_notice = None;
                        this.file_problem = None;
                        if is_dir {
                            this.load_directory(path.clone(), window, cx);
                        } else {
                            this.open_file(path.clone(), window, cx);
                        }
                    })),
            );
        }
        let mut grid = div()
            .id("file-grid")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(tiles);
        let more = self.files.entries.len().saturating_sub(files::GRID_LIMIT);
        if more > 0 {
            grid = grid.child(div().px_3().pb_3().text_xs().text_color(muted).child(
                crate::i18n::fill(
                    tr("{} more are not shown as tiles; the list shows every entry."),
                    &[&more],
                ),
            ));
        }
        grid
    }
}
