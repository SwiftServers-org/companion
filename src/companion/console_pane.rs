//! The console under the editor: connecting to it, sending commands, and drawing it.

use super::*;

impl Companion {
    pub(super) fn ensure_console(&mut self, cx: &mut Context<Self>) {
        if self.console.is_some() {
            return;
        }
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        let (console, events) = console::connect(api, server.identifier);
        self.console = Some(console);
        self.console_conn = ConsoleConn::Connecting;
        self._console_pump = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.on_console(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn on_console(&mut self, event: console::Event, cx: &mut Context<Self>) {
        match event {
            console::Event::Connected => {
                // Wings replays its recent lines after every connect.
                self.console_lines.clear();
                self.console_conn = ConsoleConn::Connected;
                // Give the replay a moment, or a reload's collector could read an older reload.
                self.send_reload(true, cx);
                self.load_resources(cx);
            }
            console::Event::Line(line) => {
                self.watch_line(&line, cx);
                let following = self.console_scroll.is_scrolled_to_end() != Some(false);
                let page_following = self.page_scroll.is_scrolled_to_end() != Some(false);
                if self.console_lines.len() == 2000 {
                    self.console_lines.pop_front();
                }
                self.console_lines.push_back(line);
                if following {
                    self.console_scroll.scroll_to_bottom();
                }
                if page_following {
                    self.page_scroll.scroll_to_bottom();
                }
            }
            console::Event::State(state) => self.set_state(ServerState::parse(&state), cx),
            console::Event::Stats(stats) => self.on_stats(stats),
            console::Event::Closed { reason } => {
                if reason.is_some() {
                    self.console = None;
                    self._console_pump = None;
                }
                self.console_conn = ConsoleConn::Closed(reason);
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_console(
        &mut self,
        _: &ToggleConsole,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.server.is_none() {
            return;
        }
        if self.view == View::Console {
            window.focus(&self.console_field.focus_handle(cx), cx);
            return;
        }
        self.console_open = !self.console_open;
        if self.console_open {
            self.ensure_console(cx);
            self.console_scroll.scroll_to_bottom();
            window.focus(&self.console_field.focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(super) fn on_console_field(
        &mut self,
        event: &FieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FieldEvent::Submit(command) => {
                let command = command.trim().trim_start_matches('/').to_owned();
                if command.is_empty() {
                    return;
                }
                if self.history.last() != Some(&command) {
                    self.history.push(command.clone());
                }
                self.history_at = None;
                self.console_field
                    .update(cx, |field, cx| field.set("", 0..0, cx));
                self.console_scroll.scroll_to_bottom();
                self.page_scroll.scroll_to_bottom();
                self.run_command(command, cx);
            }
            FieldEvent::Up | FieldEvent::Down => {
                if self.history.is_empty() {
                    return;
                }
                let last = self.history.len() - 1;
                self.history_at = match (event, self.history_at) {
                    (FieldEvent::Up, None) => Some(last),
                    (FieldEvent::Up, Some(at)) => Some(at.saturating_sub(1)),
                    (_, Some(at)) if at < last => Some(at + 1),
                    _ => None,
                };
                let text = self
                    .history_at
                    .map(|at| self.history[at].clone())
                    .unwrap_or_default();
                let end = text.len();
                self.console_field
                    .update(cx, |field, cx| field.set(&text, end..end, cx));
            }
            FieldEvent::Changed(_) => {}
            FieldEvent::Cancel if self.view == View::Console => {}
            FieldEvent::Cancel => {
                self.console_open = false;
                window.focus(&self.editor.read(cx).focus_handle(cx), cx);
                cx.notify();
            }
        }
    }

    pub(super) fn run_command(&mut self, command: String, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        self.console_notice = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { api.command(&server.identifier, &command) })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |this, cx| {
                    this.console_notice = Some(error.to_string());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn render_console(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.console_open || self.server.is_none() {
            return None;
        }
        let (state, tone) = self.state_label();
        let lines: Vec<String> = self.console_lines.iter().cloned().collect();
        let list = uniform_list("console-lines", lines.len(), move |range, _, _| {
            range
                .map(|i| {
                    let (text, runs) = console::styled(&lines[i]);
                    div()
                        .h(px(19.))
                        .px(px(14.))
                        .whitespace_nowrap()
                        .child(StyledText::new(text).with_highlights(runs))
                })
                .collect()
        })
        .track_scroll(&self.console_scroll)
        .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
        .flex_1()
        .min_h_0()
        .py(px(6.));
        Some(
            div()
                .h(px(CONSOLE_HEIGHT))
                .flex_none()
                .flex()
                .flex_col()
                .bg(rgb(0x181818))
                .border_t_1()
                .border_color(ui::border())
                .child(
                    div()
                        .h(px(32.))
                        .flex_none()
                        .pl(px(14.))
                        .pr(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .border_b_1()
                        .border_color(ui::border())
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(ui::text())
                                .child("Console"),
                        )
                        .child(div().size(px(6.)).rounded_full().bg(tone))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(ui::faint())
                                .child(state),
                        )
                        .child(
                            ui::icon_button("console-page", "square")
                                .tooltip(|_, cx| cx.new(|_| Tip("Open the Console page")).into())
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.show_console(window, cx)
                                    }),
                                ),
                        )
                        .child(ui::icon_button("console-close", "x").on_click(cx.listener(
                            |this, _, window, cx| this.toggle_console(&ToggleConsole, window, cx),
                        ))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .font_family("Geist Mono")
                        .text_size(px(12.))
                        .text_color(rgb(0xcccccc))
                        .child(list),
                )
                .children(self.console_notice.clone().map(|notice| {
                    div()
                        .px(px(14.))
                        .py(px(4.))
                        .text_size(px(12.))
                        .text_color(ui::danger())
                        .child(notice)
                }))
                .child(
                    div()
                        .h(px(34.))
                        .flex_none()
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(ui::border())
                        .font_family("Geist Mono")
                        .text_size(px(12.))
                        .child(div().text_color(ui::mint()).child(">"))
                        .child(self.console_field.clone()),
                )
                .into_any_element(),
        )
    }
}
