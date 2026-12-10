//! The server console: Wings' websocket for output and power state, on its own thread like the
//! live socket. Commands go through the panel's HTTP API instead, which checks permissions and
//! logs them the way the panel's console does.

use std::ops::Range;
use std::sync::{LazyLock, mpsc};
use std::time::Duration;

use gpui::{FontWeight, HighlightStyle, rgb};
use regex::Regex;
use serde_json::{Value, json};
use tungstenite::Message as WsMessage;
use tungstenite::client::IntoClientRequest;

use crate::api::{Api, Stats, USER_AGENT};
use crate::live::{set_timeout, would_block};

const RETRY: [u64; 5] = [1, 2, 5, 10, 30];

pub enum Event {
    Connected,
    /// One console line as the server printed it, colour codes and all.
    Line(String),
    /// Wings' power state: `running`, `starting`, `stopping` or `offline`.
    State(String),
    Stats(Stats),
    /// The connection dropped; `reason` is set when it won't come back by itself.
    Closed {
        reason: Option<String>,
    },
}

pub struct Console {
    tx: mpsc::Sender<()>,
}

impl Console {
    pub fn close(&self) {
        let _ = self.tx.send(());
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn connect(api: Api, server: String) -> (Console, async_channel::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let (events, incoming) = async_channel::unbounded();
    std::thread::Builder::new()
        .name(format!("console-{server}"))
        .spawn(move || run(api, server, rx, events))
        .expect("spawn the console thread");
    (Console { tx }, incoming)
}

fn run(api: Api, server: String, stop: mpsc::Receiver<()>, events: async_channel::Sender<Event>) {
    let mut attempt = 0usize;
    loop {
        let reason = match session(&api, &server, &stop, &events) {
            Ok(None) => return,
            Ok(Some(reason)) => reason,
            Err(_) => None,
        };
        let fatal = reason.is_some();
        if events.send_blocking(Event::Closed { reason }).is_err() || fatal {
            return;
        }
        let wait = RETRY[attempt.min(RETRY.len() - 1)];
        attempt += 1;
        match stop.recv_timeout(Duration::from_secs(wait)) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// `Ok(None)`: closed on purpose. `Ok(Some(reason))`: refused for good. `Err`: dropped, retry.
fn session(
    api: &Api,
    server: &str,
    stop: &mpsc::Receiver<()>,
    events: &async_channel::Sender<Event>,
) -> anyhow::Result<Option<Option<String>>> {
    let (token, url) = match api.console_socket(server) {
        Ok(found) => found,
        Err(error) if error.to_string().contains("can't do that") => {
            return Ok(Some(Some("You can't watch this server's console.".into())));
        }
        Err(error) => return Err(error),
    };
    let mut request = url.into_client_request()?;
    let headers = request.headers_mut();
    headers.insert("User-Agent", USER_AGENT.parse()?);
    // Wings only takes sockets from the panel's own origin.
    headers.insert("Origin", api.origin().parse()?);
    let (mut socket, _) = tungstenite::connect(request)?;
    set_timeout(&socket);
    let send = |socket: &mut tungstenite::WebSocket<_>, event: &str, args: Value| {
        socket.send(WsMessage::text(
            json!({ "event": event, "args": args }).to_string(),
        ))
    };
    send(&mut socket, "auth", json!([token]))?;

    loop {
        match stop.try_recv() {
            Ok(()) | Err(mpsc::TryRecvError::Disconnected) => {
                let _ = socket.close(None);
                let _ = socket.flush();
                return Ok(None);
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let message = match socket.read() {
            Ok(WsMessage::Text(text)) => text,
            Ok(WsMessage::Close(_)) => anyhow::bail!("closed"),
            Ok(_) => continue,
            Err(tungstenite::Error::Io(error)) if would_block(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let Ok(value) = serde_json::from_str::<Value>(message.as_str()) else {
            continue;
        };
        let first = || value["args"][0].as_str().unwrap_or_default().to_owned();
        match value["event"].as_str().unwrap_or_default() {
            "auth success" => {
                events.send_blocking(Event::Connected)?;
                send(&mut socket, "send logs", json!([null]))?;
            }
            "console output" | "install output" | "daemon message" => {
                for line in first().split('\n') {
                    events.send_blocking(Event::Line(line.to_owned()))?;
                }
            }
            "status" => events.send_blocking(Event::State(first()))?,
            "stats" => {
                if let Ok(stats) = serde_json::from_str::<Value>(&first()) {
                    events.send_blocking(Event::Stats(Stats::from_json(&stats)))?;
                }
            }
            "token expiring" => {
                if let Ok((token, _)) = api.console_socket(server) {
                    send(&mut socket, "auth", json!([token]))?;
                }
            }
            "token expired" => anyhow::bail!("token expired"),
            "jwt error" => {
                let reason = first();
                if reason.contains("permission") {
                    return Ok(Some(Some("You can't watch this server's console.".into())));
                }
                anyhow::bail!("jwt error: {reason}");
            }
            _ => {}
        }
    }
}

/// Minecraft's sixteen colours in ANSI order, with the darkest few lifted so they read on the
/// console's dark background, as the panel's console does.
const PALETTE: [u32; 16] = [
    0x808080, 0xd04848, 0x2ec02e, 0xffaa00, 0x5a6cff, 0xc04cc0, 0x22b8b8, 0xaaaaaa, 0x555555,
    0xff5555, 0x55ff55, 0xffff55, 0x5555ff, 0xff55ff, 0x55ffff, 0xffffff,
];

fn xterm_256(n: u32) -> u32 {
    match n {
        0..=15 => PALETTE[n as usize],
        16..=231 => {
            let n = n - 16;
            let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            (level(n / 36) << 16) | (level(n / 6 % 6) << 8) | level(n % 6)
        }
        _ => {
            let grey = 8 + (n.min(255) - 232) * 10;
            (grey << 16) | (grey << 8) | grey
        }
    }
}

/// A console line as plain text plus colour and weight ranges, from its SGR codes. Other escape
/// sequences are dropped.
pub fn styled(raw: &str) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    static ESCAPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[([0-9;?]*)([A-Za-z])|\x1b[=>]|\r").expect("valid"));
    let mut text = String::with_capacity(raw.len());
    let mut runs = Vec::new();
    let mut colour: Option<u32> = None;
    let mut bold = false;
    let mut last = 0;
    let mut push = |text: &mut String, piece: &str, colour: Option<u32>, bold: bool| {
        if piece.is_empty() {
            return;
        }
        let start = text.len();
        text.push_str(piece);
        if colour.is_some() || bold {
            runs.push((
                start..text.len(),
                HighlightStyle {
                    color: colour.map(|c| rgb(c).into()),
                    font_weight: bold.then_some(FontWeight::BOLD),
                    ..Default::default()
                },
            ));
        }
    };
    for capture in ESCAPE.captures_iter(raw) {
        let whole = capture.get(0).expect("match");
        push(&mut text, &raw[last..whole.start()], colour, bold);
        last = whole.end();
        if capture.get(2).map(|m| m.as_str()) != Some("m") {
            continue;
        }
        let codes: Vec<u32> = capture[1]
            .split(';')
            .map(|code| code.parse().unwrap_or(0))
            .collect();
        let mut i = 0;
        while i < codes.len() {
            match codes[i] {
                0 => (colour, bold) = (None, false),
                1 => bold = true,
                22 => bold = false,
                39 => colour = None,
                code @ 30..=37 => colour = Some(PALETTE[(code - 30) as usize]),
                code @ 90..=97 => colour = Some(PALETTE[(code - 90 + 8) as usize]),
                38 if codes.get(i + 1) == Some(&2) && i + 4 < codes.len() => {
                    colour = Some((codes[i + 2] << 16) | (codes[i + 3] << 8) | codes[i + 4]);
                    i += 4;
                }
                38 if codes.get(i + 1) == Some(&5) && i + 2 < codes.len() => {
                    colour = Some(xterm_256(codes[i + 2]));
                    i += 2;
                }
                _ => {}
            }
            i += 1;
        }
    }
    push(&mut text, &raw[last..], colour, bold);
    (text, runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_colours_and_drops_other_escapes() {
        let (text, runs) =
            styled("\x1b[38;2;255;85;85mLine 3:\x1b[0m plain \x1b[1;33mgold\x1b[0m\x1b[K\r");
        assert_eq!(text, "Line 3: plain gold");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].0, 0..7);
        assert_eq!(runs[0].1.color, Some(rgb(0xff5555).into()));
        assert_eq!(&text[runs[1].0.clone()], "gold");
        assert_eq!(runs[1].1.font_weight, Some(FontWeight::BOLD));
    }
}
