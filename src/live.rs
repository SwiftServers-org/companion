//! Client for the panel's live editing socket.
//!
//! There's one socket per server, on its own thread. Text frames are JSON control messages with a
//! `t` tag; binary frames are a varuint document number followed by a y-protocols message. Each
//! open file is a `LiveDoc`, a yrs document whose `content` text is the file with `\n` line
//! endings (offsets in UTF-16, like the browser).

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message as WsMessage, WebSocket};
use yrs::sync::{Awareness, Message, SyncMessage};
use yrs::undo::Options as UndoOptions;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Assoc, Doc, GetString, IndexedSequence, OffsetKind, Options, Origin, ReadTxn, StateVector,
    StickyIndex, Text, TextRef, Transact, UndoManager, Update,
};

use crate::api::{Api, USER_AGENT};

const TOKEN_REFRESH: Duration = Duration::from_secs(8 * 60);
const RETRY: [u64; 5] = [1, 2, 5, 10, 30];

pub enum Incoming {
    /// Connected and authenticated; the server's `hello` comes next.
    Open,
    Text(Value),
    Binary(u32, Vec<u8>),
    /// The socket dropped; `denied` means the server refused us and we won't retry.
    Closed {
        denied: bool,
    },
}

pub enum Outgoing {
    Text(String),
    Binary(u32, Vec<u8>),
    Close,
}

#[derive(Clone)]
pub struct Socket {
    tx: mpsc::Sender<Outgoing>,
}

impl Socket {
    #[cfg(feature = "demo")]
    pub fn detached() -> Socket {
        let (tx, rx) = mpsc::channel();
        std::mem::forget(rx);
        Socket { tx }
    }

    pub fn send(&self, message: Value) {
        let _ = self.tx.send(Outgoing::Text(message.to_string()));
    }

    pub fn send_binary(&self, doc: u32, message: Vec<u8>) {
        let _ = self.tx.send(Outgoing::Binary(doc, message));
    }

    pub fn close(&self) {
        let _ = self.tx.send(Outgoing::Close);
    }
}

/// Starts the socket's thread; it reconnects by itself until `close` or a refusal.
pub fn connect(api: Api, server: String) -> (Socket, async_channel::Receiver<Incoming>) {
    let (tx, rx) = mpsc::channel();
    let (events, incoming) = async_channel::unbounded();
    std::thread::Builder::new()
        .name(format!("live-{server}"))
        .spawn(move || run(api, server, rx, events))
        .expect("spawn the live socket thread");
    (Socket { tx }, incoming)
}

fn run(
    api: Api,
    server: String,
    outgoing: mpsc::Receiver<Outgoing>,
    events: async_channel::Sender<Incoming>,
) {
    let mut attempt = 0usize;
    loop {
        // Whatever was queued belonged to the old connection. The UI resends what it needs after `hello`.
        while let Ok(message) = outgoing.try_recv() {
            if matches!(message, Outgoing::Close) {
                return;
            }
        }
        let result = session(&api, &server, &outgoing, &events);
        let denied = match result {
            Ok(Ended::Closed) => return,
            Ok(Ended::Dropped { denied }) => denied,
            Err(_) => false,
        };
        if events.send_blocking(Incoming::Closed { denied }).is_err() || denied {
            return;
        }
        let wait = RETRY[attempt.min(RETRY.len() - 1)];
        attempt += 1;
        let until = Instant::now() + Duration::from_secs(wait);
        while Instant::now() < until {
            match outgoing.recv_timeout(Duration::from_millis(200)) {
                Ok(Outgoing::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                _ => {}
            }
        }
    }
}

enum Ended {
    Closed,
    Dropped { denied: bool },
}

pub(crate) fn set_timeout(socket: &WebSocket<MaybeTlsStream<TcpStream>>) {
    let stream: Option<&TcpStream> = match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => Some(stream),
        MaybeTlsStream::NativeTls(stream) => Some(stream.get_ref()),
        _ => None,
    };
    if let Some(stream) = stream {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(30)));
        let _ = stream.set_nodelay(true);
    }
}

fn session(
    api: &Api,
    server: &str,
    outgoing: &mpsc::Receiver<Outgoing>,
    events: &async_channel::Sender<Incoming>,
) -> anyhow::Result<Ended> {
    let token = api.socket_token(server)?;
    let mut request = api.live_url(server).into_client_request()?;
    request
        .headers_mut()
        .insert("User-Agent", USER_AGENT.parse().unwrap());
    let (mut socket, _) = tungstenite::connect(request)?;
    set_timeout(&socket);
    socket.send(WsMessage::text(
        json!({ "t": "auth", "token": token }).to_string(),
    ))?;
    events.send_blocking(Incoming::Open)?;
    let mut refreshed = Instant::now();

    loop {
        loop {
            match outgoing.try_recv() {
                Ok(Outgoing::Text(text)) => socket.write(WsMessage::text(text))?,
                Ok(Outgoing::Binary(doc, bytes)) => {
                    socket.write(WsMessage::binary(framed(doc, &bytes)))?
                }
                Ok(Outgoing::Close) | Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    let _ = socket.flush();
                    return Ok(Ended::Closed);
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        match socket.flush() {
            Ok(()) => {}
            Err(tungstenite::Error::Io(error)) if would_block(&error) => {}
            Err(error) => return Err(error.into()),
        }
        if refreshed.elapsed() > TOKEN_REFRESH {
            refreshed = Instant::now();
            if let Ok(token) = api.socket_token(server) {
                socket.write(WsMessage::text(
                    json!({ "t": "auth", "token": token }).to_string(),
                ))?;
            }
        }
        match socket.read() {
            Ok(WsMessage::Text(text)) => {
                if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
                    events.send_blocking(Incoming::Text(value))?;
                }
            }
            Ok(WsMessage::Binary(bytes)) => {
                if let Some((doc, message)) = unframe(&bytes) {
                    events.send_blocking(Incoming::Binary(doc, message.to_vec()))?;
                }
            }
            Ok(WsMessage::Close(frame)) => {
                // 4003: the server decided we have no access to this server's files.
                let code = frame.map_or(CloseCode::Normal, |frame| frame.code);
                return Ok(Ended::Dropped {
                    denied: u16::from(code) == 4003,
                });
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error)) if would_block(&error) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return Ok(Ended::Dropped { denied: false });
            }
            Err(error) => return Err(error.into()),
        }
    }
}

pub(crate) fn would_block(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// `doc` as a lib0 varuint, then the message.
fn framed(doc: u32, message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + 5);
    let mut value = doc;
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
    out.extend_from_slice(message);
    out
}

fn unframe(data: &[u8]) -> Option<(u32, &[u8])> {
    let mut value: u32 = 0;
    for (i, byte) in data.iter().enumerate().take(5) {
        value |= u32::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value, &data[i + 1..]));
        }
    }
    None
}

// People and file state, as the server sends them

#[derive(Clone, Debug, Deserialize)]
pub struct Person {
    pub conn: String,
    pub who: String,
    pub name: String,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub colour: u8,
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Saved {
    pub name: String,
    pub at: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Outside {
    pub conflict: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DocStatus {
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub missing: bool,
    #[serde(default)]
    pub eol: Option<String>,
    #[serde(default)]
    pub saved: Option<Saved>,
    #[serde(default)]
    pub outside: Option<Outside>,
}

/// Cursor colours, indexed by the number the server assigns (same palette as the browser).
pub const COLOURS: [u32; 8] = [
    0x5ee6b5, 0x6cb8ff, 0xb79cff, 0xff8f7a, 0xf5c56b, 0xff8cc6, 0x4fd1d9, 0xb5e36c,
];

pub fn normalize_path(path: &str) -> String {
    let parts: Vec<&str> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    format!("/{}", parts.join("/"))
}

// One shared file

const LOCAL: &str = "companion-local";
const REMOTE: &str = "companion-remote";

/// Someone else's caret and selection, as UTF-16 offsets into the text.
pub struct PeerCursor {
    pub conn: Option<String>,
    pub anchor: u32,
    pub head: u32,
}

pub struct LiveDoc {
    pub number: u32,
    pub path: String,
    awareness: Awareness,
    text: TextRef,
    undo: UndoManager,
    pub epoch: Option<String>,
    pub eol: String,
    pub can_edit: bool,
    pub live: bool,
    pub status: DocStatus,
    pub error: Option<String>,
}

impl LiveDoc {
    #[cfg(feature = "demo")]
    pub fn demo(number: u32, path: &str, text: &str) -> LiveDoc {
        let mut doc = LiveDoc::new(number, path.to_owned());
        doc.live = true;
        doc.can_edit = true;
        doc.edit(0, 0, text);
        doc
    }

    pub fn new(number: u32, path: String) -> LiveDoc {
        let doc = Doc::with_options(Options {
            offset_kind: OffsetKind::Utf16,
            ..Options::default()
        });
        let text = doc.get_or_insert_text("content");
        let mut undo_options = UndoOptions {
            capture_timeout_millis: 600,
            ..UndoOptions::default()
        };
        undo_options.tracked_origins.insert(Origin::from(LOCAL));
        let mut undo = UndoManager::with_options(undo_options);
        undo.expand_scope(&doc, &text);
        let mut awareness = Awareness::new(doc);
        awareness.set_local_state_raw(r#"{"cursor":null}"#);
        LiveDoc {
            number,
            path,
            awareness,
            text,
            undo,
            epoch: None,
            eol: "lf".into(),
            can_edit: false,
            live: false,
            status: DocStatus::default(),
            error: None,
        }
    }

    fn doc(&self) -> &Doc {
        self.awareness.doc()
    }

    pub fn content(&self) -> String {
        self.text.get_string(&self.doc().transact())
    }

    /// Our side of the initial sync: the state vector and our cursor.
    pub fn hello_messages(&self) -> Vec<Vec<u8>> {
        let state = self.doc().transact().state_vector();
        let mut out = vec![Message::Sync(SyncMessage::SyncStep1(state)).encode_v1()];
        out.extend(self.awareness_message());
        out
    }

    fn awareness_message(&self) -> Option<Vec<u8>> {
        let update = self
            .awareness
            .update_with_clients([self.awareness.client_id()])
            .ok()?;
        Some(Message::Awareness(update).encode_v1())
    }

    /// Handles one message from the server. Returns replies to send and whether the text changed.
    pub fn handle(&mut self, data: &[u8]) -> (Vec<Vec<u8>>, bool) {
        let mut replies = Vec::new();
        let mut changed = false;
        let Ok(message) = Message::decode_v1(data) else {
            return (replies, false);
        };
        match message {
            Message::Sync(SyncMessage::SyncStep1(state)) => {
                let update = self.doc().transact().encode_state_as_update_v1(&state);
                replies.push(Message::Sync(SyncMessage::SyncStep2(update)).encode_v1());
            }
            Message::Sync(SyncMessage::SyncStep2(update))
            | Message::Sync(SyncMessage::Update(update)) => {
                let step2 = matches!(message_kind(data), Some(1));
                if let Ok(update) = Update::decode_v1(&update) {
                    let mut txn = self.doc().transact_mut_with(REMOTE);
                    let _ = txn.apply_update(update);
                    changed = true;
                }
                if step2 {
                    self.live = true;
                }
            }
            Message::Awareness(update) => {
                let _ = self.awareness.apply_update(update);
            }
            Message::AwarenessQuery => replies.extend(self.awareness_message()),
            _ => {}
        }
        (replies, changed)
    }

    /// Replaces UTF-16 range `start..end` with `insert`; returns the update to send.
    pub fn edit(&mut self, start: u32, end: u32, insert: &str) -> Option<Vec<u8>> {
        let before = self.doc().transact().state_vector();
        {
            let mut txn = self.doc().transact_mut_with(LOCAL);
            if end > start {
                self.text.remove_range(&mut txn, start, end - start);
            }
            if !insert.is_empty() {
                self.text.insert(&mut txn, start, insert);
            }
        }
        self.update_since(&before)
    }

    fn update_since(&self, before: &StateVector) -> Option<Vec<u8>> {
        let update = self.doc().transact().encode_state_as_update_v1(before);
        // An empty update is two zero bytes (no structs, no deletions).
        (update.len() > 2).then(|| Message::Sync(SyncMessage::Update(update)).encode_v1())
    }

    pub fn undo(&mut self) -> Option<Vec<u8>> {
        let before = self.doc().transact().state_vector();
        self.undo
            .undo_blocking()
            .then(|| self.update_since(&before))
            .flatten()
    }

    pub fn redo(&mut self) -> Option<Vec<u8>> {
        let before = self.doc().transact().state_vector();
        self.undo
            .redo_blocking()
            .then(|| self.update_since(&before))
            .flatten()
    }

    /// A position that stays put relative to the text while others edit.
    pub fn sticky(&self, index: u32) -> Option<StickyIndex> {
        self.text
            .sticky_index(&self.doc().transact(), index, Assoc::After)
    }

    pub fn resolve(&self, index: &StickyIndex) -> Option<u32> {
        index
            .get_offset(&self.doc().transact())
            .map(|offset| offset.index)
    }

    /// Sets our cursor in the awareness state (same JSON shape as the browser) and returns the update.
    pub fn set_cursor(&mut self, anchor: u32, head: u32) -> Option<Vec<u8>> {
        let (anchor, head) = (self.sticky(anchor)?, self.sticky(head)?);
        let state = json!({ "cursor": { "anchor": anchor, "head": head } });
        self.awareness.set_local_state_raw(state.to_string());
        self.awareness_message()
    }

    pub fn peers(&self) -> Vec<PeerCursor> {
        let own = self.awareness.client_id();
        let mut out = Vec::new();
        for (client, state) in self.awareness.iter() {
            if client == own {
                continue;
            }
            let Some(data) = state.data else { continue };
            let Ok(value) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            let cursor = &value["cursor"];
            let (Ok(anchor), Ok(head)) = (
                serde_json::from_value::<StickyIndex>(cursor["anchor"].clone()),
                serde_json::from_value::<StickyIndex>(cursor["head"].clone()),
            ) else {
                continue;
            };
            let (Some(anchor), Some(head)) = (self.resolve(&anchor), self.resolve(&head)) else {
                continue;
            };
            out.push(PeerCursor {
                conn: value["conn"].as_str().map(str::to_owned),
                anchor,
                head,
            });
        }
        out
    }

    /// The server started over with a fresh copy of the file, so we do too.
    pub fn reset(&mut self) {
        let mut fresh = LiveDoc::new(self.number, self.path.clone());
        fresh.eol = self.eol.clone();
        fresh.can_edit = self.can_edit;
        *self = fresh;
    }
}

/// The sync message's kind (0 step 1, 1 step 2, 2 update), when it is a sync message.
fn message_kind(data: &[u8]) -> Option<u8> {
    (data.first() == Some(&0))
        .then(|| data.get(1).copied())
        .flatten()
}
