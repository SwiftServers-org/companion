//! The code editor. It's meant to feel like the Monaco editor in the panel: same colours and
//! font, bracket colours, minimap and the usual VS Code shortcuts.
//!
//! The text lives in the shared yrs document. `content` is a plain copy rebuilt after each
//! change and `lines` holds the byte offset of every line start. Selections are byte offsets into
//! `content`; yrs and the OS input handler both want UTF-16, so we convert at those edges.

use std::ops::Range;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, FontStyle, FontWeight, GlobalElementId,
    Hsla, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels,
    Point, ScrollEvent, ShapedLine, SharedString, Style, Task, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, font, point, prelude::*, px, relative, rgb, size,
};

use crate::api::Api;
use crate::highlight::{FOREGROUND, Highlights, Span};
use crate::live::{COLOURS, LiveDoc, Person, Socket};
use crate::reload::Severity;
use crate::suggest::{self, Kind as SuggestKind};

actions!(
    editor,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        DeleteLine,
        Enter,
        InsertLineBelow,
        InsertLineAbove,
        Tab,
        Outdent,
        Indent,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        LineStart,
        LineEnd,
        SelectLineStart,
        SelectLineEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        SelectAll,
        SelectLine,
        MoveLineUp,
        MoveLineDown,
        CopyLineUp,
        CopyLineDown,
        ToggleComment,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        PageUp,
        PageDown,
        Find,
        FindNext,
        FindPrevious,
        CloseFind,
        FindBackspace,
        TriggerSuggest,
        TriggerAi,
    ]
);

const LINE_H: Pixels = px(22.);
const FONT_SIZE: Pixels = px(14.);
const PAD_TOP: Pixels = px(12.);
const MONO: &str = "Geist Mono";
const TAB: usize = 4;
const MINIMAP_W: Pixels = px(84.);
const MINIMAP_LINE: f32 = 2.;
const MINIMAP_CHAR: f32 = 1.;
const SCROLLBAR_W: Pixels = px(10.);

// VS Code / Monaco dark theme colours.
const BG: u32 = 0x1e1e1e;
const LINE_NUMBER: u32 = 0x858585;
const LINE_NUMBER_ACTIVE: u32 = 0xc6c6c6;
const CURRENT_LINE_BORDER: u32 = 0x282828;
const CARET: u32 = 0xaeafad;
const SELECTION: u32 = 0x264f78;
const SELECTION_INACTIVE: u32 = 0x3a3d41;
const INDENT_GUIDE: u32 = 0x404040;
const INDENT_GUIDE_ACTIVE: u32 = 0x707070;
// Monaco's editorError and editorWarning foregrounds.
const SQUIGGLE_ERROR: u32 = 0xf14c4c;
const SQUIGGLE_WARNING: u32 = 0xcca700;

fn rgba(colour: u32, alpha: f32) -> Hsla {
    let mut hsla: Hsla = rgb(colour).into();
    hsla.a = alpha;
    hsla
}

/// Expands tabs to spaces for drawing. Also returns where each byte of `line` ends up.
fn expand(line: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(line.len());
    let mut map = vec![0; line.len() + 1];
    let mut column = 0;
    for (i, ch) in line.char_indices() {
        map[i] = out.len();
        if ch == '\t' {
            let spaces = TAB - column % TAB;
            out.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            out.push(ch);
            column += 1;
        }
        for slot in map.iter_mut().take(i + ch.len_utf8()).skip(i + 1) {
            *slot = out.len();
        }
    }
    map[line.len()] = out.len();
    (out, map)
}

fn column_of(line: &str, byte: usize) -> usize {
    let mut column = 0;
    for (i, ch) in line.char_indices() {
        if i >= byte {
            break;
        }
        column += if ch == '\t' { TAB - column % TAB } else { 1 };
    }
    column
}

fn byte_at_column(line: &str, target: usize) -> usize {
    let mut column = 0;
    for (i, ch) in line.char_indices() {
        let width = if ch == '\t' { TAB - column % TAB } else { 1 };
        // Landing inside a tab picks whichever side is closer.
        if target <= column + width / 2 {
            return i;
        }
        column += width;
    }
    line.len()
}

/// Width of the indentation, in columns.
fn indent_columns(line: &str) -> usize {
    let lead = line.len() - line.trim_start_matches([' ', '\t']).len();
    column_of(line, lead)
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn closing_for(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    }
}

struct LineLayout {
    index: usize,
    start: usize,
    map: Vec<usize>,
    shaped: ShapedLine,
    y: Pixels,
}

pub struct Peer {
    pub name: String,
    pub colour: u32,
    pub head: usize,
    pub anchor: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Text,
    Lines(usize),
    Scrollbar(Pixels, Pixels),
    Minimap,
}

/// What the editor needs to ask the panel for AI completions.
#[derive(Clone)]
pub struct Ai {
    pub api: Api,
    pub server: String,
    pub enabled: bool,
}

/// An AI suggestion shown as grey text at `at`. Tab accepts it.
struct Ghost {
    at: usize,
    text: String,
}

struct SuggestState {
    start: usize,
    items: Vec<suggest::Item>,
    selected: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Typed {
    Char(char),
    Delete,
    Newline,
}

struct FindState {
    query: String,
    matches: Vec<Range<usize>>,
    current: Option<usize>,
}

pub struct Editor {
    focus: FocusHandle,
    find_focus: FocusHandle,
    pub doc: Option<LiveDoc>,
    socket: Option<Socket>,
    content: String,
    lines: Vec<usize>,
    highlights: Highlights,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    goal_column: Option<usize>,
    /// Positions of closing brackets/quotes we inserted ourselves. Typing that character there
    /// just moves past it.
    auto_closed: Vec<usize>,
    scroll: Point<Pixels>,
    drag: Drag,
    people: Vec<Person>,
    peers: Vec<Peer>,
    find: Option<FindState>,
    caret_on: bool,
    _blink: Option<Task<()>>,
    last_lines: Vec<LineLayout>,
    last_bounds: Option<Bounds<Pixels>>,
    char_w: Pixels,
    widest: Pixels,
    ai: Option<Ai>,
    ghost: Option<Ghost>,
    /// Last AI answer as (path, text before the cursor, suggestion), reused while the user types
    /// along with it.
    last_ai: Option<(String, String, String)>,
    _ai_task: Option<Task<()>>,
    /// Completions left today, as of the last answer.
    pub ai_left: Option<i64>,
    /// Set when the panel says the daily limit is used up ("limit") or AI is paused.
    pub ai_note: Option<&'static str>,
    suggest: Option<SuggestState>,
    typed: Option<Typed>,
    epoch: u64,
    widget_anchor: Option<Point<Pixels>>,
    /// Lines Skript reported a problem on, 0-based, from the last reload.
    marks: Vec<(usize, Severity)>,
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Editor {
    pub fn new(cx: &mut Context<Self>) -> Editor {
        Editor {
            focus: cx.focus_handle(),
            find_focus: cx.focus_handle(),
            doc: None,
            socket: None,
            content: String::new(),
            lines: vec![0],
            highlights: Highlights::for_path(""),
            selected: 0..0,
            reversed: false,
            marked: None,
            goal_column: None,
            auto_closed: Vec::new(),
            scroll: point(px(0.), px(0.)),
            drag: Drag::None,
            people: Vec::new(),
            peers: Vec::new(),
            find: None,
            caret_on: true,
            _blink: None,
            last_lines: Vec::new(),
            last_bounds: None,
            char_w: px(8.4),
            widest: px(0.),
            ai: None,
            ghost: None,
            last_ai: None,
            _ai_task: None,
            ai_left: None,
            ai_note: None,
            suggest: None,
            typed: None,
            epoch: 0,
            widget_anchor: None,
            marks: Vec::new(),
        }
    }

    /// Shows a newly opened file. It stays empty until the server sends its copy.
    pub fn open(&mut self, doc: LiveDoc, socket: Socket, cx: &mut Context<Self>) {
        self.highlights = Highlights::for_path(&doc.path);
        self.doc = Some(doc);
        self.socket = Some(socket);
        self.selected = 0..0;
        self.reversed = false;
        self.marked = None;
        self.find = None;
        self.ghost = None;
        self.suggest = None;
        self._ai_task = None;
        self.scroll = point(px(0.), px(0.));
        self.widest = px(0.);
        self.reload_text();
        self.start_blink(cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) -> Option<LiveDoc> {
        self.socket = None;
        self.content.clear();
        self.lines = vec![0];
        self.peers.clear();
        self.find = None;
        self._blink = None;
        self.ghost = None;
        self.suggest = None;
        self._ai_task = None;
        self.marks.clear();
        cx.notify();
        self.doc.take()
    }

    /// Underlines the lines a reload reported, 1-based as Skript numbers them.
    pub fn set_marks(&mut self, marks: Vec<(usize, Severity)>, cx: &mut Context<Self>) {
        self.marks = marks
            .into_iter()
            .filter_map(|(line, severity)| Some((line.checked_sub(1)?, severity)))
            .collect();
        cx.notify();
    }

    /// Puts the cursor at the start of a 1-based line's code and scrolls it to the middle.
    pub fn go_to_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let index = line.saturating_sub(1).min(self.lines.len() - 1);
        let range = self.line_range(index);
        let indent = self.content[range.clone()]
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(0);
        self.select(range.start + indent, range.start + indent);
        self.goal_column = None;
        if let Some(bounds) = self.last_bounds {
            self.scroll.y = PAD_TOP + LINE_H * index as f32 - bounds.size.height / 2.;
            self.clamp_scroll();
        }
        self.ensure_visible();
        window.focus(&self.focus, cx);
        self.wake_caret(cx);
        cx.notify();
    }

    /// Sets (or clears) the AI completion config.
    pub fn set_ai(&mut self, ai: Option<Ai>, cx: &mut Context<Self>) {
        if !ai.as_ref().is_some_and(|ai| ai.enabled) {
            self.ghost = None;
            self._ai_task = None;
        }
        self.ai = ai;
        cx.notify();
    }

    #[cfg(feature = "demo")]
    pub fn demo(&mut self, cursor: usize, peers: Vec<Peer>, screen: &str, cx: &mut Context<Self>) {
        self.select(cursor, cursor);
        self.peers = peers;
        match screen {
            "suggest" => self.refresh_suggest(Some(Typed::Char('v')), false),
            "ghost" => {
                self.ghost = Some(Ghost {
                    at: cursor,
                    text: " 1 golden apple\n\t\t\tsend \"{@prefix} &aEnjoy your kit!\"".into(),
                })
            }
            "find" => {
                self.find = Some(FindState {
                    query: "player".into(),
                    matches: Vec::new(),
                    current: None,
                });
                self.refresh_find();
                self.pick_match_from(0, true);
            }
            _ => {}
        }
        cx.notify();
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn language(&self) -> &'static str {
        self.highlights.name
    }

    /// 1-based line and column for the status bar.
    pub fn position(&self) -> (usize, usize) {
        let cursor = self.cursor();
        let line = self.line_of(cursor);
        let range = self.line_range(line);
        (
            line + 1,
            column_of(&self.content[range.clone()], cursor - range.start) + 1,
        )
    }

    pub fn selected_chars(&self) -> usize {
        self.content[self.selected.clone()].chars().count()
    }

    pub fn set_people(&mut self, people: Vec<Person>, cx: &mut Context<Self>) {
        self.people = people;
        self.refresh_peers();
        cx.notify();
    }

    fn start_blink(&mut self, cx: &mut Context<Self>) {
        self._blink = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.caret_on = !this.caret_on;
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn wake_caret(&mut self, cx: &mut Context<Self>) {
        self.caret_on = true;
        self.start_blink(cx);
    }

    // Text bookkeeping

    fn reload_text(&mut self) {
        let next = self.doc.as_ref().map(LiveDoc::content).unwrap_or_default();
        let same = self
            .content
            .bytes()
            .zip(next.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let changed_line = self.content[..same.min(self.content.len())]
            .matches('\n')
            .count();
        self.highlights.invalidate_from(changed_line);
        self.epoch += 1;
        self.content = next;
        self.lines = std::iter::once(0)
            .chain(self.content.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let start = self.clamp(self.selected.start);
        let end = self.clamp(self.selected.end);
        self.selected = start..end;
        self.auto_closed.retain(|&at| at < self.content.len());
        self.refresh_find();
        self.refresh_peers();
    }

    fn clamp(&self, at: usize) -> usize {
        let mut at = at.min(self.content.len());
        while !self.content.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn refresh_peers(&mut self) {
        let Some(doc) = &self.doc else {
            self.peers.clear();
            return;
        };
        let peers = doc.peers();
        self.peers = peers
            .into_iter()
            .filter_map(|peer| {
                let person = self
                    .people
                    .iter()
                    .find(|p| Some(&p.conn) == peer.conn.as_ref())?;
                Some(Peer {
                    name: person.name.clone(),
                    colour: COLOURS[person.colour as usize % COLOURS.len()],
                    head: self.offset_from_utf16(peer.head as usize),
                    anchor: self.offset_from_utf16(peer.anchor as usize),
                })
            })
            .collect();
    }

    fn line_of(&self, offset: usize) -> usize {
        self.lines
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
    }

    fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.lines[line];
        let end = self
            .lines
            .get(line + 1)
            .map(|next| next - 1)
            .unwrap_or(self.content.len());
        start..end
    }

    fn line_text(&self, line: usize) -> &str {
        &self.content[self.line_range(line)]
    }

    fn to_utf16(&self, offset: usize) -> usize {
        self.content[..offset.min(self.content.len())]
            .chars()
            .map(char::len_utf16)
            .sum()
    }

    fn offset_from_utf16(&self, target: usize) -> usize {
        let mut units = 0;
        for (i, ch) in self.content.char_indices() {
            if units >= target {
                return i;
            }
            units += ch.len_utf16();
        }
        self.content.len()
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn anchor(&self) -> usize {
        if self.reversed {
            self.selected.end
        } else {
            self.selected.start
        }
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content[..offset]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content[offset..]
            .chars()
            .next()
            .map(|ch| offset + ch.len_utf8())
            .unwrap_or(self.content.len())
    }

    /// VS Code-style word jump: skip whitespace, then a run of word chars or of punctuation.
    fn word_left(&self, offset: usize) -> usize {
        let before = &self.content[..offset];
        let mut chars = before.char_indices().rev().peekable();
        let mut at = offset;
        while let Some(&(i, ch)) = chars.peek() {
            if ch == ' ' || ch == '\t' {
                at = i;
                chars.next();
            } else {
                break;
            }
        }
        if let Some(&(_, first)) = chars.peek() {
            if first == '\n' {
                return chars.next().map_or(0, |(i, _)| i);
            }
            let wordy = is_word(first);
            for (i, ch) in chars {
                if ch == '\n' || ch == ' ' || ch == '\t' || is_word(ch) != wordy {
                    break;
                }
                at = i;
            }
        }
        at
    }

    fn word_right(&self, offset: usize) -> usize {
        let after = &self.content[offset..];
        let mut chars = after.char_indices().peekable();
        let mut at = offset;
        while let Some(&(i, ch)) = chars.peek() {
            if ch == ' ' || ch == '\t' {
                at = offset + i + ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        if let Some(&(i, first)) = chars.peek() {
            if first == '\n' {
                return offset + i + 1;
            }
            let wordy = is_word(first);
            for (i, ch) in chars {
                if ch == '\n' || ch == ' ' || ch == '\t' || is_word(ch) != wordy {
                    break;
                }
                at = offset + i + ch.len_utf8();
            }
        }
        at
    }

    fn word_at(&self, at: usize) -> Range<usize> {
        let start = self.content[..at]
            .char_indices()
            .rev()
            .take_while(|(_, ch)| is_word(*ch))
            .last()
            .map(|(i, _)| i)
            .unwrap_or(at);
        let end = at
            + self.content[at..]
                .char_indices()
                .take_while(|(_, ch)| is_word(*ch))
                .map(|(i, ch)| i + ch.len_utf8())
                .last()
                .unwrap_or(0);
        start..end
    }

    pub fn editable(&self) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|doc| doc.live && doc.can_edit)
    }

    pub fn uses_tabs(&self) -> bool {
        let (mut tabs, mut spaces) = (0, 0);
        for &start in self.lines.iter().take(400) {
            match self.content.as_bytes().get(start) {
                Some(b'\t') => tabs += 1,
                Some(b' ') => spaces += 1,
                _ => {}
            }
        }
        tabs > spaces
    }

    fn indent_unit(&self) -> String {
        if self.uses_tabs() {
            "\t".into()
        } else {
            " ".repeat(TAB)
        }
    }

    // Talking to the room

    fn send(&self, message: Option<Vec<u8>>) {
        if let (Some(message), Some(doc), Some(socket)) = (message, &self.doc, &self.socket) {
            socket.send_binary(doc.number, message);
        }
    }

    fn publish_cursor(&mut self) {
        let (anchor, head) = (self.anchor(), self.cursor());
        let (anchor, head) = (self.to_utf16(anchor) as u32, self.to_utf16(head) as u32);
        let message = self.doc.as_mut().and_then(|doc| {
            if doc.live {
                doc.set_cursor(anchor, head)
            } else {
                None
            }
        });
        self.send(message);
    }

    /// Called once the server has the room ready (`doc` message); starts the sync.
    pub fn joined(&mut self, cx: &mut Context<Self>) {
        if let (Some(doc), Some(socket)) = (&self.doc, &self.socket) {
            for message in doc.hello_messages() {
                socket.send_binary(doc.number, message);
            }
        }
        cx.notify();
    }

    /// Handles a y-protocols message for this file, keeping our selection in place.
    pub fn handle_binary(&mut self, data: &[u8], cx: &mut Context<Self>) {
        let (start, end) = (
            self.to_utf16(self.selected.start),
            self.to_utf16(self.selected.end),
        );
        let Some(doc) = self.doc.as_mut() else { return };
        let was_live = doc.live;
        let pins = (doc.sticky(start as u32), doc.sticky(end as u32));
        let (replies, changed) = doc.handle(data);
        let number = doc.number;
        let pinned = match pins {
            (Some(a), Some(b)) if changed && was_live => Some((doc.resolve(&a), doc.resolve(&b))),
            _ => None,
        };
        let now_live = doc.live;
        if let Some(socket) = &self.socket {
            for reply in replies {
                socket.send_binary(number, reply);
            }
        }
        if changed {
            self.reload_text();
            self.ghost = None;
            self.suggest = None;
            if let Some((Some(a), Some(b))) = pinned {
                let (a, b) = (
                    self.offset_from_utf16(a as usize),
                    self.offset_from_utf16(b as usize),
                );
                self.selected = a.min(b)..a.max(b);
            }
        } else {
            self.refresh_peers();
        }
        if now_live && !was_live {
            self.publish_cursor();
        }
        cx.notify();
    }

    /// Replaces `range` with `text`, trimming the common prefix/suffix so peers' cursors inside
    /// unchanged text don't jump.
    fn apply(&mut self, range: Range<usize>, text: &str) -> bool {
        if !self.editable() {
            return false;
        }
        let old = &self.content[range.clone()];
        let mut prefix = old
            .bytes()
            .zip(text.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(prefix) || !text.is_char_boundary(prefix) {
            prefix -= 1;
        }
        let mut suffix = old[prefix..]
            .bytes()
            .rev()
            .zip(text[prefix..].bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(old.len() - suffix)
            || !text.is_char_boundary(text.len() - suffix)
        {
            suffix -= 1;
        }
        let from = range.start + prefix;
        let to = range.end - suffix;
        let insert = &text[prefix..text.len() - suffix];
        if from == to && insert.is_empty() {
            return true;
        }
        let (start, end) = (self.to_utf16(from) as u32, self.to_utf16(to) as u32);
        let message = self
            .doc
            .as_mut()
            .and_then(|doc| doc.edit(start, end, insert));
        self.send(message);
        self.reload_text();
        true
    }

    /// Like `apply`, then puts the cursor after the new text.
    fn replace(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.apply(range.clone(), text) {
            window.play_system_bell();
            return;
        }
        let at = self.clamp(range.start + text.len());
        self.auto_closed.retain(|&pos| pos < range.start);
        self.select(at, at);
        self.goal_column = None;
        self.marked = None;
        self.after_edit(window, cx);
    }

    fn after_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.typed.take();
        self.ghost = None;
        self.refresh_suggest(typed, false);
        if typed.is_some() && self.suggest.is_none() {
            self.schedule_ai(false, cx);
        } else {
            self._ai_task = None;
        }
        self.publish_cursor();
        self.ensure_visible();
        self.wake_caret(cx);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn select(&mut self, anchor: usize, head: usize) {
        self.reversed = head < anchor;
        self.selected = anchor.min(head)..anchor.max(head);
    }

    fn history(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let before = self.content.clone();
        let message = self
            .doc
            .as_mut()
            .and_then(|doc| if redo { doc.redo() } else { doc.undo() });
        if message.is_none() {
            window.play_system_bell();
            return;
        }
        self.send(message);
        self.reload_text();
        // Move the cursor to where the undo/redo changed something.
        let same = before
            .bytes()
            .zip(self.content.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let tail = before
            .bytes()
            .rev()
            .zip(self.content.bytes().rev())
            .take_while(|(a, b)| a == b)
            .count()
            .min(self.content.len().saturating_sub(same));
        let at = self.clamp(self.content.len() - tail);
        self.select(at, at);
        self.after_edit(window, cx);
    }

    // Moving around

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.select(offset, offset);
        self.after_move(cx);
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let anchor = self.anchor();
        self.select(anchor, offset);
        self.after_move(cx);
    }

    fn after_move(&mut self, cx: &mut Context<Self>) {
        self.auto_closed.clear();
        self.suggest = None;
        self.ghost = None;
        self._ai_task = None;
        self.publish_cursor();
        self.ensure_visible();
        self.wake_caret(cx);
        cx.notify();
    }

    fn text_width(&self) -> Pixels {
        self.last_bounds
            .map(|b| b.size.width - self.gutter_width() - MINIMAP_W - SCROLLBAR_W)
            .unwrap_or(px(600.))
    }

    fn gutter_width(&self) -> Pixels {
        let digits = self.lines.len().to_string().len().max(5);
        self.char_w * digits as f32 + px(26.)
    }

    fn ensure_visible(&mut self) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let cursor = self.cursor();
        let line = self.line_of(cursor);
        let top = PAD_TOP + LINE_H * line as f32;
        if top < self.scroll.y {
            self.scroll.y = top - PAD_TOP;
        } else if top + LINE_H * 2. > self.scroll.y + bounds.size.height {
            self.scroll.y = top + LINE_H * 2. - bounds.size.height;
        }
        let range = self.line_range(line);
        let x = self.char_w * column_of(&self.content[range.clone()], cursor - range.start) as f32;
        let width = self.text_width();
        if x < self.scroll.x {
            self.scroll.x = (x - self.char_w * 4.).max(px(0.));
        } else if x > self.scroll.x + width - self.char_w * 4. {
            self.scroll.x = x - width + self.char_w * 8.;
        }
        self.clamp_scroll();
    }

    fn max_scroll_y(&self) -> Pixels {
        let height = self.last_bounds.map(|b| b.size.height).unwrap_or(px(0.));
        (PAD_TOP * 2. + LINE_H * self.lines.len() as f32 - height).max(px(0.))
    }

    fn clamp_scroll(&mut self) {
        self.scroll.y = self.scroll.y.max(px(0.)).min(self.max_scroll_y());
        // `widest` only covers lines drawn so far, so also leave room for the cursor's line.
        let cursor = self.cursor();
        let range = self.line_range(self.line_of(cursor));
        let cursor_x =
            self.char_w * column_of(&self.content[range.clone()], cursor - range.start) as f32;
        let max_x = (self.widest.max(cursor_x) + self.char_w * 8. - self.text_width()).max(px(0.));
        self.scroll.x = self.scroll.x.clamp(px(0.), max_x);
    }

    fn vertical(&self, lines: isize) -> usize {
        let cursor = self.cursor();
        let line = self.line_of(cursor);
        let range = self.line_range(line);
        let column = self
            .goal_column
            .unwrap_or_else(|| column_of(&self.content[range.clone()], cursor - range.start));
        let target = line as isize + lines;
        if target < 0 {
            return 0;
        }
        if target as usize >= self.lines.len() {
            return self.content.len();
        }
        let range = self.line_range(target as usize);
        range.start + byte_at_column(&self.content[range.clone()], column)
    }

    fn remember_column(&mut self) {
        if self.goal_column.is_none() {
            let cursor = self.cursor();
            let range = self.line_range(self.line_of(cursor));
            self.goal_column = Some(column_of(
                &self.content[range.clone()],
                cursor - range.start,
            ));
        }
    }

    fn page(&self) -> isize {
        self.last_bounds
            .map(|b| (b.size.height / LINE_H) as isize - 2)
            .unwrap_or(20)
            .max(1)
    }

    /// Smart Home: first non-blank character, or column 1 if already there.
    fn smart_home(&self) -> usize {
        let range = self.line_range(self.line_of(self.cursor()));
        let first = range.start
            + (self.content[range.clone()].len() - self.content[range.clone()].trim_start().len());
        if self.cursor() == first {
            range.start
        } else {
            first
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        let to = if self.selected.is_empty() {
            self.previous_boundary(self.cursor())
        } else {
            self.selected.start
        };
        self.move_to(to, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        let to = if self.selected.is_empty() {
            self.next_boundary(self.cursor())
        } else {
            self.selected.end
        };
        self.move_to(to, cx);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(list) = self.suggest.as_mut() {
            list.selected = list.selected.checked_sub(1).unwrap_or(list.items.len() - 1);
            return cx.notify();
        }
        self.remember_column();
        let to = if self.selected.is_empty() {
            self.vertical(-1)
        } else {
            self.selected.start
        };
        self.move_to(to, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(list) = self.suggest.as_mut() {
            list.selected = (list.selected + 1) % list.items.len();
            return cx.notify();
        }
        self.remember_column();
        let to = if self.selected.is_empty() {
            self.vertical(1)
        } else {
            self.selected.end
        };
        self.move_to(to, cx);
    }

    fn word_left_action(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        let to = self.word_left(self.cursor());
        self.move_to(to, cx);
    }

    fn word_right_action(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        let to = self.word_right(self.cursor());
        self.move_to(to, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.remember_column();
        let to = self.vertical(-self.page());
        self.scroll.y -= LINE_H * self.page() as f32;
        self.move_to(to, cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.remember_column();
        let to = self.vertical(self.page());
        self.scroll.y += LINE_H * self.page() as f32;
        self.move_to(to, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        self.select_to(self.previous_boundary(self.cursor()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        self.select_to(self.next_boundary(self.cursor()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.remember_column();
        let to = self.vertical(-1);
        self.select_to(to, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.remember_column();
        let to = self.vertical(1);
        self.select_to(to, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        self.select_to(self.word_left(self.cursor()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        self.select_to(self.word_right(self.cursor()), cx);
    }

    fn line_start(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        let to = self.smart_home();
        self.move_to(to, cx);
    }

    fn line_end(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        let to = self.line_range(self.line_of(self.cursor())).end;
        self.move_to(to, cx);
    }

    fn select_line_start(&mut self, _: &SelectLineStart, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.smart_home();
        self.select_to(to, cx);
    }

    fn select_line_end(&mut self, _: &SelectLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.line_range(self.line_of(self.cursor())).end;
        self.select_to(to, cx);
    }

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn select_doc_start(&mut self, _: &SelectDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, cx);
    }

    fn select_doc_end(&mut self, _: &SelectDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selected = 0..self.content.len();
        self.reversed = false;
        self.publish_cursor();
        cx.notify();
    }

    /// Selects the current line, extending by a line on each press.
    fn select_line(&mut self, _: &SelectLine, _: &mut Window, cx: &mut Context<Self>) {
        let first = self.line_of(self.selected.start);
        let mut last = self.line_of(self.selected.end);
        let full = self.selected.start == self.lines[first]
            && self
                .lines
                .get(last)
                .is_some_and(|&start| start == self.selected.end)
            && !self.selected.is_empty();
        if full {
            last = self.line_of(self.selected.end);
        }
        let end = self
            .lines
            .get(last + 1)
            .copied()
            .unwrap_or(self.content.len());
        self.select(self.lines[first], end);
        self.after_move(cx);
    }

    // Editing

    /// Lines touched by the selection. A selection that ends at column 1 doesn't count that line.
    fn selected_lines(&self) -> Range<usize> {
        let first = self.line_of(self.selected.start);
        let mut last = self.line_of(self.selected.end);
        if last > first && self.lines[last] == self.selected.end {
            last -= 1;
        }
        first..last + 1
    }

    /// Byte range covering whole lines.
    fn lines_span(&self, lines: &Range<usize>) -> Range<usize> {
        self.lines[lines.start]..self.line_range(lines.end - 1).end
    }

    /// Rewrites each line in `lines` with `edit`, keeping the selection on the same text.
    fn rewrite_lines(
        &mut self,
        lines: Range<usize>,
        edit: impl Fn(&str) -> String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let span = self.lines_span(&lines);
        let old: Vec<&str> = self.content[span.clone()].split('\n').collect();
        let new: Vec<String> = old.iter().map(|line| edit(line)).collect();
        let (anchor, head) = (self.anchor(), self.cursor());
        let shift = |offset: usize| -> usize {
            let line = self.line_of(offset);
            if !lines.contains(&line) {
                return offset;
            }
            let i = line - lines.start;
            let column = offset - self.lines[line];
            let delta = new[i].len() as isize - old[i].len() as isize;
            let start: usize = new[..i].iter().map(|l| l.len() + 1).sum::<usize>() + span.start;
            (start as isize + (column as isize + delta).max(0)).max(start as isize) as usize
        };
        let (anchor, head) = (shift(anchor), shift(head));
        if !self.apply(span, &new.join("\n")) {
            window.play_system_bell();
            return;
        }
        let (anchor, head) = (self.clamp(anchor), self.clamp(head));
        self.select(anchor, head);
        self.after_edit(window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = Some(Typed::Delete);
        if !self.selected.is_empty() {
            return self.replace(self.selected.clone(), "", window, cx);
        }
        let cursor = self.cursor();
        if cursor == 0 {
            return;
        }
        let previous = self.previous_boundary(cursor);
        let before = self.content[previous..cursor].chars().next();
        let after = self.content[cursor..].chars().next();
        // Inside a pair we auto-closed: remove both halves.
        if let (Some(open), Some(close)) = (before, after)
            && closing_for(open) == Some(close)
            && self.auto_closed.contains(&cursor)
        {
            return self.replace(previous..cursor + close.len_utf8(), "", window, cx);
        }
        // In space indentation, go back to the previous tab stop.
        let range = self.line_range(self.line_of(cursor));
        let lead = &self.content[range.start..cursor];
        if !lead.is_empty() && lead.bytes().all(|b| b == b' ') {
            let remove = match lead.len() % TAB {
                0 => TAB,
                partial => partial,
            };
            return self.replace(cursor - remove.min(lead.len())..cursor, "", window, cx);
        }
        self.replace(previous..cursor, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.selected.is_empty() {
            let cursor = self.cursor();
            cursor..self.next_boundary(cursor)
        } else {
            self.selected.clone()
        };
        if !range.is_empty() {
            self.replace(range, "", window, cx);
        }
    }

    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = if self.selected.is_empty() {
            self.word_left(self.cursor())..self.cursor()
        } else {
            self.selected.clone()
        };
        self.replace(range, "", window, cx);
    }

    fn delete_word_right(
        &mut self,
        _: &DeleteWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = if self.selected.is_empty() {
            self.cursor()..self.word_right(self.cursor())
        } else {
            self.selected.clone()
        };
        self.replace(range, "", window, cx);
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cursor = self.cursor();
        let start = self.line_range(self.line_of(cursor)).start;
        let range = if !self.selected.is_empty() {
            self.selected.clone()
        } else if cursor == start {
            // Already at the start: join with the line above, like a normal backspace.
            self.previous_boundary(cursor)..cursor
        } else {
            start..cursor
        };
        self.replace(range, "", window, cx);
    }

    fn delete_line(&mut self, _: &DeleteLine, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.selected_lines();
        let start = self.lines[lines.start];
        let end = self.lines.get(lines.end).copied();
        let range = match end {
            Some(end) => start..end,
            None if start > 0 => start - 1..self.content.len(),
            None => start..self.content.len(),
        };
        let column = self.goal_column.unwrap_or_else(|| {
            let cursor = self.cursor();
            let r = self.line_range(self.line_of(cursor));
            column_of(&self.content[r.clone()], cursor - r.start)
        });
        if !self.apply(range.clone(), "") {
            return window.play_system_bell();
        }
        let line = self
            .line_of(self.clamp(range.start))
            .min(self.lines.len() - 1);
        let r = self.line_range(line);
        let at = r.start + byte_at_column(&self.content[r.clone()], column);
        self.select(at, at);
        self.after_edit(window, cx);
    }

    /// Keeps the indentation, indents one more after `:` or an opening bracket, and puts the
    /// cursor on its own line between a pair like `{}`.
    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.suggest.is_some() {
            return self.accept_suggest(window, cx);
        }
        self.typed = Some(Typed::Newline);
        let start = self.selected.start;
        let line = self.line_range(self.line_of(start));
        let text = &self.content[line.start..start];
        let indent: String = text
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();
        let before = text.trim_end();
        let after = self.content[self.selected.end..].chars().next();
        let unit = self.indent_unit();
        let opens = before.ends_with(':')
            || before.ends_with('{')
            || before.ends_with('[')
            || before.ends_with('(');
        let closes = matches!(
            (before.chars().last(), after),
            (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')'))
        );
        if closes {
            let insert = format!("\n{indent}{unit}\n{indent}");
            let caret = start + 1 + indent.len() + unit.len();
            if self.apply(self.selected.clone(), &insert) {
                self.select(caret, caret);
                self.after_edit(window, cx);
            }
            return;
        }
        let insert = if opens {
            format!("\n{indent}{unit}")
        } else {
            format!("\n{indent}")
        };
        self.replace(self.selected.clone(), &insert, window, cx);
    }

    fn insert_line_below(
        &mut self,
        _: &InsertLineBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line = self.line_range(self.line_of(self.cursor()));
        let indent: String = self.content[line.clone()]
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();
        self.replace(line.end..line.end, &format!("\n{indent}"), window, cx);
    }

    fn insert_line_above(
        &mut self,
        _: &InsertLineAbove,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line = self.line_range(self.line_of(self.cursor()));
        let indent: String = self.content[line.clone()]
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();
        if self.apply(line.start..line.start, &format!("{indent}\n")) {
            let at = line.start + indent.len();
            self.select(at, at);
            self.after_edit(window, cx);
        }
    }

    /// Indents a multi-line selection, otherwise inserts up to the next tab stop.
    fn tab(&mut self, _: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .ghost
            .as_ref()
            .is_some_and(|g| g.at == self.cursor() && self.selected.is_empty())
        {
            return self.accept_ghost(window, cx);
        }
        if self.suggest.is_some() {
            return self.accept_suggest(window, cx);
        }
        if self.line_of(self.selected.start) != self.line_of(self.selected.end) {
            return self.indent(&Indent, window, cx);
        }
        if self.uses_tabs() {
            return self.replace(self.selected.clone(), "\t", window, cx);
        }
        let cursor = self.selected.start;
        let range = self.line_range(self.line_of(cursor));
        let column = column_of(&self.content[range.clone()], cursor - range.start);
        let spaces = TAB - column % TAB;
        self.replace(self.selected.clone(), &" ".repeat(spaces), window, cx);
    }

    fn indent(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        let unit = self.indent_unit();
        let lines = self.selected_lines();
        self.rewrite_lines(
            lines,
            |line| {
                if line.is_empty() {
                    String::new()
                } else {
                    format!("{unit}{line}")
                }
            },
            window,
            cx,
        );
    }

    fn outdent(&mut self, _: &Outdent, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.selected_lines();
        self.rewrite_lines(
            lines,
            |line| {
                if let Some(rest) = line.strip_prefix('\t') {
                    return rest.to_owned();
                }
                let spaces = line.bytes().take(TAB).take_while(|b| *b == b' ').count();
                line[spaces..].to_owned()
            },
            window,
            cx,
        );
    }

    fn toggle_comment(&mut self, _: &ToggleComment, window: &mut Window, cx: &mut Context<Self>) {
        let Some(marker) = self.highlights.comment_marker() else {
            return window.play_system_bell();
        };
        let lines = self.selected_lines();
        let texts: Vec<&str> = lines.clone().map(|line| self.line_text(line)).collect();
        let all_commented = texts
            .iter()
            .filter(|line| !line.trim().is_empty())
            .all(|line| line.trim_start().starts_with(marker));
        let indent = texts
            .iter()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.len() - line.trim_start().len())
            .min()
            .unwrap_or(0);
        self.rewrite_lines(
            lines,
            |line| {
                if line.trim().is_empty() {
                    return line.to_owned();
                }
                if all_commented {
                    let lead = line.len() - line.trim_start().len();
                    let rest = &line[lead + marker.len()..];
                    format!(
                        "{}{}",
                        &line[..lead],
                        rest.strip_prefix(' ').unwrap_or(rest)
                    )
                } else {
                    format!("{}{marker} {}", &line[..indent], &line[indent..])
                }
            },
            window,
            cx,
        );
    }

    /// Swaps the selected lines with the line above or below.
    fn move_lines(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.selected_lines();
        if (!down && lines.start == 0) || (down && lines.end >= self.lines.len()) {
            return;
        }
        let other = if down { lines.end } else { lines.start - 1 };
        let block = self.content[self.lines_span(&lines)].to_owned();
        let neighbour = self.line_text(other).to_owned();
        let span = if down {
            self.lines[lines.start]..self.line_range(other).end
        } else {
            self.lines[other]..self.line_range(lines.end - 1).end
        };
        let text = if down {
            format!("{neighbour}\n{block}")
        } else {
            format!("{block}\n{neighbour}")
        };
        let shift = neighbour.len() + 1;
        let (anchor, head) = (self.anchor(), self.cursor());
        if !self.apply(span, &text) {
            return window.play_system_bell();
        }
        let moved = |at: usize| if down { at + shift } else { at - shift };
        self.select(moved(anchor), moved(head));
        self.after_edit(window, cx);
    }

    fn move_line_up(&mut self, _: &MoveLineUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_lines(false, window, cx);
    }

    fn move_line_down(&mut self, _: &MoveLineDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_lines(true, window, cx);
    }

    /// Duplicates the selected lines.
    fn copy_lines(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.selected_lines();
        let span = self.lines_span(&lines);
        let block = self.content[span.clone()].to_owned();
        let (anchor, head) = (self.anchor(), self.cursor());
        if !self.apply(span.end..span.end, &format!("\n{block}")) {
            return window.play_system_bell();
        }
        if down {
            let shift = block.len() + 1;
            self.select(anchor + shift, head + shift);
        } else {
            self.select(anchor, head);
        }
        self.after_edit(window, cx);
    }

    fn copy_line_up(&mut self, _: &CopyLineUp, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_lines(false, window, cx);
    }

    fn copy_line_down(&mut self, _: &CopyLineDown, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_lines(true, window, cx);
    }

    /// With nothing selected, copy and cut work on the whole line.
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let text = if self.selected.is_empty() {
            format!("{}\n", self.line_text(self.line_of(self.cursor())))
        } else {
            self.content[self.selected.clone()].to_string()
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.copy(&Copy, window, cx);
        if self.selected.is_empty() {
            self.delete_line(&DeleteLine, window, cx);
        } else {
            self.replace(self.selected.clone(), "", window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace(
                self.selected.clone(),
                &text.replace("\r\n", "\n"),
                window,
                cx,
            );
        }
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.history(false, window, cx);
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.history(true, window, cx);
    }

    /// Handles typed text, including auto-closing brackets and quotes and wrapping a selection.
    fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // If the user types what the suggestion says, keep showing the rest of it.
        let cursor = self.cursor();
        let continued = self
            .ghost
            .as_ref()
            .filter(|g| {
                g.at == cursor
                    && self.selected.is_empty()
                    && g.text.starts_with(text)
                    && g.text.len() > text.len()
            })
            .map(|g| g.text[text.len()..].to_owned());
        let mut chars = text.chars();
        self.typed = match (chars.next(), chars.next()) {
            (Some(ch), None) => Some(Typed::Char(ch)),
            _ => None,
        };
        self.type_text_inner(text, window, cx);
        self.typed = None;
        if let Some(rest) = continued {
            self._ai_task = None;
            self.suggest = None;
            self.ghost = Some(Ghost {
                at: self.cursor(),
                text: rest,
            });
            cx.notify();
        }
    }

    fn type_text_inner(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut chars = text.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            return self.replace(self.selected.clone(), text, window, cx);
        };
        let cursor = self.selected.start;
        let next = self.content[self.selected.end..].chars().next();
        if self.selected.is_empty() && next == Some(ch) && self.auto_closed.contains(&cursor) {
            self.auto_closed.retain(|&at| at != cursor);
            let at = cursor + ch.len_utf8();
            self.move_to(at, cx);
            return;
        }
        if let Some(close) = closing_for(ch) {
            if !self.selected.is_empty() {
                let inner = self.content[self.selected.clone()].to_owned();
                let range = self.selected.clone();
                if self.apply(range.clone(), &format!("{ch}{inner}{close}")) {
                    let start = range.start + ch.len_utf8();
                    self.select(start, start + inner.len());
                    self.after_edit(window, cx);
                }
                return;
            }
            let prev = self.content[..cursor].chars().next_back();
            let quote = matches!(ch, '"' | '\'' | '`');
            let closes_here = next.is_none_or(|n| n.is_whitespace() || ")]};,:".contains(n));
            let mid_word = quote && prev.is_some_and(is_word);
            if closes_here && !mid_word {
                let pair = format!("{ch}{close}");
                if self.apply(cursor..cursor, &pair) {
                    let at = cursor + ch.len_utf8();
                    self.select(at, at);
                    self.auto_closed.push(at);
                    self.after_edit(window, cx);
                }
                return;
            }
        }
        self.replace(self.selected.clone(), text, window, cx);
    }

    // Suggestions

    /// True when the cursor is in a string or comment.
    fn in_quiet_text(&mut self) -> bool {
        let cursor = self.cursor();
        let line = self.line_of(cursor);
        let column = cursor - self.lines[line];
        if column == 0 {
            return false;
        }
        let content = &self.content;
        let lines = &self.lines;
        let text = |i: usize| {
            let start = lines[i];
            let end = lines.get(i + 1).map(|n| n - 1).unwrap_or(content.len());
            content[start..end].to_owned()
        };
        self.highlights
            .line(line, text)
            .iter()
            .any(|span| span.quiet && span.start < column && column <= span.end)
    }

    /// Opens, filters or closes the autocomplete list. `explicit` is Ctrl+Space.
    fn refresh_suggest(&mut self, typed: Option<Typed>, explicit: bool) {
        let keep = explicit
            || matches!(typed, Some(Typed::Char(ch)) if suggest::is_word_char(ch))
            || (matches!(typed, Some(Typed::Delete)) && self.suggest.is_some());
        if !keep || !self.selected.is_empty() || !self.editable() {
            self.suggest = None;
            return;
        }
        let cursor = self.cursor();
        let start = self.content[..cursor]
            .char_indices()
            .rev()
            .take_while(|(_, ch)| suggest::is_word_char(*ch))
            .last()
            .map(|(i, _)| i)
            .unwrap_or(cursor);
        let typed_word = &self.content[start..cursor];
        if (typed_word.is_empty() && !explicit) || (!explicit && self.in_quiet_text()) {
            self.suggest = None;
            return;
        }
        let end = cursor
            + self.content[cursor..]
                .char_indices()
                .take_while(|(_, ch)| suggest::is_word_char(*ch))
                .map(|(i, ch)| i + ch.len_utf8())
                .last()
                .unwrap_or(0);
        let typed_word = self.content[start..cursor].to_owned();
        let items = if typed_word.is_empty() {
            Vec::new()
        } else {
            suggest::candidates(
                &typed_word,
                &self.highlights.keywords(),
                &self.content,
                start..end,
            )
        };
        if items.is_empty() {
            self.suggest = None;
            return;
        }
        let selected = self
            .suggest
            .as_ref()
            .and_then(|old| old.items.get(old.selected))
            .and_then(|label| items.iter().position(|item| item.label == label.label))
            .unwrap_or(0);
        self.suggest = Some(SuggestState {
            start,
            items,
            selected,
        });
    }

    fn trigger_suggest(&mut self, _: &TriggerSuggest, _: &mut Window, cx: &mut Context<Self>) {
        self.refresh_suggest(None, true);
        cx.notify();
    }

    fn accept_suggest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.suggest.take() else {
            return;
        };
        let Some(item) = list.items.get(list.selected) else {
            return;
        };
        let label = item.label.clone();
        let cursor = self.cursor();
        let end = cursor
            + self.content[cursor..]
                .char_indices()
                .take_while(|(_, ch)| suggest::is_word_char(*ch))
                .map(|(i, ch)| i + ch.len_utf8())
                .last()
                .unwrap_or(0);
        self.replace(list.start..end, &label, window, cx);
        self.suggest = None;
    }

    fn pick_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(list) = self.suggest.as_mut() {
            list.selected = index;
        }
        self.accept_suggest(window, cx);
    }

    // AI suggestions

    fn trigger_ai(&mut self, _: &TriggerAi, _: &mut Window, cx: &mut Context<Self>) {
        self.suggest = None;
        self.schedule_ai(true, cx);
    }

    /// Asks the panel for an AI completion after a short pause. Does nothing unless the user turned
    /// AI suggestions on.
    fn schedule_ai(&mut self, explicit: bool, cx: &mut Context<Self>) {
        self._ai_task = None;
        let Some(ai) = self.ai.clone().filter(|ai| ai.enabled) else {
            return;
        };
        let Some(path) = self.doc.as_ref().map(|doc| doc.path.clone()) else {
            return;
        };
        if !self.editable() || !self.selected.is_empty() || self.find.is_some() {
            return;
        }
        let cursor = self.cursor();
        let line = self.line_range(self.line_of(cursor));
        if !explicit
            && !suggest::should_ask_ai(
                &self.content[line.start..cursor],
                &self.content[cursor..line.end],
            )
        {
            return;
        }
        let before_start = self.content[..cursor]
            .char_indices()
            .rev()
            .nth(7_999)
            .map_or(0, |(i, _)| i);
        let before = self.content[before_start..cursor].to_owned();
        let after_end = self.content[cursor..]
            .char_indices()
            .nth(2_500)
            .map_or(self.content.len(), |(i, _)| cursor + i);
        let after = self.content[cursor..after_end].to_owned();

        // Still typing along with the last suggestion? Show what's left instead of asking again.
        if let Some((last_path, last_before, insert)) = &self.last_ai
            && *last_path == path
            && before.starts_with(last_before.as_str())
        {
            let typed = &before[last_before.len()..];
            if insert.starts_with(typed) && insert.len() > typed.len() {
                self.ghost = Some(Ghost {
                    at: cursor,
                    text: insert[typed.len()..].to_owned(),
                });
                return;
            }
        }

        let epoch = self.epoch;
        self._ai_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(280))
                .await;
            let (api, server, asked_path, asked_before) = (
                ai.api.clone(),
                ai.server.clone(),
                path.clone(),
                before.clone(),
            );
            let answer = cx
                .background_spawn(async move {
                    api.complete(&server, &asked_path, &asked_before, &after)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Ok(answer) = answer else { return };
                this.ai_left = answer.left.or(this.ai_left);
                this.ai_note = match answer.reason.as_deref() {
                    Some("limit") => Some("limit"),
                    Some("paused" | "unavailable") => Some("paused"),
                    _ => None,
                };
                if this.epoch != epoch || this.cursor() != cursor || answer.completion.is_empty() {
                    return cx.notify();
                }
                this.last_ai = Some((path, before, answer.completion.clone()));
                this.suggest = None;
                this.ghost = Some(Ghost {
                    at: cursor,
                    text: answer.completion,
                });
                cx.notify();
            });
        }));
    }

    fn accept_ghost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ghost) = self.ghost.take() else {
            return;
        };
        self.last_ai = None;
        self.replace(ghost.at..ghost.at, &ghost.text, window, cx);
        self.ghost = None;
        self._ai_task = None;
    }

    // Find

    fn find_open(&self, window: &Window) -> bool {
        self.find.is_some() && self.find_focus.is_focused(window)
    }

    fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let seed =
            if !self.selected.is_empty() && !self.content[self.selected.clone()].contains('\n') {
                Some(self.content[self.selected.clone()].to_owned())
            } else {
                None
            };
        let query = seed
            .or_else(|| self.find.as_ref().map(|find| find.query.clone()))
            .unwrap_or_default();
        self.find = Some(FindState {
            query,
            matches: Vec::new(),
            current: None,
        });
        self.refresh_find();
        self.pick_match_from(self.selected.start, true);
        window.focus(&self.find_focus, cx);
        cx.notify();
    }

    fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        if self.suggest.is_some() || self.ghost.is_some() {
            self.suggest = None;
            self.ghost = None;
            self._ai_task = None;
            return cx.notify();
        }
        self.find = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn refresh_find(&mut self) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.matches.clear();
        find.current = None;
        if find.query.is_empty() {
            return;
        }
        let haystack = self.content.to_lowercase();
        let needle = find.query.to_lowercase();
        // Lowercasing can change byte lengths outside ASCII. Fall back to a case-sensitive search.
        let (haystack, needle) =
            if haystack.len() == self.content.len() && needle.len() == find.query.len() {
                (haystack, needle)
            } else {
                (self.content.clone(), find.query.clone())
            };
        let mut from = 0;
        while let Some(found) = haystack[from..].find(&needle) {
            let start = from + found;
            find.matches.push(start..start + needle.len());
            from = start + needle.len().max(1);
            if find.matches.len() >= 19_999 {
                break;
            }
        }
    }

    fn pick_match_from(&mut self, offset: usize, forward: bool) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.matches.is_empty() {
            find.current = None;
            return;
        }
        let index = if forward {
            find.matches
                .iter()
                .position(|m| m.start >= offset)
                .unwrap_or(0)
        } else {
            find.matches
                .iter()
                .rposition(|m| m.start < offset)
                .unwrap_or(find.matches.len() - 1)
        };
        find.current = Some(index);
        let found = find.matches[index].clone();
        self.select(found.start, found.end);
        self.publish_cursor();
        self.ensure_visible();
    }

    fn find_next(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            return self.open_find(&Find, window, cx);
        }
        let from = self.selected.start + 1;
        self.pick_match_from(from.min(self.content.len()), true);
        cx.notify();
    }

    fn find_previous(&mut self, _: &FindPrevious, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            return self.open_find(&Find, window, cx);
        }
        self.pick_match_from(self.selected.start, false);
        cx.notify();
    }

    fn find_backspace(&mut self, _: &FindBackspace, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.as_mut() {
            find.query.pop();
        }
        self.refresh_find();
        self.pick_match_from(self.selected.start, true);
        cx.notify();
    }

    fn type_into_find(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(find) = self.find.as_mut() {
            find.query.push_str(&text.replace('\n', ""));
        }
        self.refresh_find();
        self.pick_match_from(self.selected.start, true);
        cx.notify();
    }

    // Mouse

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        let y = position.y - bounds.top() - PAD_TOP + self.scroll.y;
        if y < px(0.) {
            return 0;
        }
        let line = ((y / LINE_H) as usize).min(self.lines.len() - 1);
        let range = self.line_range(line);
        let x = position.x - (bounds.left() + self.gutter_width()) + self.scroll.x;
        if x < px(0.) {
            return range.start;
        }
        let Some(layout) = self.last_lines.iter().find(|layout| layout.index == line) else {
            let column = (x / self.char_w).round() as usize;
            return range.start + byte_at_column(&self.content[range.clone()], column);
        };
        let shown = layout.shaped.closest_index_for_x(x);
        let mut best = 0;
        for (i, _) in self.content[range.clone()]
            .char_indices()
            .chain(std::iter::once((range.len(), ' ')))
        {
            if layout.map[i] <= shown {
                best = i;
            } else {
                break;
            }
        }
        range.start + best
    }

    fn minimap_left(&self, bounds: Bounds<Pixels>) -> Pixels {
        bounds.right() - SCROLLBAR_W - MINIMAP_W
    }

    /// First line shown in the minimap, which scrolls with the editor once the file is too long.
    fn minimap_first(&self, height: Pixels) -> usize {
        let fits = (height / px(MINIMAP_LINE)) as usize;
        if self.lines.len() <= fits {
            return 0;
        }
        let ratio = if self.max_scroll_y() > px(0.) {
            self.scroll.y / self.max_scroll_y()
        } else {
            0.
        };
        ((self.lines.len() - fits) as f32 * ratio) as usize
    }

    fn scroll_to_minimap(&mut self, y: Pixels) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let first = self.minimap_first(bounds.size.height);
        let line = first as f32 + ((y - bounds.top()) / px(MINIMAP_LINE));
        let visible = bounds.size.height / LINE_H;
        self.scroll.y = LINE_H * (line - visible / 2.).max(0.);
        self.clamp_scroll();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let x = event.position.x;
        if x >= bounds.right() - SCROLLBAR_W {
            let (top, height) = self.scrollbar_thumb(bounds);
            let grab = if event.position.y >= top && event.position.y <= top + height {
                event.position.y - top
            } else {
                let y = event.position.y - bounds.top() - height / 2.;
                self.scroll.y =
                    self.max_scroll_y() * (y / (bounds.size.height - height)).clamp(0., 1.);
                self.clamp_scroll();
                height / 2.
            };
            self.drag = Drag::Scrollbar(grab, height);
            cx.notify();
            return;
        }
        if x >= self.minimap_left(bounds) {
            self.drag = Drag::Minimap;
            self.scroll_to_minimap(event.position.y);
            cx.notify();
            return;
        }
        window.focus(&self.focus, cx);
        self.goal_column = None;
        let at = self.offset_at(event.position);
        if x < bounds.left() + self.gutter_width() {
            let line = self.line_of(at);
            let end = self
                .lines
                .get(line + 1)
                .copied()
                .unwrap_or(self.content.len());
            self.select(self.lines[line], end);
            self.drag = Drag::Lines(line);
            self.after_move(cx);
            return;
        }
        self.drag = Drag::Text;
        if event.click_count >= 3 {
            let line = self.line_of(at);
            let end = self
                .lines
                .get(line + 1)
                .copied()
                .unwrap_or(self.content.len());
            self.select(self.lines[line], end);
            self.after_move(cx);
        } else if event.click_count == 2 && !event.modifiers.shift {
            let word = self.word_at(at);
            self.select(word.start, word.end);
            self.after_move(cx);
        } else if event.modifiers.shift {
            self.select_to(at, cx);
        } else {
            self.move_to(at, cx);
        }
    }

    fn scrollbar_thumb(&self, bounds: Bounds<Pixels>) -> (Pixels, Pixels) {
        let total = PAD_TOP * 2. + LINE_H * self.lines.len() as f32;
        let height = (bounds.size.height * (bounds.size.height / total))
            .max(px(24.))
            .min(bounds.size.height);
        let ratio = if self.max_scroll_y() > px(0.) {
            self.scroll.y / self.max_scroll_y()
        } else {
            0.
        };
        (bounds.top() + (bounds.size.height - height) * ratio, height)
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !event.dragging() {
            return;
        }
        let Some(bounds) = self.last_bounds else {
            return;
        };
        match self.drag {
            Drag::Text => {
                let at = self.offset_at(event.position);
                self.select_to(at, cx);
            }
            Drag::Lines(from) => {
                let line = self.line_of(self.offset_at(event.position));
                let (first, last) = (from.min(line), from.max(line));
                let end = self
                    .lines
                    .get(last + 1)
                    .copied()
                    .unwrap_or(self.content.len());
                if line < from {
                    let anchor = self
                        .lines
                        .get(from + 1)
                        .copied()
                        .unwrap_or(self.content.len());
                    self.select(anchor, self.lines[first]);
                } else {
                    self.select(self.lines[first], end);
                }
                self.after_move(cx);
            }
            Drag::Scrollbar(grab, height) => {
                let y = event.position.y - bounds.top() - grab;
                let room = (bounds.size.height - height).max(px(1.));
                self.scroll.y = self.max_scroll_y() * (y / room).clamp(0., 1.);
                self.clamp_scroll();
                cx.notify();
            }
            Drag::Minimap => {
                self.scroll_to_minimap(event.position.y);
                cx.notify();
            }
            Drag::None => {}
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.drag = Drag::None;
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(LINE_H);
        if event.modifiers.shift && delta.x == px(0.) {
            self.scroll.x -= delta.y;
        } else {
            self.scroll.x -= delta.x;
            self.scroll.y -= delta.y;
        }
        self.clamp_scroll();
        cx.notify();
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.find_open(window) {
            return Some(String::new());
        }
        let range = self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end);
        actual.replace(self.to_utf16(range.start)..self.to_utf16(range.end));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.find_open(window) {
            return Some(UTF16Selection {
                range: 0..0,
                reversed: false,
            });
        }
        Some(UTF16Selection {
            range: self.to_utf16(self.selected.start)..self.to_utf16(self.selected.end),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_open(window) {
            return;
        }
        self.selected = self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end);
        self.reversed = false;
        self.publish_cursor();
        cx.notify();
    }

    fn text_length_utf16(&mut self, window: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        if self.find_open(window) {
            return Some(0);
        }
        Some(self.to_utf16(self.content.len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|range| self.to_utf16(range.start)..self.to_utf16(range.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_open(window) {
            return self.type_into_find(text, cx);
        }
        let marked = self.marked.take();
        match range
            .map(|range| self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end))
            .or(marked)
        {
            Some(range) if range != self.selected => self.replace(range, text, window, cx),
            _ => self.type_text(text, window, cx),
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_open(window) {
            return;
        }
        let range = range
            .map(|range| self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        let start = range.start;
        self.replace(range, text, window, cx);
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let start = self.offset_from_utf16(range.start);
        let line = self.line_of(start);
        let layout = self.last_lines.iter().find(|layout| layout.index == line)?;
        let x = layout.shaped.x_for_index(layout.map[start - layout.start]);
        Some(Bounds::new(
            point(
                bounds.left() + self.gutter_width() + x - self.scroll.x,
                layout.y,
            ),
            size(px(2.), LINE_H),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.to_utf16(self.offset_at(point)))
    }
}

// Drawing

struct EditorElement {
    editor: Entity<Editor>,
}

struct Prepainted {
    ghost_lines: Vec<(ShapedLine, Point<Pixels>)>,
    lines: Vec<LineLayout>,
    numbers: Vec<(ShapedLine, Point<Pixels>)>,
    under: Vec<PaintQuad>,
    boxes: Vec<PaintQuad>,
    over: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
    flags: Vec<(PaintQuad, ShapedLine, Point<Pixels>)>,
    minimap: Vec<PaintQuad>,
    chrome: Vec<PaintQuad>,
    text_mask: Bounds<Pixels>,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepainted {
        let mono = font(MONO);
        let char_w = window
            .text_system()
            .shape_line(
                SharedString::from("0"),
                FONT_SIZE,
                &[plain_run(1, &mono, FOREGROUND)],
                None,
            )
            .width;

        // Highlighting for the visible lines and the minimap lines.
        let (first, visible, mini_first, mini_count) = {
            let editor = self.editor.read(cx);
            let first = ((editor.scroll.y - PAD_TOP) / LINE_H).floor().max(0.) as usize;
            let visible = (bounds.size.height / LINE_H).ceil() as usize + 2;
            let mini_first = editor.minimap_first(bounds.size.height);
            let mini_count = (bounds.size.height / px(MINIMAP_LINE)) as usize + 1;
            (first, visible, mini_first, mini_count)
        };
        let (spans, mini_spans) = self.editor.update(cx, |editor, _| {
            editor.char_w = char_w;
            editor.last_bounds = Some(bounds);
            let total = editor.lines.len();
            let wanted = |from: usize, count: usize| from.min(total)..(from + count).min(total);
            let content = &editor.content;
            let lines = &editor.lines;
            let text = |i: usize| {
                let start = lines[i];
                let end = lines.get(i + 1).map(|n| n - 1).unwrap_or(content.len());
                content[start..end].to_owned()
            };
            let mut collect = |range: Range<usize>| -> Vec<Vec<Span>> {
                range
                    .map(|i| editor.highlights.line(i, text).to_vec())
                    .collect()
            };
            (
                collect(wanted(first, visible)),
                collect(wanted(mini_first, mini_count)),
            )
        });

        let editor = self.editor.read(cx);
        let focused = editor.focus.is_focused(window) || editor.find_focus.is_focused(window);
        let gutter = editor.gutter_width();
        let text_left = bounds.left() + gutter - editor.scroll.x;
        let text_mask = Bounds::from_corners(
            point(bounds.left() + gutter, bounds.top()),
            point(editor.minimap_left(bounds), bounds.bottom()),
        );
        let cursor = editor.cursor();
        let cursor_line = editor.line_of(cursor);
        let selected = editor.selected.clone();
        let mut lines = Vec::new();
        let mut numbers = Vec::new();
        let mut under = Vec::new();
        let mut boxes = Vec::new();
        let mut over = Vec::new();
        let mut widest = editor.widest;

        // Highlight other occurrences of the selection, or of the word under the cursor.
        let marked_text: Option<String> = if !selected.is_empty() {
            let text = &editor.content[selected.clone()];
            (!text.contains('\n') && !text.trim().is_empty() && text.len() <= 200)
                .then(|| text.to_owned())
        } else {
            let word = editor.word_at(cursor);
            (!word.is_empty()).then(|| editor.content[word].to_owned())
        };
        let whole_word = selected.is_empty();

        let bracket_pair = matching_bracket(editor, cursor);

        // AI suggestion: first line inline at the cursor, further lines inserted below it (pushing
        // the rest of the file down).
        let ghost = editor
            .ghost
            .as_ref()
            .filter(|g| g.at == cursor && selected.is_empty());
        let ghost_parts: Vec<&str> = ghost
            .map(|g| g.text.split('\n').collect())
            .unwrap_or_default();
        let ghost_extra = ghost_parts.len().saturating_sub(1);
        let mut ghost_lines: Vec<(ShapedLine, Point<Pixels>)> = Vec::new();

        for (row, line_spans) in spans.iter().enumerate() {
            let index = first + row;
            let range = editor.line_range(index);
            let line_text = &editor.content[range.clone()];
            let (mut shown, mut map) = expand(line_text);
            let pushed = if ghost.is_some() && index > cursor_line {
                LINE_H * ghost_extra as f32
            } else {
                px(0.)
            };
            let y = bounds.top() + PAD_TOP + LINE_H * index as f32 - editor.scroll.y + pushed;

            // Map the highlight spans onto the tab-expanded text.
            let mut runs = Vec::new();
            let mut covered = 0;
            for span in line_spans {
                let (a, b) = (
                    map[span.start.min(line_text.len())],
                    map[span.end.min(line_text.len())],
                );
                if a > covered {
                    runs.push(plain_run(a - covered, &mono, FOREGROUND));
                }
                if b > a {
                    let mut styled = font(MONO);
                    if span.bold {
                        styled.weight = FontWeight::BOLD;
                    }
                    if span.italic {
                        styled.style = FontStyle::Italic;
                    }
                    runs.push(plain_run(b - a, &styled, span.colour));
                }
                covered = covered.max(b);
            }
            if shown.len() > covered {
                runs.push(plain_run(shown.len() - covered, &mono, FOREGROUND));
            }
            if editor
                .marked
                .as_ref()
                .is_some_and(|m| range.contains(&m.start))
            {
                for run in runs.iter_mut() {
                    run.underline = Some(UnderlineStyle {
                        color: Some(rgb(FOREGROUND).into()),
                        thickness: px(1.),
                        wavy: false,
                    });
                }
            }
            if let Some(&(_, severity)) = editor.marks.iter().find(|(line, _)| *line == index) {
                let colour = match severity {
                    Severity::Error => SQUIGGLE_ERROR,
                    Severity::Warning => SQUIGGLE_WARNING,
                };
                let indent = shown.len() - shown.trim_start().len();
                runs = split_run(runs, indent);
                let mut at = 0;
                for run in runs.iter_mut() {
                    if at >= indent {
                        run.underline = Some(UnderlineStyle {
                            color: Some(rgb(colour).into()),
                            thickness: px(1.),
                            wavy: true,
                        });
                    }
                    at += run.len;
                }
            }
            if ghost.is_some() && index == cursor_line {
                let first_part = expand(ghost_parts[0]).0;
                let column = cursor - range.start;
                let at = map[column];
                shown.insert_str(at, &first_part);
                for slot in map.iter_mut().skip(column + 1) {
                    *slot += first_part.len();
                }
                runs = insert_run(runs, at, ghost_run(first_part.len()));
                for (k, part) in ghost_parts.iter().enumerate().skip(1) {
                    let text = expand(part).0;
                    let shaped = window.text_system().shape_line(
                        SharedString::from(text.clone()),
                        FONT_SIZE,
                        &[ghost_run(text.len())],
                        None,
                    );
                    ghost_lines.push((shaped, point(text_left, y + LINE_H * k as f32)));
                }
            }
            let shaped = window.text_system().shape_line(
                SharedString::from(shown.clone()),
                FONT_SIZE,
                &runs,
                None,
            );
            widest = widest.max(shaped.width);
            let x_at = |offset: usize| text_left + shaped.x_for_index(map[offset - range.start]);

            // Current line outline, across the gutter too.
            if index == cursor_line && selected.is_empty() {
                let frame = Bounds::new(
                    point(bounds.left(), y),
                    size(editor.minimap_left(bounds) - bounds.left(), LINE_H),
                );
                boxes.push(gpui::quad(
                    frame,
                    px(0.),
                    gpui::transparent_black(),
                    px(2.),
                    rgb(CURRENT_LINE_BORDER),
                    gpui::BorderStyle::Solid,
                ));
            }

            // Indent guides.
            let guide_columns = guide_columns(editor, index);
            let active = active_guide(editor, cursor_line);
            for level in 0..guide_columns / TAB {
                let x = text_left + char_w * (level * TAB) as f32;
                let colour = if Some((level, true))
                    == active.map(|(l, from, to)| (l, index >= from && index <= to))
                {
                    INDENT_GUIDE_ACTIVE
                } else {
                    INDENT_GUIDE
                };
                under.push(fill(
                    Bounds::new(point(x, y), size(px(1.), LINE_H)),
                    rgb(colour),
                ));
            }

            // Find matches and marked words.
            if let Some(find) = &editor.find {
                for (i, m) in find.matches.iter().enumerate() {
                    if m.end < range.start || m.start > range.end || m.start == m.end {
                        continue;
                    }
                    let from = x_at(m.start.max(range.start));
                    let to = x_at(m.end.min(range.end));
                    let colour = if find.current == Some(i) {
                        rgba(0x515c6a, 1.)
                    } else {
                        rgba(0xea5c00, 0.33)
                    };
                    under.push(
                        fill(
                            Bounds::from_corners(point(from, y), point(to, y + LINE_H)),
                            colour,
                        )
                        .corner_radii(px(3.)),
                    );
                }
            } else if let Some(word) = &marked_text {
                let mut from = 0;
                while let Some(found) = line_text[from..].find(word.as_str()) {
                    let start = from + found;
                    let end = start + word.len();
                    from = end;
                    let bounded = !whole_word
                        || (!line_text[..start].chars().next_back().is_some_and(is_word)
                            && !line_text[end..].chars().next().is_some_and(is_word));
                    let here = range.start + start;
                    if !bounded {
                        continue;
                    }
                    let colour = if whole_word {
                        rgba(0x575757, 0.72)
                    } else {
                        rgba(0xadd6ff, 0.15)
                    };
                    under.push(
                        fill(
                            Bounds::from_corners(
                                point(x_at(here), y),
                                point(x_at(range.start + end), y + LINE_H),
                            ),
                            colour,
                        )
                        .corner_radii(px(3.)),
                    );
                }
            }

            // Other people's selections, then ours.
            for peer in &editor.peers {
                let (a, b) = (peer.anchor.min(peer.head), peer.anchor.max(peer.head));
                if a != b && a <= range.end && b >= range.start {
                    let from = x_at(a.max(range.start));
                    let to = x_at(b.min(range.end)) + if b > range.end { char_w } else { px(0.) };
                    under.push(
                        fill(
                            Bounds::from_corners(point(from, y), point(to, y + LINE_H)),
                            rgba(peer.colour, 0.25),
                        )
                        .corner_radii(px(3.)),
                    );
                }
            }
            if !selected.is_empty() && selected.start <= range.end && selected.end >= range.start {
                let from = x_at(selected.start.max(range.start));
                let to = x_at(selected.end.min(range.end))
                    + if selected.end > range.end {
                        char_w
                    } else {
                        px(0.)
                    };
                if to > from {
                    let colour: Hsla = if focused {
                        rgb(SELECTION).into()
                    } else {
                        rgb(SELECTION_INACTIVE).into()
                    };
                    under.push(
                        fill(
                            Bounds::from_corners(point(from, y), point(to, y + LINE_H)),
                            colour,
                        )
                        .corner_radii(px(3.)),
                    );
                }
            }

            // Bracket match boxes.
            if let Some((a, b)) = bracket_pair {
                for at in [a, b] {
                    if range.contains(&at) {
                        let frame = Bounds::from_corners(
                            point(x_at(at), y),
                            point(x_at(at + 1), y + LINE_H),
                        );
                        over.push(gpui::quad(
                            frame,
                            px(0.),
                            rgba(0x006400, 0.1),
                            px(1.),
                            rgb(0x888888),
                            gpui::BorderStyle::Solid,
                        ));
                    }
                }
            }

            let number = (index + 1).to_string();
            let colour = match editor.marks.iter().find(|(line, _)| *line == index) {
                Some((_, Severity::Error)) => SQUIGGLE_ERROR,
                Some((_, Severity::Warning)) => SQUIGGLE_WARNING,
                None if index == cursor_line => LINE_NUMBER_ACTIVE,
                None => LINE_NUMBER,
            };
            let number_line = window.text_system().shape_line(
                SharedString::from(number.clone()),
                FONT_SIZE,
                &[plain_run(number.len(), &mono, colour)],
                None,
            );
            let number_x = bounds.left() + gutter - px(26.) - number_line.width + char_w;
            numbers.push((number_line, point(number_x, y)));
            lines.push(LineLayout {
                index,
                start: range.start,
                map,
                shaped,
                y,
            });
        }

        let x_of = |offset: usize| -> Option<(Pixels, Pixels)> {
            let line = editor.line_of(offset);
            let layout = lines.iter().find(|layout| layout.index == line)?;
            Some((
                text_left + layout.shaped.x_for_index(layout.map[offset - layout.start]),
                layout.y,
            ))
        };

        let caret = (editor.caret_on && editor.focus.is_focused(window))
            .then(|| x_of(cursor))
            .flatten()
            .map(|(x, y)| fill(Bounds::new(point(x, y), size(px(2.), LINE_H)), rgb(CARET)));

        let mut flags = Vec::new();
        for peer in &editor.peers {
            let Some((x, y)) = x_of(peer.head) else {
                continue;
            };
            over.push(fill(
                Bounds::new(point(x, y), size(px(2.), LINE_H)),
                rgb(peer.colour),
            ));
            let label = window.text_system().shape_line(
                SharedString::from(peer.name.clone()),
                px(11.),
                &[plain_run(peer.name.len(), &font("Geist"), 0x0b0f0e)],
                None,
            );
            let flag_y = if y - px(16.) < bounds.top() {
                y + LINE_H
            } else {
                y - px(16.)
            };
            let back = fill(
                Bounds::new(point(x, flag_y), size(label.width + px(10.), px(16.))),
                rgb(peer.colour),
            )
            .corner_radii(px(3.));
            flags.push((back, label, point(x + px(5.), flag_y)));
        }

        // Minimap: one 1px-wide block per character, 2px per line.
        let mut minimap = Vec::new();
        let mini_left = editor.minimap_left(bounds) + px(6.);
        for (row, line_spans) in mini_spans.iter().enumerate() {
            let index = mini_first + row;
            let range = editor.line_range(index);
            let text = &editor.content[range.clone()];
            let y = bounds.top() + px(MINIMAP_LINE * row as f32);
            let draw = |from: usize, to: usize, colour: u32, out: &mut Vec<PaintQuad>| {
                let segment = &text[from..to];
                let start_column = column_of(text, from);
                let mut column = start_column;
                let mut run_start: Option<usize> = None;
                for ch in segment.chars().chain(std::iter::once(' ')) {
                    let blank = ch.is_whitespace();
                    match (blank, run_start) {
                        (false, None) => run_start = Some(column),
                        (true, Some(begin)) => {
                            let x = mini_left + px(MINIMAP_CHAR * begin as f32);
                            let width = px(MINIMAP_CHAR * (column - begin) as f32);
                            if x < mini_left + MINIMAP_W - px(8.) {
                                out.push(fill(
                                    Bounds::new(
                                        point(x, y),
                                        size(
                                            width.min(mini_left + MINIMAP_W - px(8.) - x),
                                            px(MINIMAP_LINE - 0.4),
                                        ),
                                    ),
                                    rgba(colour, 0.55),
                                ));
                            }
                            run_start = None;
                        }
                        _ => {}
                    }
                    column += if ch == '\t' { TAB - column % TAB } else { 1 };
                }
            };
            let mut covered = 0;
            for span in line_spans {
                if span.start > covered {
                    draw(covered, span.start, FOREGROUND, &mut minimap);
                }
                draw(
                    span.start.min(text.len()),
                    span.end.min(text.len()),
                    span.colour,
                    &mut minimap,
                );
                covered = span.end;
            }
            if text.len() > covered {
                draw(covered, text.len(), FOREGROUND, &mut minimap);
            }
        }
        // Visible area marker in the minimap.
        let viewport_top = bounds.top()
            + px(MINIMAP_LINE)
                * (((editor.scroll.y - PAD_TOP).max(px(0.)) / LINE_H) - mini_first as f32);
        let viewport_h = px(MINIMAP_LINE) * (bounds.size.height / LINE_H);
        let mut chrome = vec![fill(
            Bounds::new(
                point(editor.minimap_left(bounds), viewport_top),
                size(MINIMAP_W, viewport_h),
            ),
            rgba(0x797979, 0.2),
        )];
        // Scrollbar thumb, only when the file doesn't fit.
        if editor.max_scroll_y() > px(0.) {
            let (top, height) = editor.scrollbar_thumb(bounds);
            let colour = if matches!(editor.drag, Drag::Scrollbar(..)) {
                rgba(0xbfbfbf, 0.4)
            } else {
                rgba(0x797979, 0.4)
            };
            chrome.push(fill(
                Bounds::new(
                    point(bounds.right() - SCROLLBAR_W, top),
                    size(SCROLLBAR_W, height),
                ),
                colour,
            ));
        }
        // Cursor position marker on the scrollbar.
        let total = (PAD_TOP * 2. + LINE_H * editor.lines.len() as f32).max(bounds.size.height);
        let caret_y =
            bounds.top() + bounds.size.height * ((PAD_TOP + LINE_H * cursor_line as f32) / total);
        chrome.push(fill(
            Bounds::new(
                point(bounds.right() - SCROLLBAR_W, caret_y),
                size(SCROLLBAR_W, px(2.)),
            ),
            rgba(0xa0a0a0, 0.8),
        ));

        let anchor = editor
            .suggest
            .as_ref()
            .and_then(|list| x_of(list.start))
            .map(|(x, y)| point(x - bounds.left(), y - bounds.top()));
        self.editor.update(cx, |editor, _| {
            editor.widest = widest;
            editor.widget_anchor = anchor;
        });

        Prepainted {
            ghost_lines,
            lines,
            numbers,
            under,
            boxes,
            over,
            caret,
            flags,
            minimap,
            chrome,
            text_mask,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepainted: &mut Prepainted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus, find_focus) = {
            let editor = self.editor.read(cx);
            (editor.focus.clone(), editor.find_focus.clone())
        };
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );
        window.handle_input(
            &find_focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, rgb(BG)));
            for quad in prepainted.boxes.drain(..) {
                window.paint_quad(quad);
            }
            for (number, origin) in &prepainted.numbers {
                let _ = number.paint(*origin, LINE_H, gpui::TextAlign::Left, None, window, cx);
            }
            let mask = prepainted.text_mask;
            window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
                for quad in prepainted.under.drain(..) {
                    window.paint_quad(quad);
                }
                let editor_scroll_x = self.editor.read(cx).scroll.x;
                for layout in &prepainted.lines {
                    let _ = layout.shaped.paint(
                        point(mask.left() - editor_scroll_x, layout.y),
                        LINE_H,
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                for (line, origin) in &prepainted.ghost_lines {
                    let _ = line.paint(*origin, LINE_H, gpui::TextAlign::Left, None, window, cx);
                }
                for quad in prepainted.over.drain(..) {
                    window.paint_quad(quad);
                }
                if let Some(caret) = prepainted.caret.take() {
                    window.paint_quad(caret);
                }
                for (back, label, origin) in prepainted.flags.drain(..) {
                    window.paint_quad(back);
                    let _ = label.paint(origin, px(16.), gpui::TextAlign::Left, None, window, cx);
                }
            });
            for quad in prepainted.minimap.drain(..) {
                window.paint_quad(quad);
            }
            for quad in prepainted.chrome.drain(..) {
                window.paint_quad(quad);
            }
        });
        let lines = std::mem::take(&mut prepainted.lines);
        self.editor
            .update(cx, |editor, _| editor.last_lines = lines);
    }
}

const GHOST: u32 = 0xa9c7bd;

/// Text style for AI suggestions (same grey as the panel).
fn ghost_run(len: usize) -> TextRun {
    let mut colour: Hsla = rgb(GHOST).into();
    colour.a = 0.55;
    TextRun {
        len,
        font: font(MONO),
        color: colour,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Splits the run that byte `at` falls inside, so a run starts there.
fn split_run(runs: Vec<TextRun>, at: usize) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len() + 1);
    let mut position = 0;
    for run in runs {
        let end = position + run.len;
        if at > position && at < end {
            out.push(TextRun {
                len: at - position,
                ..run.clone()
            });
            out.push(TextRun {
                len: end - at,
                ..run
            });
        } else {
            out.push(run);
        }
        position = end;
    }
    out
}

/// Inserts `run` at byte `at`, splitting whichever run it falls in.
fn insert_run(runs: Vec<TextRun>, at: usize, run: TextRun) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut position = 0;
    let mut placed = false;
    for existing in runs {
        let end = position + existing.len;
        if !placed && at >= position && at < end {
            if at > position {
                out.push(TextRun {
                    len: at - position,
                    ..existing.clone()
                });
            }
            out.push(run.clone());
            placed = true;
            out.push(TextRun {
                len: end - at,
                ..existing
            });
        } else {
            out.push(existing);
        }
        position = end;
    }
    if !placed {
        out.push(run);
    }
    out
}

fn plain_run(len: usize, font: &gpui::Font, colour: u32) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color: rgb(colour).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Indent guide width for a line. Blank lines use the smaller indent of their neighbours.
fn guide_columns(editor: &Editor, index: usize) -> usize {
    let text = editor.line_text(index);
    if !text.trim().is_empty() {
        return indent_columns(text);
    }
    let up = (0..index)
        .rev()
        .take(200)
        .map(|i| editor.line_text(i))
        .find(|l| !l.trim().is_empty())
        .map(indent_columns)
        .unwrap_or(0);
    let down = (index + 1..editor.lines.len())
        .take(200)
        .map(|i| editor.line_text(i))
        .find(|l| !l.trim().is_empty())
        .map(indent_columns)
        .unwrap_or(0);
    up.min(down)
}

/// The indent guide to highlight for the cursor's block: (level, first line, last line).
fn active_guide(editor: &Editor, line: usize) -> Option<(usize, usize, usize)> {
    let columns = guide_columns(editor, line);
    if columns < TAB {
        return None;
    }
    let level = columns / TAB - 1;
    let inside = |i: usize| guide_columns(editor, i) > level * TAB;
    let mut from = line;
    while from > 0 && inside(from - 1) && line - from < 2000 {
        from -= 1;
    }
    let mut to = line;
    while to + 1 < editor.lines.len() && inside(to + 1) && to - line < 2000 {
        to += 1;
    }
    Some((level, from, to))
}

/// Finds the bracket next to the cursor and its partner.
fn matching_bracket(editor: &Editor, cursor: usize) -> Option<(usize, usize)> {
    let text = editor.content.as_bytes();
    let candidates = [cursor.checked_sub(1), Some(cursor)];
    for at in candidates.into_iter().flatten() {
        let Some(&c) = text.get(at) else { continue };
        let (open, close, forward) = match c {
            b'(' => (b'(', b')', true),
            b'[' => (b'[', b']', true),
            b'{' => (b'{', b'}', true),
            b')' => (b'(', b')', false),
            b']' => (b'[', b']', false),
            b'}' => (b'{', b'}', false),
            _ => continue,
        };
        let mut depth = 0i32;
        let limit = 20_000;
        if forward {
            for (i, &b) in text.iter().enumerate().skip(at).take(limit) {
                if b == open {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                    if depth == 0 {
                        return Some((at, i));
                    }
                }
            }
        } else {
            for i in (at.saturating_sub(limit)..=at).rev() {
                let b = text[i];
                if b == close {
                    depth += 1;
                } else if b == open {
                    depth -= 1;
                    if depth == 0 {
                        return Some((i, at));
                    }
                }
            }
        }
    }
    None
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let find = self.find.as_ref().map(|find| {
            let count = match (find.current, find.matches.len()) {
                (_, 0) if find.query.is_empty() => "No results".to_owned(),
                (_, 0) => "No results".to_owned(),
                (Some(i), n) => format!("{} of {}", i + 1, n),
                (None, n) => format!("? of {n}"),
            };
            let none = !find.query.is_empty() && find.matches.is_empty();
            let typing = self.find_focus.is_focused(window);
            let button = |id: &'static str, label: &'static str| {
                div()
                    .id(id)
                    .w(px(22.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .text_color(rgb(0xc5c5c5))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0x5a5d5e, 0.5)))
                    .child(label)
            };
            div()
                .absolute()
                .top_0()
                .right(MINIMAP_W + SCROLLBAR_W + px(14.))
                .flex()
                .items_center()
                .gap_1()
                .pl_2()
                .pr_1()
                .py_1()
                .bg(rgb(0x252526))
                .shadow_lg()
                .rounded_b(px(4.))
                .font_family("Geist")
                .text_size(px(13.))
                .child(
                    div()
                        .id("find-input")
                        .track_focus(&self.find_focus)
                        .key_context("EditorFind")
                        .on_action(cx.listener(Self::find_backspace))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| window.focus(&this.find_focus, cx)),
                        )
                        .w(px(200.))
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .bg(rgb(0x3c3c3c))
                        .border_1()
                        .border_color(if none {
                            rgb(0xbe1100)
                        } else if typing {
                            rgb(0x007fd4)
                        } else {
                            rgb(0x3c3c3c)
                        })
                        .text_color(rgb(0xcccccc))
                        .font_family(MONO)
                        .overflow_hidden()
                        .child(if find.query.is_empty() {
                            div().text_color(rgb(0x8c8c8c)).child("Find")
                        } else {
                            div().child(find.query.clone())
                        })
                        .children(typing.then(|| div().w(px(1.)).h(px(15.)).bg(rgb(0xcccccc)))),
                )
                .child(
                    div()
                        .min_w(px(64.))
                        .px_1()
                        .text_color(if none { rgb(0xf48771) } else { rgb(0xcccccc) })
                        .child(count),
                )
                .child(button("find-previous", "↑").on_click(
                    cx.listener(|this, _, window, cx| {
                        this.find_previous(&FindPrevious, window, cx)
                    }),
                ))
                .child(button("find-next", "↓").on_click(
                    cx.listener(|this, _, window, cx| this.find_next(&FindNext, window, cx)),
                ))
                .child(button("find-close", "✕").on_click(
                    cx.listener(|this, _, window, cx| this.close_find(&CloseFind, window, cx)),
                ))
        });

        let list = self
            .suggest
            .as_ref()
            .zip(self.widget_anchor)
            .map(|(list, anchor)| {
                let rows = list.items.len().min(12);
                let first = list
                    .selected
                    .saturating_sub(rows - 1)
                    .min(list.items.len() - rows);
                let height = px(22.) * rows as f32 + px(2.);
                let room = self.last_bounds.map(|b| b.size.height).unwrap_or(px(800.));
                let top = if anchor.y + LINE_H + height > room && anchor.y > height {
                    anchor.y - height
                } else {
                    anchor.y + LINE_H
                };
                let left = (anchor.x - px(4.)).max(self.gutter_width());
                div()
                    .id("suggest")
                    .absolute()
                    .top(top)
                    .left(left)
                    .w(px(360.))
                    .bg(rgb(0x222222))
                    .border_1()
                    .border_color(rgb(0x303030))
                    .rounded(px(3.))
                    .shadow_lg()
                    .font_family(MONO)
                    .text_size(px(13.))
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(list.items.iter().enumerate().skip(first).take(rows).map(
                        |(i, item)| {
                            let picked = i == list.selected;
                            let (icon, detail) = match item.kind {
                                SuggestKind::Keyword => (0xc586c0, "keyword"),
                                SuggestKind::Word => (0x8c8c8c, "word"),
                            };
                            let mut label = div().flex().flex_1().overflow_hidden();
                            let mut run = String::new();
                            let mut run_matched = false;
                            for (n, ch) in item.label.chars().enumerate() {
                                let matched = item.matched.contains(&n);
                                if matched != run_matched && !run.is_empty() {
                                    label = label.child(suggestion_text(
                                        std::mem::take(&mut run),
                                        run_matched,
                                    ));
                                }
                                run_matched = matched;
                                run.push(ch);
                            }
                            if !run.is_empty() {
                                label = label.child(suggestion_text(run, run_matched));
                            }
                            div()
                                .id(("suggest-row", i))
                                .h(px(22.))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .when(picked, |row| row.bg(rgba(0x7cffd4, 0.12)))
                                .when(!picked, |row| {
                                    row.hover(|style| style.bg(rgba(0xffffff, 0.04)))
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(11.))
                                        .rounded(px(2.))
                                        .border_1()
                                        .border_color(rgb(icon)),
                                )
                                .child(label)
                                .children(picked.then(|| {
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(rgb(0x8c8c8c))
                                        .font_family("Geist")
                                        .child(detail)
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.pick_suggestion(i, window, cx);
                                    }),
                                )
                        },
                    ))
            });

        div()
            .id("editor")
            .key_context("Editor")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .cursor(CursorStyle::IBeam)
            .bg(rgb(BG))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::delete_line))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::insert_line_below))
            .on_action(cx.listener(Self::insert_line_above))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::outdent))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::word_left_action))
            .on_action(cx.listener(Self::word_right_action))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::line_start))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::select_line_start))
            .on_action(cx.listener(Self::select_line_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::select_line))
            .on_action(cx.listener(Self::move_line_up))
            .on_action(cx.listener(Self::move_line_down))
            .on_action(cx.listener(Self::copy_line_up))
            .on_action(cx.listener(Self::copy_line_down))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_previous))
            .on_action(cx.listener(Self::close_find))
            .on_action(cx.listener(Self::trigger_suggest))
            .on_action(cx.listener(Self::trigger_ai))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll(cx.listener(Self::scroll))
            .child(EditorElement {
                editor: cx.entity(),
            })
            .children(find)
            .children(list)
    }
}

pub fn key_bindings() -> Vec<gpui::KeyBinding> {
    let c = Some("Editor");
    let f = Some("EditorFind");
    [
        bind("backspace", Backspace, c),
        bind("shift-backspace", Backspace, c),
        bind("delete", Delete, c),
        bind("alt-backspace", DeleteWordLeft, c),
        bind("alt-delete", DeleteWordRight, c),
        bind("cmd-backspace", DeleteToLineStart, c),
        bind("cmd-shift-k", DeleteLine, c),
        bind("enter", Enter, c),
        bind("cmd-enter", InsertLineBelow, c),
        bind("cmd-shift-enter", InsertLineAbove, c),
        bind("tab", Tab, c),
        bind("shift-tab", Outdent, c),
        bind("cmd-]", Indent, c),
        bind("cmd-[", Outdent, c),
        bind("left", Left, c),
        bind("right", Right, c),
        bind("up", Up, c),
        bind("down", Down, c),
        bind("alt-left", WordLeft, c),
        bind("alt-right", WordRight, c),
        bind("pageup", PageUp, c),
        bind("pagedown", PageDown, c),
        bind("shift-left", SelectLeft, c),
        bind("shift-right", SelectRight, c),
        bind("shift-up", SelectUp, c),
        bind("shift-down", SelectDown, c),
        bind("alt-shift-left", SelectWordLeft, c),
        bind("alt-shift-right", SelectWordRight, c),
        bind("home", LineStart, c),
        bind("end", LineEnd, c),
        bind("cmd-left", LineStart, c),
        bind("cmd-right", LineEnd, c),
        bind("shift-home", SelectLineStart, c),
        bind("shift-end", SelectLineEnd, c),
        bind("cmd-shift-left", SelectLineStart, c),
        bind("cmd-shift-right", SelectLineEnd, c),
        bind("cmd-up", DocStart, c),
        bind("cmd-down", DocEnd, c),
        bind("cmd-shift-up", SelectDocStart, c),
        bind("cmd-shift-down", SelectDocEnd, c),
        bind("cmd-a", SelectAll, c),
        bind("cmd-l", SelectLine, c),
        bind("alt-up", MoveLineUp, c),
        bind("alt-down", MoveLineDown, c),
        bind("alt-shift-up", CopyLineUp, c),
        bind("alt-shift-down", CopyLineDown, c),
        bind("cmd-/", ToggleComment, c),
        bind("cmd-c", Copy, c),
        bind("cmd-x", Cut, c),
        bind("cmd-v", Paste, c),
        bind("cmd-z", Undo, c),
        bind("cmd-shift-z", Redo, c),
        bind("cmd-y", Redo, c),
        bind("cmd-f", Find, c),
        bind("cmd-g", FindNext, c),
        bind("cmd-shift-g", FindPrevious, c),
        bind("escape", CloseFind, c),
        bind("enter", FindNext, f),
        bind("shift-enter", FindPrevious, f),
        bind("backspace", FindBackspace, f),
        bind("escape", CloseFind, f),
        bind("ctrl-space", TriggerSuggest, c),
        bind("alt-\\", TriggerAi, c),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn suggestion_text(text: String, matched: bool) -> gpui::Div {
    let piece = div().child(text);
    if matched {
        piece
            .text_color(rgb(0x7cffd4))
            .font_weight(FontWeight::BOLD)
    } else {
        piece.text_color(rgb(0xd4d4d4))
    }
}

/// Translates a Mac shortcut for the current platform: Cmd becomes Ctrl, and Option word moves
/// become Ctrl word moves, as in VS Code on Windows. `None` if there's no equivalent.
pub fn platform_keys(keys: &str) -> Option<String> {
    if cfg!(target_os = "macos") {
        return Some(keys.to_owned());
    }
    let mapped = match keys {
        "alt-left" => "ctrl-left",
        "alt-right" => "ctrl-right",
        "alt-shift-left" => "ctrl-shift-left",
        "alt-shift-right" => "ctrl-shift-right",
        "alt-backspace" => "ctrl-backspace",
        "alt-delete" => "ctrl-delete",
        "cmd-up" => "ctrl-home",
        "cmd-down" => "ctrl-end",
        "cmd-shift-up" => "ctrl-shift-home",
        "cmd-shift-down" => "ctrl-shift-end",
        "cmd-left" | "cmd-right" | "cmd-shift-left" | "cmd-shift-right" | "cmd-backspace"
        | "cmd-shift-z" => return None,
        other => return Some(other.replace("cmd-", "ctrl-")),
    };
    Some(mapped.to_owned())
}

pub fn bind<A: gpui::Action>(
    keys: &str,
    action: A,
    context: Option<&str>,
) -> Option<gpui::KeyBinding> {
    // KeyBinding needs &'static str. These are a few dozen short strings that live for the whole
    // run anyway, so leaking them is fine.
    platform_keys(keys)
        .map(|keys| gpui::KeyBinding::new(Box::leak(keys.into_boxed_str()), action, context))
}
