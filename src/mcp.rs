//! An MCP server, so an AI app can use your servers, files and console.
//!
//! There are two ways in. `swift-companion --mcp` speaks JSON-RPC over stdio, one message per line,
//! for a client that starts the app itself. The settings menu's MCP switch serves the same thing on
//! 127.0.0.1 for a client that connects over HTTP.
//!
//! Everything the tools do goes through `api`, `live` and `console`, so the panel checks
//! permissions, keeps file history and logs it as it does for the window.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::api::{Api, Power};
use crate::config;
use crate::console::{self, Event};
use crate::live::{self, Incoming, LiveDoc};

/// What we answer with when the client doesn't name a version.
const PROTOCOL: &str = "2025-06-18";

/// The port the settings menu's MCP server listens on, on this computer only.
pub const PORT: u16 = 8790;

/// How long a file may take to arrive over the live socket.
const FILE_TIMEOUT: Duration = Duration::from_secs(20);

pub fn run() -> ! {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Some(reply) = answer(&line) else { continue };
        if writeln!(stdout, "{reply}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
    std::process::exit(0)
}

/// The MCP server the settings menu turns on. Dropping it stops the listener.
pub struct Local {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl Local {
    /// The address an AI app's settings take.
    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Listens on 127.0.0.1 and answers JSON-RPC posted to it, until the `Local` is dropped.
pub fn start() -> std::io::Result<Local> {
    let listener = TcpListener::bind(("127.0.0.1", PORT))?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::Builder::new()
        .name("mcp-http".into())
        .spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        std::thread::spawn(move || connection(stream));
                    }
                    // No one is knocking yet; look again shortly.
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        })?;
    Ok(Local { addr, stop })
}

/// One HTTP request: the JSON-RPC body, then the answer.
fn connection(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok(read) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read);
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        match reader.read_line(&mut header) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = header.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    if !request.starts_with("POST ") {
        send(&mut stream, 405, "Only POST belongs here.");
        return;
    }
    if length > 4 * 1024 * 1024 {
        send(&mut stream, 413, "That request is too big.");
        return;
    }
    let mut body = vec![0u8; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    match answer(&String::from_utf8_lossy(&body)) {
        Some(reply) => send(&mut stream, 200, &reply),
        // A notification: taken, with nothing to say back.
        None => send(&mut stream, 202, ""),
    }
}

fn send(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

/// One request's answer as a JSON-RPC line. `None` when the message is a notification.
pub fn answer(line: &str) -> Option<String> {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return Some(error(Value::Null, -32700, "That isn't JSON."));
    };
    // Notifications, such as notifications/initialized, want no answer.
    let id = request.get("id")?.clone();
    let method = request["method"].as_str().unwrap_or_default();
    Some(match method {
        "initialize" => result(id, initialised(&request["params"])),
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({ "tools": tools() })),
        "tools/call" => call(id, &request["params"]),
        _ => error(id, -32601, &format!("There's no {method} method.")),
    })
}

/// What an AI app gets at `initialize`, and what the guide tool returns. Clients that show
/// instructions pass this straight to the model.
const GUIDE: &str = "\
SwiftServers Companion is the user's desktop editor for their Minecraft servers. These tools use the same account and the same panel permissions as the app, so an action can be refused.

How to work:
1. Call list_servers first. Each server has an id and a name; give either one as the `server` argument.
2. Call list_files to see one folder, then read_file for the file's text. Paths always start with `/` and are relative to the server's root, for example `/plugins/Skript/scripts/kits.sk`. `/` alone is the root.
3. To change a file, read it first, then call write_file with the whole new text. write_file replaces everything in the file.
4. To run something on the server, call send_console_command with no leading slash, then read_console with 8 or more seconds to see the answer. For a Skript script, save it with write_file, then send `sk reload <name>.sk`.
5. server_status gives the state and live usage. power starts, restarts, stops or kills the server.

What to watch:
- Deleted files go to the panel's recycle bin, which keeps them for a day.
- Ask the user before you delete, stop, restart or force stop anything.
- Live files over 1 MB and binary files cannot be read.
- If a call fails with a permission message, the user's account cannot do that; say so instead of trying another way.";

fn initialised(params: &Value) -> Value {
    let version = params["protocolVersion"].as_str().unwrap_or(PROTOCOL);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": "swift-companion",
            "title": "SwiftServers Companion",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": GUIDE,
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "usage_guide",
            "title": "How to use these tools",
            "description": "Returns a short guide: which tools to call in which order, how paths look, and what to watch out for. Call it when you are not sure where to start.",
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        },
        {
            "name": "list_servers",
            "title": "List servers",
            "description": "Start here. Lists the servers on the signed-in account, with each one's id and name. Every other tool takes one of these ids or names as `server`.",
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        },
        {
            "name": "list_files",
            "title": "List files",
            "description": "Lists the files and folders in one directory, folders first, with each one's size in bytes. Use this before read_file when you don't know the exact path. `/` alone lists the server's root.",
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "path": { "type": "string", "description": "The directory, such as /plugins/Skript/scripts. Defaults to the root." },
                },
                "required": ["server"],
                "additionalProperties": false,
            },
        },
        {
            "name": "read_file",
            "title": "Read file",
            "description": "Returns the whole text of one file. Read a file before you change it. Files over 1 MB and binary files can't be read.",
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "path": { "type": "string", "description": "The file's full path from the server's root, such as /server.properties." },
                },
                "required": ["server", "path"],
                "additionalProperties": false,
            },
        },
        {
            "name": "write_file",
            "title": "Write file",
            "description": "Replaces the whole file with `content`, and makes the file if it isn't there. This is how you save an edit: read_file, change the text, then write_file with the full new text. Saving goes through the panel, so file history and the activity log stay right.",
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "path": { "type": "string", "description": "The file's full path from the server's root, such as /plugins/Skript/scripts/kits.sk." },
                    "content": { "type": "string", "description": "The file's new text, all of it. Line endings should be \\n." },
                },
                "required": ["server", "path", "content"],
                "additionalProperties": false,
            },
        },
        {
            "name": "rename_file",
            "title": "Rename or move",
            "description": "Renames or moves one file or folder. `name` is the new name in the same folder; put slashes in it to move the item, such as archives/old.yml.",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "path": { "type": "string", "description": "The file or folder's full path." },
                    "name": { "type": "string", "description": "The new name, or a path with slashes to move the item." },
                },
                "required": ["server", "path", "name"],
                "additionalProperties": false,
            },
        },
        {
            "name": "create_folder",
            "title": "Create folder",
            "description": "Makes one folder, such as /plugins/Skript/data.",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "path": { "type": "string", "description": "The new folder's full path." },
                },
                "required": ["server", "path"],
                "additionalProperties": false,
            },
        },
        {
            "name": "delete_file",
            "title": "Delete file",
            "description": "Deletes one file or folder. It goes to the panel's recycle bin, which keeps it for a day, so it can be brought back. Ask the user before you use this.",
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "path": { "type": "string", "description": "The file or folder's full path." },
                },
                "required": ["server", "path"],
                "additionalProperties": false,
            },
        },
        {
            "name": "send_console_command",
            "title": "Send console command",
            "description": "Types one command on the server's console, as if the user typed it, and returns as soon as it's sent. Give the command without a leading slash, such as `say hello` or `sk reload kits.sk`. Call read_console next to see the answer.",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "command": { "type": "string", "description": "One command, without a leading slash." },
                },
                "required": ["server", "command"],
                "additionalProperties": false,
            },
        },
        {
            "name": "read_console",
            "title": "Read console",
            "description": "Watches the console for `seconds` (default 5) and returns what the server printed, colour codes removed, with the server's state. Wings sends the recent history first, so lines from before you connected are included too. Use 8 or more seconds after a slow command such as `sk reload`.",
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "seconds": { "type": "number", "description": "How long to watch, 1 to 60. Defaults to 5." },
                },
                "required": ["server"],
                "additionalProperties": false,
            },
        },
        {
            "name": "server_status",
            "title": "Server status",
            "description": "The server's state (running, starting, stopping or offline), uptime, and live CPU, memory, disk and network use. Cheaper than read_console when you only need the state.",
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": { "server": { "type": "string", "description": "The server's id or name, from list_servers." } },
                "required": ["server"],
                "additionalProperties": false,
            },
        },
        {
            "name": "power",
            "title": "Start, restart, stop or kill",
            "description": "Asks the server to start, restart, stop or kill (Force stop). A start may wait in the panel's startup queue, and the answer says the place in it. Check server_status first, and ask the user before you stop or restart.",
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": { "type": "string", "description": "The server's id or name, from list_servers." },
                    "action": { "type": "string", "enum": ["start", "restart", "stop", "kill"], "description": "What to do; kill is Force stop." },
                },
                "required": ["server", "action"],
                "additionalProperties": false,
            },
        },
    ])
}

fn call(id: Value, params: &Value) -> String {
    let name = params["name"].as_str().unwrap_or_default();
    let args = &params["arguments"];
    let outcome = match name {
        "usage_guide" => Ok(GUIDE.to_owned()),
        "list_servers" => list_servers(),
        "list_files" => list_files(args),
        "read_file" => read_file(args),
        "write_file" => write_file(args),
        "rename_file" => rename_file(args),
        "create_folder" => create_folder(args),
        "delete_file" => delete_file(args),
        "send_console_command" => send_console_command(args),
        "read_console" => read_console(args),
        "server_status" => server_status(args),
        "power" => power(args),
        _ => return error(id, -32602, &format!("There's no {name} tool.")),
    };
    let body = match outcome {
        Ok(text) => json!({ "content": [{ "type": "text", "text": text }] }),
        Err(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": true }),
    };
    result(id, body)
}

fn result(id: Value, body: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": body }).to_string()
}

fn error(id: Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

// What the tools do

/// The panel and key the app saved. The same settings the window uses.
fn api() -> Result<Api, String> {
    let saved = config::load()
        .ok_or("SwiftServers Companion has no settings yet. Sign in to the app first.")?;
    if saved.api_key.trim().is_empty() {
        return Err("SwiftServers Companion isn't signed in. Sign in to the app first.".into());
    }
    let base = if saved.panel_url.trim().is_empty() {
        config::DEFAULT_PANEL
    } else {
        saved.panel_url.as_str()
    };
    Ok(Api::new(base, &saved.api_key))
}

fn text(args: &Value, name: &str) -> Result<String, String> {
    args[name]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("This tool needs \"{name}\"."))
}

/// The server's id, from its id or its name as the panel shows it.
fn server(api: &Api, wanted: &str) -> Result<String, String> {
    let list = api.servers().map_err(|error| error.to_string())?;
    list.iter()
        .find(|server| {
            server.identifier.eq_ignore_ascii_case(wanted)
                || server.name.eq_ignore_ascii_case(wanted)
        })
        .map(|server| server.identifier.clone())
        .ok_or_else(|| {
            format!(
                "No server here is called {wanted}. list_servers shows the servers on this account."
            )
        })
}

fn path(args: &Value) -> Result<String, String> {
    Ok(live::normalize_path(&text(args, "path")?))
}

fn parent(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(index) => path[..index].to_owned(),
    }
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn list_servers() -> Result<String, String> {
    let list = api()?.servers().map_err(|error| error.to_string())?;
    if list.is_empty() {
        return Ok("There are no servers on this account.".into());
    }
    Ok(list
        .iter()
        .map(|server| {
            format!(
                "{}\t{}\t{} MiB memory",
                server.identifier, server.name, server.memory_mb
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

fn list_files(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let directory = live::normalize_path(args["path"].as_str().unwrap_or("/"));
    let entries = api
        .files(&server, &directory)
        .map_err(|error| error.to_string())?;
    if entries.is_empty() {
        return Ok(format!("{directory} is empty."));
    }
    let mut out = format!("{}\n", directory);
    for entry in entries {
        let kind = if entry.is_file { "file" } else { "folder" };
        out.push_str(&format!("{kind}\t{}\t{}\n", entry.size, entry.name));
    }
    Ok(out)
}

fn read_file(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    read_live(&api, &server, &path(args)?)
}

/// Reads a file the way the editor does: join the live socket, open it, and take the copy the
/// panel sends. That's the only way in, since the panel serves file text over the socket.
fn read_live(api: &Api, server: &str, path: &str) -> Result<String, String> {
    let (socket, incoming) = live::connect(api.clone(), server.to_owned());
    let mut doc = LiveDoc::new(0, path.to_owned());
    let deadline = Instant::now() + FILE_TIMEOUT;
    let outcome = loop {
        if Instant::now() > deadline {
            break Err("The panel didn't send the file in time.".to_owned());
        }
        match incoming.try_recv() {
            // The socket drops whatever was queued before it connects, so ask for the file once
            // it's up, and again after a reconnect.
            Ok(Incoming::Open) => {
                socket.send(json!({ "t": "open", "doc": 0, "path": path }));
            }
            Ok(Incoming::Text(message)) => match message["t"].as_str().unwrap_or_default() {
                "doc" => {
                    for hello in doc.hello_messages() {
                        socket.send_binary(0, hello);
                    }
                }
                "doc-error" => break Err(doc_error(&message)),
                "error" => break Err("The panel won't open this server's files.".to_owned()),
                _ => {}
            },
            Ok(Incoming::Binary(0, data)) => {
                let (replies, changed) = doc.handle(&data);
                for reply in replies {
                    socket.send_binary(0, reply);
                }
                if changed && doc.live {
                    break Ok(doc.content());
                }
            }
            Ok(Incoming::Binary(..)) => {}
            Ok(Incoming::Closed { denied }) => {
                break Err(if denied {
                    "This API key can't open this server's files.".to_owned()
                } else {
                    "The live editing connection dropped.".to_owned()
                });
            }
            Err(async_channel::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(async_channel::TryRecvError::Closed) => {
                break Err("The live editing connection closed.".to_owned());
            }
        }
    };
    socket.close();
    outcome
}

/// The reasons the panel gives for not sending a file, in words.
fn doc_error(message: &Value) -> String {
    match message["reason"].as_str().unwrap_or_default() {
        "too-large" => "This file is over 1 MB, which live editing doesn't take.",
        "not-text" => "This isn't a text file.",
        "missing" => "This file doesn't exist.",
        "limit" => "Too many files are open on this server right now.",
        "bad-path" => "That path isn't allowed.",
        _ => "The panel can't open this file right now.",
    }
    .to_owned()
}

fn write_file(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let path = path(args)?;
    let content = text(args, "content")?;
    api.write(&server, &path, &content)
        .map_err(|error| error.to_string())?;
    Ok(format!("Saved {path}, {} bytes.", content.len()))
}

fn rename_file(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let path = path(args)?;
    let name = text(args, "name")?;
    // `name` is relative to the item's folder, as the file tree sends it; that makes a new name
    // with a slash a move.
    api.rename(&server, &parent(&path), self::name(&path), &name)
        .map_err(|error| error.to_string())?;
    if name.contains('/') {
        return Ok(format!(
            "Moved {path} to {}.",
            live::normalize_path(&format!("{}/{name}", parent(&path)))
        ));
    }
    Ok(format!("Renamed {path} to {name}."))
}

fn create_folder(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let path = path(args)?;
    api.create_folder(&server, &parent(&path), self::name(&path))
        .map_err(|error| error.to_string())?;
    Ok(format!("Made {path}."))
}

fn delete_file(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let path = path(args)?;
    api.recycle(&server, &parent(&path), self::name(&path))
        .map_err(|error| error.to_string())?;
    Ok(format!(
        "Moved {path} to the recycle bin, which keeps it for a day."
    ))
}

fn send_console_command(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let command = text(args, "command")?;
    api.command(&server, command.trim_start_matches('/'))
        .map_err(|error| error.to_string())?;
    Ok("Sent. read_console shows the answer.".into())
}

fn read_console(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let seconds = args["seconds"].as_u64().unwrap_or(5).clamp(1, 60);
    tail(&api, &server, seconds)
}

/// Watches the console for `seconds` and returns the lines and the server's state.
fn tail(api: &Api, server: &str, seconds: u64) -> Result<String, String> {
    let (console, events) = console::connect(api.clone(), server.to_owned());
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut lines: Vec<String> = Vec::new();
    let mut state: Option<String> = None;
    while Instant::now() < deadline {
        match events.try_recv() {
            Ok(Event::Line(line)) => lines.push(console::styled(&line).0),
            Ok(Event::State(now)) => state = Some(now),
            Ok(Event::Connected | Event::Stats(_)) => {}
            Ok(Event::Closed { reason }) => {
                if let Some(reason) = reason {
                    drop(console);
                    return Err(reason);
                }
            }
            Err(async_channel::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(async_channel::TryRecvError::Closed) => break,
        }
    }
    drop(console);
    let mut out = String::new();
    if let Some(state) = state {
        out.push_str(&format!("state: {state}\n"));
    }
    if lines.is_empty() {
        out.push_str("The console said nothing in that time.");
    } else {
        out.push_str(&lines.join("\n"));
    }
    Ok(out)
}

fn server_status(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let (state, stats) = api.resources(&server).map_err(|error| error.to_string())?;
    let mib = |bytes: u64| bytes as f64 / (1024. * 1024.);
    Ok(format!(
        "state: {state}\ncpu: {:.1}% of one core\nmemory: {:.0} MiB\ndisk: {:.0} MiB\nnetwork: {:.0} MiB in, {:.0} MiB out\nuptime: {} min",
        stats.cpu,
        mib(stats.memory_bytes),
        mib(stats.disk_bytes),
        mib(stats.rx_bytes),
        mib(stats.tx_bytes),
        stats.uptime_ms / 60_000,
    ))
}

fn power(args: &Value) -> Result<String, String> {
    let api = api()?;
    let server = server(&api, &text(args, "server")?)?;
    let action = text(args, "action")?;
    let power = match action.to_lowercase().as_str() {
        "start" => Power::Start,
        "restart" => Power::Restart,
        "stop" => Power::Stop,
        "kill" | "force-stop" | "force_stop" => Power::Kill,
        _ => {
            return Err(format!("Use start, restart, stop or kill, not {action}."));
        }
    };
    let queued = api
        .power(&server, power)
        .map_err(|error| error.to_string())?;
    Ok(match queued {
        Some(start) if start.queued => match start.position {
            Some(position) => {
                format!("Asked the server to {action}. It's {position} in the startup queue.")
            }
            None => format!("Asked the server to {action}. It's in the startup queue."),
        },
        _ => format!("Asked the server to {action}."),
    })
}
