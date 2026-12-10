//! A one-line text field for file names and console commands. It reads keys directly rather
//! than through the platform's input method, which is enough for both.

use std::ops::Range;

use gpui::{
    ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, SharedString,
    Window, div, prelude::*, px,
};

use crate::ui;

pub enum FieldEvent {
    /// The text changed while typing.
    Changed(String),
    Submit(String),
    Cancel,
    Up,
    Down,
}

pub struct Field {
    focus: FocusHandle,
    text: String,
    /// Byte offsets, always on character boundaries.
    selected: Range<usize>,
    placeholder: SharedString,
}

impl EventEmitter<FieldEvent> for Field {}

impl Focusable for Field {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Field {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Field {
        Field {
            focus: cx.focus_handle(),
            text: String::new(),
            selected: 0..0,
            placeholder: placeholder.into(),
        }
    }

    /// Replaces the text and selects `selected` of it (clamped).
    pub fn set(&mut self, text: &str, selected: Range<usize>, cx: &mut Context<Self>) {
        self.text = text.to_owned();
        let end = selected.end.min(text.len());
        self.selected = selected.start.min(end)..end;
        cx.notify();
    }

    pub fn set_placeholder(&mut self, placeholder: &'static str, cx: &mut Context<Self>) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    fn previous(&self, at: usize) -> usize {
        self.text[..at]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self, at: usize) -> usize {
        self.text[at..]
            .chars()
            .next()
            .map_or(at, |c| at + c.len_utf8())
    }

    fn replace(&mut self, with: &str) {
        let range = self.selected.clone();
        self.text.replace_range(range.clone(), with);
        let at = range.start + with.len();
        self.selected = at..at;
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let command = if cfg!(target_os = "macos") {
            keys.modifiers.platform
        } else {
            keys.modifiers.control
        };
        let collapsed = self.selected.is_empty();
        let before = self.text.clone();
        match keys.key.as_str() {
            "enter" => cx.emit(FieldEvent::Submit(self.text.clone())),
            "escape" => cx.emit(FieldEvent::Cancel),
            "up" => cx.emit(FieldEvent::Up),
            "down" => cx.emit(FieldEvent::Down),
            "backspace" => {
                if collapsed {
                    self.selected.start = self.previous(self.selected.start);
                }
                self.replace("");
            }
            "delete" => {
                if collapsed {
                    self.selected.end = self.next(self.selected.end);
                }
                self.replace("");
            }
            "left" => {
                let at = if collapsed {
                    self.previous(self.selected.start)
                } else {
                    self.selected.start
                };
                self.selected = at..at;
            }
            "right" => {
                let at = if collapsed {
                    self.next(self.selected.end)
                } else {
                    self.selected.end
                };
                self.selected = at..at;
            }
            "home" => self.selected = 0..0,
            "end" => self.selected = self.text.len()..self.text.len(),
            "a" if command => self.selected = 0..self.text.len(),
            "c" if command && !collapsed => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.text[self.selected.clone()].to_owned(),
                ));
            }
            "x" if command && !collapsed => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.text[self.selected.clone()].to_owned(),
                ));
                self.replace("");
            }
            "v" if command => {
                if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace(pasted.lines().next().unwrap_or_default());
                }
            }
            _ => {
                let typed = keys
                    .key_char
                    .as_deref()
                    // Ctrl+Alt is AltGr on Windows keyboards, which types characters like @.
                    .filter(|_| {
                        !(keys.modifiers.control && !keys.modifiers.alt) && !keys.modifiers.platform
                    })
                    .filter(|text| !text.chars().any(char::is_control));
                match typed {
                    Some(text) => self.replace(text),
                    None => return,
                }
            }
        }
        cx.stop_propagation();
        if self.text != before {
            cx.emit(FieldEvent::Changed(self.text.clone()));
        }
        cx.notify();
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let range = self.selected.clone();
        let caret = || {
            div()
                .w(px(1.5))
                .h(px(15.))
                .flex_none()
                .bg(ui::mint_bright())
        };
        let mut row = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap();
        if self.text.is_empty() {
            row = row
                .when(focused, |row| row.child(caret()))
                .child(div().text_color(ui::dim()).child(self.placeholder.clone()));
        } else {
            row = row
                .child(self.text[..range.start].to_owned())
                .when(focused && range.is_empty(), |row| row.child(caret()))
                .when(!range.is_empty(), |row| {
                    row.child(
                        div()
                            .bg(ui::tint(0x7cffd4, if focused { 0.28 } else { 0.12 }))
                            .child(self.text[range.clone()].to_owned()),
                    )
                })
                .child(self.text[range.end..].to_owned());
        }
        div()
            .key_context("Field")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .items_center()
            .text_color(ui::text())
            .child(row)
    }
}
