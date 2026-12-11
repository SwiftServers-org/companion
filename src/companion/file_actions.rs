//! Creating, renaming and deleting files and folders from the tree, and taking files dropped on
//! the tree from the computer.

use std::path::{Path, PathBuf};

use super::*;

/// The biggest file a drop can bring in.
const MAX_DROP: u64 = 64 * 1024 * 1024;

impl Companion {
    pub(super) fn new_file(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.target_dir.clone();
        self.start_tree_edit(TreeEdit::NewFile { dir }, window, cx);
    }

    pub(super) fn new_folder(
        &mut self,
        _: &NewFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = self.target_dir.clone();
        self.start_tree_edit(TreeEdit::NewFolder { dir }, window, cx);
    }

    pub(super) fn start_tree_edit(
        &mut self,
        edit: TreeEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.server.is_none() {
            return;
        }
        self.row_menu = None;
        self.tree_error = None;
        let (text, selected) = match &edit {
            TreeEdit::Rename { path } => {
                let name = file_name(path).to_owned();
                // Select the name without its extension, as file managers do.
                let stem = match name.rfind('.') {
                    Some(dot) if dot > 0 => dot,
                    _ => name.len(),
                };
                (name, 0..stem)
            }
            _ => (String::new(), 0..0),
        };
        if let TreeEdit::NewFile { dir } | TreeEdit::NewFolder { dir } = &edit
            && self.expanded.insert(dir.clone())
            && !self.dirs.contains_key(dir)
        {
            self.load_dir(dir.clone(), cx);
        }
        self.tree_field
            .update(cx, |field, cx| field.set(&text, selected, cx));
        self.tree_edit = Some(edit);
        window.focus(&self.tree_field.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn on_tree_field(
        &mut self,
        event: &FieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FieldEvent::Submit(name) => self.finish_tree_edit(name.trim().to_owned(), window, cx),
            FieldEvent::Cancel => {
                self.tree_edit = None;
                self.tree_error = None;
                cx.notify();
            }
            FieldEvent::Changed(_) | FieldEvent::Up | FieldEvent::Down => {}
        }
    }

    pub(super) fn finish_tree_edit(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(api), Some(server), Some(edit)) = (
            self.api.clone(),
            self.server.clone(),
            self.tree_edit.clone(),
        ) else {
            return;
        };
        if let Some(problem) = name_problem(&name) {
            self.tree_error = Some(problem.into());
            return cx.notify();
        }
        if let TreeEdit::Rename { path } = &edit
            && file_name(path) == name
        {
            self.tree_edit = None;
            return cx.notify();
        }
        let dir = match &edit {
            TreeEdit::NewFile { dir } | TreeEdit::NewFolder { dir } => dir.clone(),
            TreeEdit::Rename { path } => parent_of(path),
        };
        let taken = self.dirs.get(&dir).is_some_and(|state| {
            state
                .entries
                .iter()
                .any(|entry| entry.name.eq_ignore_ascii_case(&name))
        });
        if taken {
            self.tree_error = Some(format!("There's already something called {name} here."));
            return cx.notify();
        }
        let target = normalize_path(&format!("{dir}/{name}"));
        self.tree_edit = None;
        self.tree_error = None;
        cx.notify();
        let open_after = matches!(edit, TreeEdit::NewFile { .. }).then(|| target.clone());
        let renamed = match &edit {
            TreeEdit::Rename { path } => Some((path.clone(), target.clone())),
            _ => None,
        };
        let id = server.identifier.clone();
        let root = dir.clone();
        let task = cx.background_spawn(async move {
            match edit {
                TreeEdit::NewFile { .. } => api.write(&id, &target, ""),
                TreeEdit::NewFolder { .. } => api.create_folder(&id, &root, &name),
                TreeEdit::Rename { path } => api.rename(&id, &root, file_name(&path), &name),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.load_dir(dir, cx);
                match result {
                    Ok(()) => {
                        if let Some((from, to)) = renamed {
                            this.moved(&from, &to, window, cx);
                        }
                        if let Some(path) = open_after {
                            this.open_file(path, window, cx);
                        }
                    }
                    Err(error) => this.tree_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Follows a rename: the open file reopens under its new path, open folders keep their state.
    pub(super) fn moved(
        &mut self,
        from: &str,
        to: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = |path: &str| path == from || path.starts_with(&format!("{from}/"));
        let moved = |path: &str| format!("{to}{}", &path[from.len()..]);
        let open = self
            .editor
            .read(cx)
            .doc
            .as_ref()
            .map(|doc| doc.path.clone());
        if let Some(open) = open.filter(|open| inside(open)) {
            self.close_file(cx);
            self.open_file(moved(&open), window, cx);
        }
        self.expanded = self
            .expanded
            .iter()
            .map(|dir| if inside(dir) { moved(dir) } else { dir.clone() })
            .collect();
        self.dirs.retain(|dir, _| !inside(dir));
        if inside(&self.target_dir) {
            self.target_dir = moved(&self.target_dir);
        }
        self.reloads.retain(|path, _| !inside(path));
    }

    /// Files dragged in from the computer go into the folder the tree points at. Text goes
    /// through the panel's save; everything else is uploaded.
    pub(super) fn upload_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        let dir = self.target_dir.clone();
        let taken: Vec<String> = self
            .dirs
            .get(&dir)
            .map(|state| {
                state
                    .entries
                    .iter()
                    .map(|entry| entry.name.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        self.tree_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let folder = dir.clone();
            let outcome = cx
                .background_spawn(async move {
                    copy_in(&api, &server.identifier, &folder, &taken, paths)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(problems) = outcome {
                    this.tree_error = Some(problems);
                }
                this.load_dir(dir, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn delete(&mut self, path: String, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        self.confirm_delete = None;
        self.tree_error = None;
        let dir = parent_of(&path);
        let open = self
            .editor
            .read(cx)
            .doc
            .as_ref()
            .map(|doc| doc.path.clone());
        if open.is_some_and(|open| open == path || open.starts_with(&format!("{path}/"))) {
            self.close_file(cx);
        }
        let name = file_name(&path).to_owned();
        let root = dir.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { api.recycle(&server.identifier, &root, &name) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.tree_error = Some(error.to_string());
                }
                this.expanded.remove(&path);
                this.load_dir(dir, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// The tree row for naming a new file or folder, or renaming one.
    pub(super) fn edit_row(&self, depth: usize, is_file: bool, path: Option<String>) -> AnyElement {
        let (glyph, tone) = match (&path, is_file) {
            (Some(path), true) => ui::file_icon(file_name(path)),
            (None, true) => ("file", ui::faint()),
            (_, false) => ("folder", rgb(ui::FOLDER).into()),
        };
        div()
            .mx(px(6.))
            .h(px(28.))
            .pl(px(26. + depth as f32 * 14.))
            .pr(px(6.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .text_size(px(13.))
            .child(ui::icon(glyph, 16., tone))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(24.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .bg(ui::canvas())
                    .border_1()
                    .border_color(ui::mint())
                    .child(self.tree_field.clone()),
            )
            .into_any_element()
    }

    pub(super) fn render_row_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.row_menu.as_ref()?;
        let item = |id: &'static str, icon: &'static str, label: &'static str, danger: bool| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(if danger {
                    ui::danger()
                } else {
                    ui::secondary()
                })
                .hover(|style| style.bg(ui::hover()))
                .child(ui::icon(
                    icon,
                    15.,
                    if danger { ui::danger() } else { ui::faint() },
                ))
                .child(label)
        };
        let path = menu.path.clone();
        let mut list = div()
            .id("row-menu")
            .w(px(200.))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(ui::popover())
            .border_1()
            .border_color(ui::border())
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.row_menu = None;
                cx.notify();
            }));
        if !menu.is_file {
            let (file_dir, folder_dir) = (path.clone(), path.clone());
            list = list
                .child(
                    item("menu-new-file", "file-plus", "New file", false).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.start_tree_edit(
                                TreeEdit::NewFile {
                                    dir: file_dir.clone(),
                                },
                                window,
                                cx,
                            )
                        },
                    )),
                )
                .child(
                    item("menu-new-folder", "folder-plus", "New folder", false).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.start_tree_edit(
                                TreeEdit::NewFolder {
                                    dir: folder_dir.clone(),
                                },
                                window,
                                cx,
                            )
                        }),
                    ),
                )
                .child(div().my(px(4.)).h(px(1.)).bg(ui::border()));
        }
        let rename = path.clone();
        list = list
            .child(
                item("menu-rename", "pencil", "Rename", false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.start_tree_edit(
                            TreeEdit::Rename {
                                path: rename.clone(),
                            },
                            window,
                            cx,
                        )
                    },
                )),
            )
            .child(
                item("menu-delete", "trash-2", "Delete", true).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.row_menu = None;
                        this.confirm_delete = Some(path.clone());
                        cx.notify();
                    },
                )),
            );
        Some(
            deferred(anchored().position(menu.at).snap_to_window().child(list))
                .with_priority(2)
                .into_any_element(),
        )
    }

    pub(super) fn render_confirm_delete(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.confirm_delete.clone()?;
        let name = file_name(&path).to_owned();
        Some(
            deferred(
                div()
                    .id("confirm-delete")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(ui::tint(0x000000, 0.5))
                    .occlude()
                    .child(
                        div()
                            .w(px(380.))
                            .p(px(20.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .rounded(px(12.))
                            .bg(ui::surface())
                            .border_1()
                            .border_color(ui::border())
                            .shadow_lg()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(ui::text())
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(format!("Delete {name}?")),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(20.))
                                    .text_color(ui::muted())
                                    .child("It goes to the recycle bin on the panel's Files page, which keeps it for a day."),
                            )
                            .child(
                                div()
                                    .mt(px(12.))
                                    .flex()
                                    .justify_end()
                                    .gap(px(8.))
                                    .child(ui::ghost("delete-cancel", "Cancel").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.confirm_delete = None;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(ui::danger_button("delete-confirm", "Delete").on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.delete(path.clone(), cx)
                                        }),
                                    )),
                            ),
                    ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

/// Copies the dropped files into `dir`, and says what went wrong in one line per file.
fn copy_in(
    api: &Api,
    server: &str,
    dir: &str,
    taken: &[String],
    paths: Vec<PathBuf>,
) -> Result<(), String> {
    let mut problems = Vec::new();
    for path in paths {
        if let Err(problem) = copy_one(api, server, dir, taken, &path) {
            problems.push(problem);
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

fn copy_one(
    api: &Api,
    server: &str,
    dir: &str,
    taken: &[String],
    path: &Path,
) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("The name of {} isn't one I can use.", path.display()))?;
    let meta = std::fs::metadata(path).map_err(|error| format!("{name}: {error}"))?;
    if meta.is_dir() {
        return Err(format!("{name} is a folder. Make folders from the tree."));
    }
    if meta.len() > MAX_DROP {
        return Err(format!("{name} is over 64 MB."));
    }
    if taken.contains(&name.to_lowercase()) {
        return Err(format!(
            "There's already something called {name} in {dir}. Delete it first, or drop it into another folder."
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{name}: {error}"))?;
    let text = match String::from_utf8(bytes.clone()) {
        Ok(text) if !text.contains('\0') => Some(text.replace("\r\n", "\n")),
        _ => None,
    };
    let target = normalize_path(&format!("{dir}/{name}"));
    match text {
        Some(text) => api.write(server, &target, &text),
        None => api.upload(server, dir, name, bytes),
    }
    .map_err(|error| format!("Couldn't upload {name}: {error}"))
}
