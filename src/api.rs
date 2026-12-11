//! Calls to the panel's client API. They block, so the UI runs them on the background executor.

use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::Value;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub const USER_AGENT: &str = concat!("SwiftServersCompanion/", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
pub struct Api {
    base: String,
    key: String,
    agent: Agent,
}

#[derive(Clone, Debug)]
pub struct ServerInfo {
    pub identifier: String,
    pub name: String,
    /// The plan's limits, as the panel stores them: MiB and percent of one core. 0 is unlimited.
    pub memory_mb: u64,
    pub disk_mb: u64,
    pub cpu: u64,
}

/// What Wings reports about a running server, about once a second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub memory_bytes: u64,
    /// Percent of one core.
    pub cpu: f64,
    pub disk_bytes: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub uptime_ms: u64,
}

impl Stats {
    /// Reads Wings' `stats` event and the panel's `/resources` answer, which use the same fields
    /// apart from the uptime's name.
    pub fn from_json(value: &Value) -> Stats {
        let number = |value: &Value| value.as_f64().unwrap_or(0.) as u64;
        Stats {
            memory_bytes: number(&value["memory_bytes"]),
            cpu: value["cpu_absolute"].as_f64().unwrap_or(0.),
            disk_bytes: number(&value["disk_bytes"]),
            rx_bytes: number(&value["network"]["rx_bytes"]).max(number(&value["network_rx_bytes"])),
            tx_bytes: number(&value["network"]["tx_bytes"]).max(number(&value["network_tx_bytes"])),
            uptime_ms: number(&value["uptime"]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Power {
    Start,
    Restart,
    Stop,
    Kill,
}

impl Power {
    fn signal(self) -> &'static str {
        match self {
            Power::Start => "start",
            Power::Restart => "restart",
            Power::Stop => "stop",
            Power::Kill => "kill",
        }
    }
}

/// Where a start stands in the panel's startup queue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueuedStart {
    pub queued: bool,
    pub cancellable: bool,
    pub position: Option<u64>,
    pub message: String,
    pub priority: Option<String>,
}

impl QueuedStart {
    fn from_json(value: &Value) -> QueuedStart {
        QueuedStart {
            queued: value["queued"].as_bool().unwrap_or(false),
            cancellable: value["cancellable"].as_bool().unwrap_or(false),
            position: value["position"].as_u64(),
            message: value["message"].as_str().unwrap_or_default().to_owned(),
            priority: value["priority_rank"].as_str().map(str::to_owned),
        }
    }
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub is_file: bool,
    pub size: u64,
}

/// native-tls with the system certificate store on macOS and Linux. On Windows SChannel rejected
/// the panel's chain for some people, so there it's rustls with Mozilla's roots instead (the
/// crypto provider is installed in `main`).
fn tls_config() -> TlsConfig {
    if cfg!(windows) {
        TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::WebPki)
            .build()
    } else {
        TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build()
    }
}

/// An HTTP client with our TLS setup. `timeout` covers the whole request, body included.
pub fn http_client(timeout: Duration) -> Agent {
    Agent::config_builder()
        .tls_config(tls_config())
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT)
        .build()
        .into()
}

impl Api {
    pub fn new(base: &str, key: &str) -> Api {
        let agent = http_client(Duration::from_secs(30));
        Api {
            base: base.trim().trim_end_matches('/').to_string(),
            key: key.trim().to_string(),
            agent,
        }
    }

    /// The live editing socket lives on the panel's own host.
    pub fn live_url(&self, server: &str) -> String {
        let socket_base = if let Some(rest) = self.base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            format!("wss://{}", self.base)
        };
        format!("{socket_base}/api/client/servers/{server}/live")
    }

    fn check(mut response: ureq::http::Response<ureq::Body>) -> Result<Value> {
        let status = response.status();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        if status.is_success() {
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_str(&text).context("the panel sent something that isn't JSON");
        }
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|body| body["errors"][0]["detail"].as_str().map(str::to_owned))
            .unwrap_or_default();
        match status.as_u16() {
            401 => bail!("The panel didn't accept this API key."),
            403 => bail!(
                "This key can't do that.{}",
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(" {detail}")
                }
            ),
            429 => bail!("Too many requests; try again in a moment."),
            code if detail.is_empty() => bail!("The panel answered {code}."),
            _ => bail!("{detail}"),
        }
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let mut request = self
            .agent
            .get(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Accept", "application/json");
        for (key, value) in query {
            request = request.query(*key, *value);
        }
        let response = request
            .call()
            .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
        Self::check(response)
    }

    pub fn servers(&self) -> Result<Vec<ServerInfo>> {
        let body = self.get("/api/client", &[("per_page", "100")])?;
        let list = body["data"].as_array().cloned().unwrap_or_default();
        Ok(list
            .iter()
            .filter_map(|item| {
                let attributes = &item["attributes"];
                let limit = |name: &str| attributes["limits"][name].as_u64().unwrap_or(0);
                Some(ServerInfo {
                    identifier: attributes["identifier"].as_str()?.to_owned(),
                    name: attributes["name"].as_str().unwrap_or("Server").to_owned(),
                    memory_mb: limit("memory"),
                    disk_mb: limit("disk"),
                    cpu: limit("cpu"),
                })
            })
            .collect())
    }

    pub fn files(&self, server: &str, directory: &str) -> Result<Vec<FileEntry>> {
        let body = self.get(
            &format!("/api/client/servers/{server}/files/list"),
            &[("directory", directory)],
        )?;
        let mut entries: Vec<FileEntry> = body["data"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|item| {
                let attributes = &item["attributes"];
                Some(FileEntry {
                    name: attributes["name"].as_str()?.to_owned(),
                    is_file: attributes["is_file"].as_bool().unwrap_or(true),
                    size: attributes["size"].as_u64().unwrap_or(0),
                })
            })
            .collect();
        entries.sort_by(|a, b| {
            a.is_file
                .cmp(&b.is_file)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(entries)
    }

    /// The console websocket token. The live editing socket accepts the same token.
    pub fn socket_token(&self, server: &str) -> Result<String> {
        let body = self.get(&format!("/api/client/servers/{server}/websocket"), &[])?;
        body["data"]["token"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("The panel sent no console token."))
    }

    /// The panel's own origin, which Wings checks on its console socket.
    pub fn origin(&self) -> String {
        self.base.clone()
    }

    /// The console token and the Wings socket it's for.
    pub fn console_socket(&self, server: &str) -> Result<(String, String)> {
        let body = self.get(&format!("/api/client/servers/{server}/websocket"), &[])?;
        let field = |name: &str| {
            body["data"][name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("The panel sent no console socket."))
        };
        Ok((field("token")?, field("socket")?))
    }

    fn post(&self, server: &str, path: &str, body: Value) -> Result<Value> {
        let response = self
            .agent
            .post(format!("{}/api/client/servers/{server}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Accept", "application/json")
            .send_json(body)
            .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
        Self::check(response)
    }

    /// Sends a power action. A start (or a restart of a stopped server) joins the panel's startup
    /// queue, and then comes back with its place in it.
    pub fn power(&self, server: &str, power: Power) -> Result<Option<QueuedStart>> {
        let body = self.post(
            server,
            "/power",
            serde_json::json!({ "signal": power.signal() }),
        )?;
        Ok((body["startup_queue"] == true).then(|| QueuedStart::from_json(&body)))
    }

    pub fn queued_start(&self, server: &str) -> Result<QueuedStart> {
        let body = self.get(
            &format!("/api/client/servers/{server}/power/startup-queue"),
            &[],
        )?;
        Ok(QueuedStart::from_json(&body))
    }

    pub fn cancel_queued_start(&self, server: &str) -> Result<()> {
        let response = self
            .agent
            .delete(format!(
                "{}/api/client/servers/{server}/power/startup-queue",
                self.base
            ))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Accept", "application/json")
            .call()
            .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
        Self::check(response).map(|_| ())
    }

    /// The server's state and usage right now, for before the console has said anything.
    pub fn resources(&self, server: &str) -> Result<(String, Stats)> {
        let body = self.get(&format!("/api/client/servers/{server}/resources"), &[])?;
        let attributes = &body["attributes"];
        Ok((
            attributes["current_state"]
                .as_str()
                .unwrap_or("offline")
                .to_owned(),
            Stats::from_json(&attributes["resources"]),
        ))
    }

    /// Runs a console command, as the panel's console does.
    pub fn command(&self, server: &str, command: &str) -> Result<()> {
        self.post(
            server,
            "/command",
            serde_json::json!({ "command": command }),
        )
        .map(|_| ())
    }

    pub fn create_folder(&self, server: &str, root: &str, name: &str) -> Result<()> {
        self.post(
            server,
            "/files/create-folder",
            serde_json::json!({ "root": root, "name": name }),
        )
        .map(|_| ())
    }

    /// Renames or moves `from` to `to`, both relative to `root`.
    pub fn rename(&self, server: &str, root: &str, from: &str, to: &str) -> Result<()> {
        let response = self
            .agent
            .put(format!(
                "{}/api/client/servers/{server}/files/rename",
                self.base
            ))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Accept", "application/json")
            .send_json(serde_json::json!({ "root": root, "files": [{ "from": from, "to": to }] }))
            .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
        Self::check(response).map(|_| ())
    }

    /// The file manager's Delete: the file goes to the recycle bin, which keeps it for a day.
    pub fn recycle(&self, server: &str, root: &str, name: &str) -> Result<()> {
        self.post(
            server,
            "/files/recycle",
            serde_json::json!({ "root": root, "files": [name] }),
        )
        .map(|_| ())
    }

    /// Sends one file's bytes, for things that aren't text. Pterodactyl uploads in two steps: the
    /// panel answers with a signed address on the node, and the file goes there as multipart form
    /// data in the `files` field. The address is only good for a few minutes.
    pub fn upload(&self, server: &str, directory: &str, name: &str, bytes: Vec<u8>) -> Result<()> {
        let answer = self.get(
            &format!("/api/client/servers/{server}/files/upload"),
            &[("directory", directory)],
        )?;
        let url = answer["attributes"]["url"]
            .as_str()
            .ok_or_else(|| anyhow!("The panel sent no upload address."))?
            .to_owned();
        let boundary = "swiftcompanionboundary";
        let safe = name.replace('"', "'");
        let mut body = Vec::with_capacity(bytes.len() + 256);
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{safe}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let response = self
            .agent
            .post(&url)
            .query("directory", directory)
            .header("Accept", "application/json")
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .send(&body[..])
            .map_err(|error| anyhow!("Couldn't reach the server's node: {error}"))?;
        Self::check(response).map(|_| ())
    }

    /// Saving through the panel keeps file history and the activity log working.
    pub fn write(&self, server: &str, file: &str, text: &str) -> Result<()> {
        let response = self
            .agent
            .post(format!(
                "{}/api/client/servers/{server}/files/write",
                self.base
            ))
            .query("file", file)
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Accept", "application/json")
            .header("Content-Type", "text/plain")
            .send(text)
            .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
        Self::check(response).map(|_| ())
    }
}

/// A browser sign-in that's waiting for the user to click Allow.
#[derive(Clone, Debug)]
pub struct PendingSignIn {
    pub request: String,
    pub secret: String,
    pub code: String,
    pub url: String,
}

pub enum SignInState {
    Pending,
    Approved(String),
    Denied,
    Expired,
}

fn anonymous(base: &str) -> (String, Agent) {
    let api = Api::new(base, "");
    (api.base, api.agent)
}

pub fn start_sign_in(base: &str) -> Result<PendingSignIn> {
    let (base, agent) = anonymous(base);
    let response = agent
        .post(format!("{base}/api/companion/sign-in"))
        .header("Accept", "application/json")
        .send_empty()
        .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
    let body = Api::check(response)?;
    let field = |name: &str| {
        body[name]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("The panel can't sign in apps yet."))
    };
    Ok(PendingSignIn {
        request: field("request")?,
        secret: field("secret")?,
        code: field("code")?,
        url: field("url")?,
    })
}

pub fn poll_sign_in(base: &str, pending: &PendingSignIn) -> Result<SignInState> {
    let (base, agent) = anonymous(base);
    let response = agent
        .post(format!("{base}/api/companion/sign-in/poll"))
        .header("Accept", "application/json")
        .send_json(serde_json::json!({ "request": pending.request, "secret": pending.secret }))
        .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
    let body = Api::check(response)?;
    Ok(match body["status"].as_str().unwrap_or("expired") {
        "pending" => SignInState::Pending,
        "approved" => match body["key"].as_str() {
            Some(key) => SignInState::Approved(key.to_owned()),
            None => SignInState::Expired,
        },
        "denied" => SignInState::Denied,
        _ => SignInState::Expired,
    })
}

/// The panel's answer to a completion request.
pub struct Completion {
    pub completion: String,
    pub left: Option<i64>,
    pub reason: Option<String>,
}

impl Api {
    /// AI completion at the cursor. The panel strips secrets, enforces the daily limit and talks
    /// to the model; we only send the text around the cursor.
    pub fn complete(
        &self,
        server: &str,
        path: &str,
        before: &str,
        after: &str,
    ) -> Result<Completion> {
        let response = self
            .agent
            .post(format!(
                "{}/api/client/servers/{server}/files/complete",
                self.base
            ))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Accept", "application/json")
            .send_json(
                serde_json::json!({ "path": path, "code_before": before, "code_after": after }),
            )
            .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
        let body = Self::check(response)?;
        Ok(Completion {
            completion: body["completion"].as_str().unwrap_or_default().to_owned(),
            left: body["left"].as_i64(),
            reason: body["reason"].as_str().map(str::to_owned),
        })
    }
}

impl Api {
    /// A player's head, from the panel's avatar endpoint (no auth needed).
    pub fn avatar(&self, uuid: &str) -> Result<Vec<u8>> {
        let mut response = self
            .agent
            .get(format!("{}/minecraft/avatar/{uuid}/64", self.base))
            .call()
            .map_err(|error| anyhow!("Couldn't reach the panel: {error}"))?;
        if !response.status().is_success() {
            bail!("no head");
        }
        Ok(response.body_mut().read_to_vec()?)
    }
}
