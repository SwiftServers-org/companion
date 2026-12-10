//! The Console page: the server's state and power buttons, live usage, the startup queue, and
//! the full console with a filter and a command line.

use super::*;
use crate::api::{Power, Stats};

/// Usage graphs keep the last minute or so (Wings reports about once a second).
const SAMPLES: usize = 60;
/// How long a power button stays busy if the server's state never changes.
const POWER_PATIENCE: Duration = Duration::from_secs(20);
const QUEUE_POLL: Duration = Duration::from_secs(3);
/// A force stop asks for a second click within this time.
const CONFIRM_KILL: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ServerState {
    Offline,
    Starting,
    Running,
    Stopping,
}

impl ServerState {
    pub(super) fn parse(text: &str) -> ServerState {
        match text {
            "starting" => ServerState::Starting,
            "running" => ServerState::Running,
            "stopping" => ServerState::Stopping,
            _ => ServerState::Offline,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ServerState::Offline => "Offline",
            ServerState::Starting => "Starting",
            ServerState::Running => "Running",
            ServerState::Stopping => "Stopping",
        }
    }

    fn tone(self) -> gpui::Hsla {
        match self {
            ServerState::Running => ui::mint(),
            ServerState::Starting | ServerState::Stopping => ui::warning(),
            ServerState::Offline => ui::faint(),
        }
    }
}

/// One point on the usage graphs, each 0 to 1 of the plan's limit.
#[derive(Clone, Copy)]
pub(super) struct Sample {
    cpu: f32,
    memory: f32,
}

/// The latest usage, plus what's needed to turn byte counters into rates.
pub(super) struct Usage {
    stats: Stats,
    at: std::time::Instant,
    /// Bytes a second, in and out.
    rates: Option<(f64, f64)>,
}

#[cfg(feature = "demo")]
impl Usage {
    pub(super) fn demo_rates(&mut self, rx: f64, tx: f64) {
        self.rates = Some((rx, tx));
    }
}

impl Companion {
    pub(super) fn show_console(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server.is_none() {
            return;
        }
        self.view = View::Console;
        self.console_open = false;
        self.ensure_console(cx);
        self.page_scroll.scroll_to_bottom();
        window.focus(&self.console_field.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn show_console_action(
        &mut self,
        _: &ShowConsole,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_console(window, cx);
    }

    pub(super) fn set_state(&mut self, state: ServerState, cx: &mut Context<Self>) {
        if self.server_state != Some(state) {
            self.pending_power = None;
        }
        if state == ServerState::Offline {
            self.usage = None;
        }
        if matches!(state, ServerState::Running | ServerState::Stopping) {
            self.queued = None;
        }
        self.server_state = Some(state);
        let hint = match state {
            ServerState::Running | ServerState::Starting => "Type a command",
            ServerState::Stopping => "The server is stopping",
            ServerState::Offline => "Start the server to send commands",
        };
        self.console_field
            .update(cx, |field, cx| field.set_placeholder(hint, cx));
    }

    pub(super) fn on_stats(&mut self, stats: Stats) {
        let now = std::time::Instant::now();
        let rates = self.usage.as_ref().and_then(|last| {
            let seconds = now.duration_since(last.at).as_secs_f64();
            (seconds > 0.2).then(|| {
                (
                    stats.rx_bytes.saturating_sub(last.stats.rx_bytes) as f64 / seconds,
                    stats.tx_bytes.saturating_sub(last.stats.tx_bytes) as f64 / seconds,
                )
            })
        });
        let server = self.server.as_ref();
        let share = |used: f64, limit: f64| {
            if limit > 0. {
                (used / limit).clamp(0., 1.) as f32
            } else {
                0.
            }
        };
        let sample = Sample {
            cpu: share(stats.cpu, server.map_or(0., |s| s.cpu as f64)),
            memory: share(
                stats.memory_bytes as f64,
                server.map_or(0., |s| s.memory_mb as f64 * 1024. * 1024.),
            ),
        };
        if self.samples.len() == SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.usage = Some(Usage {
            stats,
            at: now,
            rates: rates.or(self.usage.as_ref().and_then(|usage| usage.rates)),
        });
    }

    /// Asks the panel for the state and usage, for the moments before Wings says anything.
    pub(super) fn load_resources(&mut self, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let id = server.identifier.clone();
            let result = cx.background_spawn(async move { api.resources(&id) }).await;
            if let Ok((state, stats)) = result {
                let _ = this.update(cx, |this, cx| {
                    if this.server.as_ref().map(|s| &s.identifier) != Some(&server.identifier) {
                        return;
                    }
                    if this.server_state.is_none() {
                        this.set_state(ServerState::parse(&state), cx);
                    }
                    if this.usage.is_none() && this.server_state == Some(ServerState::Running) {
                        this.on_stats(stats);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn send_power(&mut self, power: Power, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        if self.pending_power.is_some() {
            return;
        }
        if power == Power::Kill
            && !self
                .kill_armed
                .is_some_and(|at| at.elapsed() < CONFIRM_KILL)
        {
            self.kill_armed = Some(std::time::Instant::now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(CONFIRM_KILL).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
            return cx.notify();
        }
        self.kill_armed = None;
        self.pending_power = Some(power);
        self.power_notice = None;
        cx.notify();
        let id = server.identifier.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { api.power(&id, power) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(queued)) if queued.queued => {
                        this.pending_power = None;
                        this.queued = Some(queued);
                        this.poll_queue(cx);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        this.pending_power = None;
                        this.power_notice = Some(error.to_string());
                    }
                }
                cx.notify();
            });
            cx.background_executor().timer(POWER_PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.pending_power == Some(power) {
                    this.pending_power = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Follows a queued start until it leaves the queue.
    pub(super) fn poll_queue(&mut self, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        self._queue_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let id = server.identifier.clone();
                let api = api.clone();
                let result = cx
                    .background_spawn(async move { api.queued_start(&id) })
                    .await;
                let still = this
                    .update(cx, |this, cx| {
                        if this.server.as_ref().map(|s| &s.identifier) != Some(&server.identifier) {
                            return false;
                        }
                        let queued = result.ok().filter(|queued| queued.queued);
                        let still = queued.is_some();
                        this.queued = queued;
                        cx.notify();
                        still
                    })
                    .unwrap_or(false);
                if !still {
                    break;
                }
                cx.background_executor().timer(QUEUE_POLL).await;
            }
        }));
    }

    fn cancel_queued(&mut self, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { api.cancel_queued_start(&server.identifier) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.queued = None;
                        this._queue_poll = None;
                    }
                    Err(error) => this.power_notice = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn on_console_filter(&mut self, event: &FieldEvent, cx: &mut Context<Self>) {
        match event {
            FieldEvent::Changed(text) | FieldEvent::Submit(text) => {
                self.console_query = text.trim().to_lowercase();
            }
            FieldEvent::Cancel => {
                self.console_query.clear();
                self.console_filter
                    .update(cx, |field, cx| field.set("", 0..0, cx));
            }
            FieldEvent::Up | FieldEvent::Down => return,
        }
        self.page_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// The state for the status pill and the console pane's header.
    pub(super) fn state_label(&self) -> (String, gpui::Hsla) {
        match (&self.console_conn, self.server_state) {
            (ConsoleConn::Closed(Some(reason)), _) => (reason.clone(), ui::danger()),
            (ConsoleConn::Closed(None), _) => ("Reconnecting".into(), ui::warning()),
            _ if self.queued.is_some() => ("In the queue".into(), ui::warning()),
            (_, Some(state)) => (state.label().into(), state.tone()),
            (ConsoleConn::Connecting, None) => ("Connecting".into(), ui::faint()),
            (ConsoleConn::Connected, None) => ("Offline".into(), ui::faint()),
        }
    }

    /// The buttons that make sense in the current state, in the order they're drawn.
    fn power_buttons(&self) -> Vec<(Power, &'static str, &'static str, ui::Tone)> {
        let start = (Power::Start, "play", "Start", ui::Tone::Primary);
        let restart = (Power::Restart, "rotate-cw", "Restart", ui::Tone::Secondary);
        let stop = (Power::Stop, "circle-stop", "Stop", ui::Tone::Secondary);
        let kill = (Power::Kill, "octagon-x", "Force stop", ui::Tone::Danger);
        if self.queued.is_some() {
            return Vec::new();
        }
        match self.server_state {
            None | Some(ServerState::Offline) => vec![start],
            Some(ServerState::Starting) => vec![stop, kill],
            Some(ServerState::Running) => vec![restart, stop],
            Some(ServerState::Stopping) => vec![kill],
        }
    }

    fn render_power(&self, cx: &mut Context<Self>) -> gpui::Div {
        let known =
            matches!(self.console_conn, ConsoleConn::Connected) || self.server_state.is_some();
        let kill_armed = self
            .kill_armed
            .is_some_and(|at| at.elapsed() < CONFIRM_KILL);
        let mut row = div().flex().items_center().gap(px(8.));
        if let Some(queued) = &self.queued
            && queued.cancellable
        {
            row = row.child(
                ui::action_button(
                    "cancel-start",
                    "x",
                    "Cancel start",
                    ui::Tone::Secondary,
                    true,
                )
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| this.cancel_queued(cx))),
            );
        }
        for (power, icon, label, tone) in self.power_buttons() {
            let busy = self.pending_power == Some(power);
            let label = match (busy, power) {
                (true, Power::Start) => "Starting…",
                (true, Power::Restart) => "Restarting…",
                (true, Power::Stop) => "Stopping…",
                (true, Power::Kill) => "Stopping…",
                (false, Power::Kill) if kill_armed => "Click again to force stop",
                _ => label,
            };
            let enabled = known && self.pending_power.is_none();
            row = row.child(
                ui::action_button(
                    SharedString::from(format!("power-{label}")),
                    if busy { "loader-circle" } else { icon },
                    label,
                    tone,
                    enabled,
                )
                .occlude()
                .when(power == Power::Kill, |button| {
                    button.tooltip(|_, cx| {
                        cx.new(|_| Tip("Ends the server at once, without saving the world"))
                            .into()
                    })
                })
                .when(enabled, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| this.send_power(power, cx)))
                }),
            );
        }
        row
    }

    /// Usage cards. Wings only reports usage while the server runs, so they're left out otherwise.
    fn render_usage(&self) -> Option<gpui::Div> {
        let server = self.server.as_ref()?;
        self.usage.as_ref()?;
        let usage = self.usage.as_ref().map(|usage| &usage.stats);
        let running = usage.is_some();
        let card = |icon: &'static str, label: &'static str| {
            div()
                .flex_1()
                .min_w(px(150.))
                .h(px(96.))
                .p(px(12.))
                .flex()
                .flex_col()
                .rounded(px(10.))
                .bg(ui::surface())
                .border_1()
                .border_color(ui::border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(ui::label())
                        .child(ui::icon(icon, 13., ui::faint()))
                        .child(label),
                )
        };
        let value = |text: String, sub: String| {
            div()
                .mt(px(6.))
                .flex()
                .items_baseline()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if running { ui::text() } else { ui::dim() })
                        .child(text),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(ui::faint())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(sub),
                )
        };
        let graph = |pick: fn(&Sample) -> f32| {
            let mut bars = div()
                .mt_auto()
                .h(px(24.))
                .flex()
                .items_end()
                .gap(px(2.))
                .overflow_hidden();
            let count = self.samples.len();
            for _ in count..SAMPLES {
                bars = bars.child(div().w(px(3.)).h(px(1.)).flex_none().bg(ui::border()));
            }
            for (i, sample) in self.samples.iter().enumerate() {
                let share = pick(sample);
                let latest = i + 1 == count;
                bars = bars.child(
                    div()
                        .w(px(3.))
                        .h(px((share * 24.).max(1.)))
                        .flex_none()
                        .rounded_t(px(1.))
                        .bg(if share > 0.9 {
                            ui::danger()
                        } else if latest {
                            ui::mint_bright()
                        } else {
                            ui::tint(0x7cffd4, 0.45)
                        }),
                );
            }
            bars
        };
        let meter = |share: f32| {
            div()
                .mt_auto()
                .h(px(6.))
                .rounded_full()
                .bg(ui::raised())
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(share.clamp(0., 1.)))
                        .rounded_full()
                        .bg(if share > 0.9 {
                            ui::danger()
                        } else {
                            ui::mint()
                        }),
                )
        };
        let idle = || ("Off".to_owned(), String::new());

        let (cpu, cpu_sub) = usage.map_or_else(idle, |stats| {
            if server.cpu > 0 {
                (
                    format!("{:.0}%", stats.cpu / server.cpu as f64 * 100.),
                    format!("of {}", cores(server.cpu)),
                )
            } else {
                (format!("{:.0}%", stats.cpu), "of one core".into())
            }
        });
        let (memory, memory_sub) = usage.map_or_else(idle, |stats| {
            (
                size(stats.memory_bytes),
                if server.memory_mb > 0 {
                    format!("of {}", size(server.memory_mb * 1024 * 1024))
                } else {
                    String::new()
                },
            )
        });
        let disk_used = usage.map(|stats| stats.disk_bytes);
        let (disk, disk_sub) = match disk_used {
            Some(bytes) => (
                size(bytes),
                if server.disk_mb > 0 {
                    format!("of {}", size(server.disk_mb * 1024 * 1024))
                } else {
                    "no limit".into()
                },
            ),
            None => idle(),
        };
        let disk_share = match (disk_used, server.disk_mb) {
            (Some(bytes), limit) if limit > 0 => bytes as f32 / (limit as f32 * 1024. * 1024.),
            _ => 0.,
        };
        let (down, up) = self.usage.as_ref().and_then(|usage| usage.rates).map_or(
            ("Off".to_owned(), String::new()),
            |(rx, tx)| {
                (
                    format!("{}/s in", size(rx as u64)),
                    format!("{}/s out", size(tx as u64)),
                )
            },
        );

        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .child(
                    card("cpu", "CPU")
                        .child(value(cpu, cpu_sub))
                        .child(graph(|sample| sample.cpu)),
                )
                .child(
                    card("memory-stick", "Memory")
                        .child(value(memory, memory_sub))
                        .child(graph(|sample| sample.memory)),
                )
                .child(
                    card("hard-drive", "Disk")
                        .child(value(disk, disk_sub))
                        .child(meter(disk_share)),
                )
                .child(
                    card("arrow-down", "Network")
                        .child(value(down, String::new()))
                        .child(
                            div()
                                .mt_auto()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .text_color(ui::faint())
                                .child(ui::icon("arrow-up", 12., ui::faint()))
                                .child(if up.is_empty() {
                                    "Nothing yet".into()
                                } else {
                                    up
                                }),
                        ),
                ),
        )
    }

    fn render_queue(&self) -> Option<gpui::Div> {
        let queued = self.queued.as_ref()?;
        Some(
            div()
                .px(px(14.))
                .py(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(10.))
                .bg(ui::tint(0xffaa00, 0.08))
                .border_1()
                .border_color(ui::tint(0xffaa00, 0.25))
                .text_size(px(13.))
                .child(ui::spinner(15., ui::warning()))
                .child(div().flex_1().min_w_0().text_color(ui::text()).child(
                    if queued.message.is_empty() {
                        "Waiting in the startup queue.".to_owned()
                    } else {
                        queued.message.clone()
                    },
                ))
                .children(queued.priority.clone().map(|rank| {
                    div()
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .bg(ui::raised())
                        .text_size(px(11.))
                        .text_color(ui::secondary())
                        .child(format!("{rank} head start"))
                })),
        )
    }

    pub(super) fn render_console_page(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(server) = self.server.as_ref() else {
            return self.render_empty(cx);
        };
        let (state, tone) = self.state_label();
        let uptime = self
            .usage
            .as_ref()
            .filter(|_| self.server_state == Some(ServerState::Running))
            .map(|usage| format!("for {}", duration(usage.stats.uptime_ms)));
        let controls = Self::window_controls(window);
        let header = Self::drag_strip(52.)
            .w_full()
            .pl(px(18.))
            .pr(px(if controls.is_some() { 0. } else { 12. }))
            .flex()
            .items_center()
            .gap(px(12.))
            .bg(ui::surface())
            .border_b_1()
            .border_color(ui::border())
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(ui::text())
                    .child(server.name.clone()),
            )
            .child(
                div()
                    .h(px(24.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded_full()
                    .bg(ui::raised())
                    .text_size(px(12.))
                    .text_color(ui::secondary())
                    .child(div().size(px(7.)).rounded_full().bg(tone))
                    .child(state)
                    .children(uptime.map(|text| div().text_color(ui::faint()).child(text))),
            )
            .child(div().flex_1())
            .child(
                self.render_power(cx)
                    .when(controls.is_some(), |row| row.mr(px(8.))),
            )
            .children(controls);

        let lines: Vec<String> = if self.console_query.is_empty() {
            self.console_lines.iter().cloned().collect()
        } else {
            self.console_lines
                .iter()
                .filter(|line| {
                    console::styled(line)
                        .0
                        .to_lowercase()
                        .contains(&self.console_query)
                })
                .cloned()
                .collect()
        };
        let empty = lines.is_empty();
        let shown = lines.len();
        let copy_lines = lines.clone();
        let list = uniform_list("console-page-lines", lines.len(), move |range, _, _| {
            range
                .map(|i| {
                    let (text, runs) = console::styled(&lines[i]);
                    div()
                        .h(px(20.))
                        .px(px(16.))
                        .whitespace_nowrap()
                        .child(StyledText::new(text).with_highlights(runs))
                })
                .collect()
        })
        .track_scroll(&self.page_scroll)
        .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
        .size_full()
        .py(px(8.));
        let behind = self.page_scroll.is_scrolled_to_end() == Some(false);
        let offline = self.server_state != Some(ServerState::Running)
            && self.server_state != Some(ServerState::Starting);

        let output =
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .rounded(px(10.))
                .bg(rgb(0x161616))
                .border_1()
                .border_color(ui::border())
                .overflow_hidden()
                .child(
                    div()
                        .h(px(40.))
                        .flex_none()
                        .pl(px(16.))
                        .pr(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .border_b_1()
                        .border_color(ui::border())
                        .text_size(px(12.))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(ui::text())
                                .child("Output"),
                        )
                        .child(div().text_color(ui::faint()).child(
                            if self.console_query.is_empty() {
                                String::new()
                            } else {
                                format!("{shown} matching")
                            },
                        ))
                        .child(div().flex_1())
                        .child(
                            div()
                                .w(px(220.))
                                .h(px(28.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .rounded(px(6.))
                                .bg(ui::canvas())
                                .border_1()
                                .border_color(ui::border())
                                .child(ui::icon("search", 13., ui::faint()))
                                .child(self.console_filter.clone()),
                        )
                        .child(
                            ui::icon_button("console-copy", "copy")
                                .tooltip(|_, cx| cx.new(|_| Tip("Copy what's shown")).into())
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let text: Vec<String> = copy_lines
                                        .iter()
                                        .map(|line| console::styled(line).0)
                                        .collect();
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        text.join("\n"),
                                    ));
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .font_family("Geist Mono")
                        .text_size(px(12.5))
                        .text_color(rgb(0xcccccc))
                        .child(list)
                        .when(empty, |area| {
                            area.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family("Geist")
                                    .text_size(px(13.))
                                    .text_color(ui::faint())
                                    .child(if !self.console_query.is_empty() {
                                        "No lines match."
                                    } else if matches!(self.console_conn, ConsoleConn::Connecting) {
                                        "Connecting to the console…"
                                    } else if self.queued.is_some() {
                                        "The console fills in once the server starts."
                                    } else if offline {
                                        "The server is offline. Start it to see its console here."
                                    } else {
                                        "Nothing here yet."
                                    }),
                            )
                        })
                        .when(behind && !empty, |area| {
                            area.child(
                                div().absolute().bottom(px(12.)).right(px(16.)).child(
                                    ui::action_button(
                                        "jump-latest",
                                        "arrow-down-to-line",
                                        "Latest",
                                        ui::Tone::Secondary,
                                        true,
                                    )
                                    .font_family("Geist")
                                    .shadow_lg()
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.page_scroll.scroll_to_bottom();
                                            cx.notify();
                                        },
                                    )),
                                ),
                            )
                        }),
                )
                .children(self.console_notice.clone().map(|notice| {
                    div()
                        .px(px(16.))
                        .py(px(6.))
                        .border_t_1()
                        .border_color(ui::border())
                        .text_size(px(12.))
                        .text_color(ui::danger())
                        .child(notice)
                }))
                .child(
                    div()
                        .h(px(44.))
                        .flex_none()
                        .px(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .border_t_1()
                        .border_color(ui::border())
                        .font_family("Geist Mono")
                        .text_size(px(13.))
                        .child(
                            div()
                                .text_color(if offline { ui::dim() } else { ui::mint() })
                                .child(">"),
                        )
                        .child(self.console_field.clone())
                        .child(
                            div()
                                .font_family("Geist")
                                .text_size(px(11.))
                                .text_color(ui::dim())
                                .whitespace_nowrap()
                                .child("\u{2191} \u{2193} history"),
                        ),
                );

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .bg(ui::canvas())
                    .children(self.power_notice.clone().map(|notice| {
                        div()
                            .px(px(14.))
                            .py(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .rounded(px(10.))
                            .bg(ui::tint(0xf14c4c, 0.1))
                            .border_1()
                            .border_color(ui::tint(0xf14c4c, 0.3))
                            .text_size(px(13.))
                            .text_color(ui::text())
                            .child(ui::icon("circle-alert", 15., ui::danger()))
                            .child(div().flex_1().child(notice))
                            .child(ui::icon_button("power-notice-close", "x").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.power_notice = None;
                                    cx.notify();
                                }),
                            ))
                    }))
                    .children(self.render_queue())
                    .children(self.render_usage())
                    .child(output),
            )
            .into_any_element()
    }
}

/// Bytes in the units the panel uses (1024-based, one decimal place below 100).
pub(super) fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 || value >= 100. {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A plan's CPU limit (percent of one core) in cores.
pub(super) fn cores(limit: u64) -> String {
    match limit {
        100 => "1 core".into(),
        limit if limit % 100 == 0 => format!("{} cores", limit / 100),
        limit => format!("{} cores", limit as f64 / 100.),
    }
}

/// How long a server has been up, to the two largest units.
pub(super) fn duration(ms: u64) -> String {
    let seconds = ms / 1000;
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        format!("{seconds}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_usage() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1_331_691_520), "1.2 GB");
        assert_eq!(size(2048 * 1024 * 1024), "2.0 GB");
        assert_eq!(size(150 * 1024 * 1024), "150 MB");
        assert_eq!(cores(150), "1.5 cores");
        assert_eq!(cores(100), "1 core");
        assert_eq!(cores(400), "4 cores");
        assert_eq!(duration(42_000), "42s");
        assert_eq!(duration(8_040_000), "2h 14m");
        assert_eq!(duration(3 * 86_400_000 + 7_200_000), "3d 2h");
    }

    #[test]
    fn reads_wings_states() {
        assert_eq!(ServerState::parse("running"), ServerState::Running);
        assert_eq!(ServerState::parse("anything else"), ServerState::Offline);
    }
}
