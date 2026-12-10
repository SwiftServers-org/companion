//! Reloading a Skript script through the console and showing what Skript said.

use super::*;

impl Companion {
    pub(super) fn reload_script(
        &mut self,
        _: &ReloadScript,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self
            .editor
            .read(cx)
            .doc
            .as_ref()
            .map(|doc| doc.path.clone())
        else {
            return;
        };
        let Some(name) = reload::script_name(&path).filter(|_| reload::is_script(&path)) else {
            return;
        };
        if self.watch.is_some() || self.server.is_none() {
            return;
        }
        self.ensure_console(cx);
        let id = self.next_watch;
        self.next_watch += 1;
        self.watch = Some(Watch {
            id,
            path: path.clone(),
            name: name.clone(),
            collector: reload::Collector::new(&name),
            sent: false,
        });
        self.reloads.insert(path.clone(), ReloadRun::Saving);
        self.report_open = false;
        self.editor
            .update(cx, |editor, cx| editor.set_marks(Vec::new(), cx));
        let save = self.write_doc(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let saved = match save {
                Some(task) => task.await,
                None => true,
            };
            let _ = this.update(cx, |this, cx| {
                if !this.watch.as_ref().is_some_and(|watch| watch.id == id) {
                    return;
                }
                if !saved {
                    this.finish_reload(ReloadRun::Unanswered("The script couldn't be saved.".into()), cx);
                    return;
                }
                this.reloads.insert(path.clone(), ReloadRun::Reloading);
                if matches!(this.console_conn, ConsoleConn::Connected) {
                    this.send_reload(false, cx);
                }
                cx.notify();
            });
            cx.background_executor().timer(RELOAD_TIMEOUT).await;
            let _ = this.update(cx, |this, cx| {
                if this.watch.as_ref().is_some_and(|watch| watch.id == id) {
                    this.finish_reload(
                        ReloadRun::Unanswered(
                            "Skript didn't answer the reload. The server may be offline or busy; try again in a moment."
                                .into(),
                        ),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// Sends `sk reload` for the waiting reload once it's saved and the console is listening.
    pub(super) fn send_reload(&mut self, after_connect: bool, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        let Some(watch) = self.watch.as_mut() else {
            return;
        };
        let saved = matches!(self.reloads.get(&watch.path), Some(ReloadRun::Reloading));
        if watch.sent || !saved {
            return;
        }
        watch.sent = true;
        let (id, command) = (watch.id, format!("sk reload {}", watch.name));
        cx.spawn(async move |this, cx| {
            if after_connect {
                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;
            }
            let result = cx
                .background_spawn(async move { api.command(&server.identifier, &command) })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |this, cx| {
                    if this.watch.as_ref().is_some_and(|watch| watch.id == id) {
                        this.finish_reload(ReloadRun::Unanswered(error.to_string()), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn watch_line(&mut self, line: &str, cx: &mut Context<Self>) {
        let Some(watch) = self.watch.as_mut().filter(|watch| watch.sent) else {
            return;
        };
        if !watch.collector.started() && UNKNOWN_COMMAND.is_match(line) {
            self.finish_reload(
                ReloadRun::Unanswered(
                    "The server didn't recognise \u{201c}sk reload\u{201d}. Is Skript installed and enabled?".into(),
                ),
                cx,
            );
        } else if let Some(outcome) = watch.collector.push(line) {
            self.finish_reload(ReloadRun::Done(outcome), cx);
        }
    }

    pub(super) fn finish_reload(&mut self, run: ReloadRun, cx: &mut Context<Self>) {
        let Some(watch) = self.watch.take() else {
            return;
        };
        let quiet = match &run {
            ReloadRun::Done(Outcome::Loaded { problems, .. }) => visible(problems).is_empty(),
            _ => false,
        };
        self.reloads.insert(watch.path.clone(), run);
        self.report_open = !quiet;
        let marks = self.marks_for(&watch.path);
        self.editor.update(cx, |editor, cx| {
            if editor
                .doc
                .as_ref()
                .is_some_and(|doc| doc.path == watch.path)
            {
                editor.set_marks(marks, cx);
            }
        });
        cx.notify();
    }

    pub(super) fn marks_for(&self, path: &str) -> Vec<(usize, Severity)> {
        match self.reloads.get(path) {
            Some(ReloadRun::Done(
                Outcome::Loaded { problems, .. } | Outcome::Failed { problems, .. },
            )) => visible(problems)
                .iter()
                .map(|problem| (problem.line, problem.severity))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// What the last Skript reload of the open file said, docked under the editor.
    pub(super) fn render_report(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.report_open {
            return None;
        }
        let path = self.editor.read(cx).doc.as_ref()?.path.clone();
        let run = self.reloads.get(&path)?;
        let (icon, tone, title, problems): (
            &'static str,
            gpui::Hsla,
            String,
            Vec<&reload::Problem>,
        ) = match run {
            ReloadRun::Saving | ReloadRun::Reloading => return None,
            ReloadRun::Unanswered(message) => {
                ("circle-alert", ui::warning(), message.clone(), Vec::new())
            }
            ReloadRun::Done(Outcome::Disabled { script }) => (
                "circle-alert",
                ui::warning(),
                format!("Skript skips {script}: a name starting with a dash turns a script off."),
                Vec::new(),
            ),
            ReloadRun::Done(Outcome::Missing { script }) => (
                "circle-alert",
                ui::warning(),
                format!(
                    "Skript can't find {script}. Is Skript installed, and is the file in its scripts folder?"
                ),
                Vec::new(),
            ),
            ReloadRun::Done(Outcome::Loaded { problems, .. }) => {
                let shown = visible(problems);
                (
                    "triangle-alert",
                    ui::warning(),
                    format!("Reloaded with {}", count(shown.len(), "warning")),
                    shown,
                )
            }
            ReloadRun::Done(Outcome::Failed {
                errors, problems, ..
            }) => {
                let shown = visible(problems);
                let warnings = shown
                    .iter()
                    .filter(|problem| problem.severity == Severity::Warning)
                    .count();
                let mut title = format!("Didn't load: {}", count(*errors, "error"));
                if warnings > 0 {
                    title.push_str(&format!(" and {}", count(warnings, "warning")));
                }
                ("circle-x", ui::danger(), title, shown)
            }
        };
        let rows = problems.into_iter().enumerate().map(|(i, problem)| {
            let line = problem.line;
            let (glyph, colour) = match problem.severity {
                Severity::Error => ("circle-x", ui::danger()),
                Severity::Warning => ("triangle-alert", ui::warning()),
            };
            div()
                .id(("problem", i))
                .px(px(14.))
                .py(px(6.))
                .flex()
                .gap(px(10.))
                .cursor_pointer()
                .hover(|style| style.bg(ui::tint(0xffffff, 0.04)))
                .child(div().pt(px(2.)).child(ui::icon(glyph, 14., colour)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(ui::faint())
                                        .child(format!("Line {line}")),
                                )
                                .child(div().text_color(ui::text()).child(problem.message.clone())),
                        )
                        .when(!problem.code.is_empty(), |column| {
                            column.child(
                                div()
                                    .font_family("Geist Mono")
                                    .text_color(ui::dim())
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(problem.code.clone()),
                            )
                        }),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.editor
                        .update(cx, |editor, cx| editor.go_to_line(line, window, cx));
                }))
        });
        Some(
            div()
                .flex_none()
                .max_h(px(220.))
                .flex()
                .flex_col()
                .bg(ui::surface())
                .border_t_1()
                .border_color(ui::border())
                .text_size(px(12.))
                .child(
                    div()
                        .h(px(36.))
                        .flex_none()
                        .pl(px(14.))
                        .pr(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(ui::icon(icon, 15., tone))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(ui::text())
                                .child(title),
                        )
                        .child(ui::icon_button("report-close", "x").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.report_open = false;
                                cx.notify();
                            },
                        ))),
                )
                .child(
                    div()
                        .id("report-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .pb(px(6.))
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}
