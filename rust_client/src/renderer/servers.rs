//! Saved multiplayer servers and Minecraft host/port validation.

use serde::{Deserialize, Serialize};
use std::fs;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const DEFAULT_PORT: u16 = 25565;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEntry {
    pub name: String,
    pub address: String,
}

impl ServerEntry {
    pub fn new(name: impl Into<String>, address: impl Into<String>) -> Result<Self, String> {
        let name = name.into().trim().to_owned();
        let address = address.into().trim().to_owned();
        if name.is_empty() { return Err("server name is empty".into()); }
        if name.chars().count() > 64 { return Err("server name exceeds 64 characters".into()); }
        parse_address(&address)?;
        Ok(Self { name, address })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerList {
    pub servers: Vec<ServerEntry>,
}

impl ServerList {
    pub fn load(path: &Path) -> Self {
        fs::read(path).ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|e| format!("create server-list directory: {e}"))?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| format!("encode server list: {e}"))?;
        fs::write(path, bytes).map_err(|e| format!("write server list: {e}"))
    }

    pub fn add(&mut self, name: impl Into<String>, address: impl Into<String>) -> Result<usize, String> {
        if self.servers.len() >= 1024 { return Err("server list is full".into()); }
        let entry = ServerEntry::new(name, address)?;
        self.servers.push(entry);
        Ok(self.servers.len() - 1)
    }

    pub fn edit(&mut self, index: usize, name: impl Into<String>, address: impl Into<String>) -> Result<(), String> {
        let entry = ServerEntry::new(name, address)?;
        let slot = self.servers.get_mut(index).ok_or_else(|| "server entry does not exist".to_owned())?;
        *slot = entry;
        Ok(())
    }

    pub fn remove(&mut self, index: usize) -> Result<ServerEntry, String> {
        if index >= self.servers.len() { return Err("server entry does not exist".into()); }
        Ok(self.servers.remove(index))
    }

    pub fn move_up(&mut self, index: usize) -> Result<usize, String> {
        if index >= self.servers.len() { return Err("server entry does not exist".into()); }
        let next = index.saturating_sub(1);
        self.servers.swap(index, next);
        Ok(next)
    }

    pub fn move_down(&mut self, index: usize) -> Result<usize, String> {
        if index >= self.servers.len() { return Err("server entry does not exist".into()); }
        let next = (index + 1).min(self.servers.len() - 1);
        self.servers.swap(index, next);
        Ok(next)
    }
}

/// Parse the address syntax used by multiplayer entries. Bare hosts and IPs
/// use the default Minecraft port; IPv6 literals with ports must be bracketed.
pub fn parse_address(address: &str) -> Result<(String, u16), String> {
    let address = address.trim();
    if address.is_empty() { return Err("server address is empty".into()); }
    if address.chars().any(char::is_whitespace) || address.contains('/') || address.contains('@') {
        return Err("server address contains invalid characters".into());
    }
    if let Some(rest) = address.strip_prefix('[') {
        let (host, _) = rest.split_once(']').ok_or_else(|| "IPv6 address is missing closing bracket".to_owned())?;
        let ip: Ipv6Addr = host.parse().map_err(|_| "invalid IPv6 address".to_owned())?;
        let suffix = &rest[host.len() + 1..];
        let port = if suffix.is_empty() { DEFAULT_PORT } else {
            let raw = suffix.strip_prefix(':').ok_or_else(|| "invalid text after IPv6 address".to_owned())?;
            parse_port(raw)?
        };
        return Ok((ip.to_string(), port));
    }
    if let Ok(ip) = address.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(ip) => Ok((ip.to_string(), DEFAULT_PORT)),
            IpAddr::V6(_) => Err("IPv6 server addresses must use brackets".into()),
        };
    }
    let (host, port) = match address.split_once(':') {
        Some((host, raw)) if !raw.contains(':') => (host, parse_port(raw)?),
        Some(_) => return Err("IPv6 address with a port must use [address]:port".into()),
        None => (address, DEFAULT_PORT),
    };
    Ok((normalize_hostname(host)?, port))
}

fn parse_port(raw: &str) -> Result<u16, String> {
    let port: u16 = raw.parse().map_err(|_| "port must be between 0 and 65535".to_owned())?;
    Ok(port)
}

fn normalize_hostname(host: &str) -> Result<String, String> {
    if host.is_empty() { return Err("server hostname is empty".into()); }
    idna::domain_to_ascii(host).map(|value| value.to_ascii_lowercase())
        .map_err(|_| "invalid server hostname".to_owned())
}

pub fn server_list_path(options_path: &Path) -> PathBuf {
    options_path.with_file_name("servers.json")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPingStatus {
    pub description: String,
    pub version_name: Option<String>,
    pub version_protocol: Option<i64>,
    pub players_online: Option<i64>,
    pub players_max: Option<i64>,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerRowPing {
    Pending,
    Ready(ServerPingStatus),
    Failed(String),
}

/// HUD-facing status text for a server-list row. Version metadata is shown when
/// available, and a non-26.3 protocol is surfaced instead of silently connecting.
pub fn server_row_status_text(ping: Option<&ServerRowPing>) -> String {
    match ping {
        Some(ServerRowPing::Pending) => "PINGING".to_owned(),
        Some(ServerRowPing::Ready(status)) => {
            let mut parts = vec![format!(
                "{} ms  {}/{}",
                status.latency_ms,
                status.players_online.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                status.players_max.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
            )];
            if let Some(name) = &status.version_name {
                parts.push(format!("v{}", name));
            }
            if let Some(protocol) = status.version_protocol {
                if protocol != 777 {
                    parts.push(format!("INCOMPATIBLE PROTOCOL {protocol}"));
                }
            } else {
                parts.push("PROTOCOL UNKNOWN".to_owned());
            }
            if !status.description.is_empty() {
                parts.push(status.description.clone());
            }
            parts.join("  ")
        }
        Some(ServerRowPing::Failed(error)) => format!("FAILED: {error}"),
        None => "NOT PINGED".to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerRowRuntime {
    entry: ServerEntry,
    row_id: u64,
    request_id: u64,
    ping: Option<ServerRowPing>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPingCompletion {
    pub row_id: u64,
    pub request_id: u64,
    pub result: Result<ServerPingStatus, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerListRuntime {
    rows: Vec<ServerRowRuntime>,
    next_row_id: u64,
}

impl ServerListRuntime {
    pub fn sync(&mut self, list: &ServerList) {
        let mut old = std::mem::take(&mut self.rows);
        let mut next_row_id = self.next_row_id;
        self.rows = list.servers.iter().map(|entry| {
            if let Some(index) = old.iter().position(|row| row.entry == *entry) {
                old.remove(index)
            } else {
                let row_id = next_row_id;
                next_row_id = next_row_id.wrapping_add(1);
                ServerRowRuntime { entry: entry.clone(), row_id, request_id: 0, ping: None }
            }
        }).collect();
        self.next_row_id = next_row_id;
    }

    pub fn begin(&mut self, index: usize) -> Option<(u64, u64)> {
        let row = self.rows.get_mut(index)?;
        row.request_id = row.request_id.wrapping_add(1);
        row.ping = Some(ServerRowPing::Pending);
        Some((row.row_id, row.request_id))
    }

    pub fn cancel(&mut self, index: usize) -> bool {
        let Some(row) = self.rows.get_mut(index) else { return false };
        row.request_id = row.request_id.wrapping_add(1);
        row.ping = None;
        true
    }

    pub fn cancel_all(&mut self) {
        for row in &mut self.rows {
            row.request_id = row.request_id.wrapping_add(1);
            if matches!(row.ping, Some(ServerRowPing::Pending)) { row.ping = None; }
        }
    }

    pub fn apply(&mut self, completion: ServerPingCompletion) -> bool {
        let Some(row) = self.rows.iter_mut().find(|row| row.row_id == completion.row_id) else { return false };
        if row.request_id != completion.request_id { return false; }
        row.ping = Some(match completion.result {
            Ok(status) => ServerRowPing::Ready(status),
            Err(error) => ServerRowPing::Failed(error),
        });
        true
    }

    pub fn ping(&self, index: usize) -> Option<&ServerRowPing> {
        self.rows.get(index)?.ping.as_ref()
    }
}

#[derive(Debug, Clone)]
pub struct ServerPingRequest {
    pub row_id: u64,
    pub request_id: u64,
    pub host: String,
    pub port: u16,
}

enum ServerPingCommand { Replace(Vec<ServerPingRequest>), CancelAll, Shutdown }

pub struct ServerPingWorker {
    commands: std::sync::mpsc::SyncSender<ServerPingCommand>,
    pub completions: std::sync::Arc<std::sync::Mutex<Vec<ServerPingCompletion>>>,
}

impl ServerPingWorker {
    pub fn new() -> Self {
        let (commands, receiver) = std::sync::mpsc::sync_channel(1);
        let completions = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = std::sync::Arc::clone(&completions);
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            runtime.block_on(async move {
                use std::collections::VecDeque;
                use tokio::task::JoinSet;
                let mut queued = VecDeque::<ServerPingRequest>::new();
                let mut tasks = JoinSet::new();
                loop {
                    let mut shutdown = false;
                    while let Ok(command) = receiver.try_recv() {
                        match command {
                            ServerPingCommand::Replace(requests) => {
                                tasks.abort_all();
                                while tasks.join_next().await.is_some() {}
                                queued = requests.into();
                            }
                            ServerPingCommand::CancelAll => {
                                tasks.abort_all();
                                while tasks.join_next().await.is_some() {}
                                queued.clear();
                            }
                            ServerPingCommand::Shutdown => { shutdown = true; break; }
                        }
                    }
                    if shutdown { break; }
                    while tasks.len() < 5 {
                        let Some(request) = queued.pop_front() else { break };
                        tasks.spawn(async move {
                            let result = ping_server(&request.host, request.port, Duration::from_secs(5)).await;
                            ServerPingCompletion { row_id: request.row_id, request_id: request.request_id, result }
                        });
                    }
                    if !tasks.is_empty() {
                        tokio::select! {
                            joined = tasks.join_next() => if let Some(Ok(completion)) = joined {
                                if let Ok(mut results) = output.lock() { results.push(completion); }
                            },
                            _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                        }
                    } else {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
            });
        });
        Self { commands, completions }
    }

    pub fn replace(&self, requests: Vec<ServerPingRequest>) {
        let _ = self.commands.send(ServerPingCommand::Replace(requests));
    }

    pub fn cancel_all(&self) {
        let _ = self.commands.send(ServerPingCommand::CancelAll);
    }
}

impl Drop for ServerPingWorker {
    fn drop(&mut self) { let _ = self.commands.send(ServerPingCommand::Shutdown); }
}

/// Query the 26.3 status protocol, including the echo ping used for latency.
/// `host` must already be normalized by [`parse_address`].
pub async fn ping_server(host: &str, port: u16, timeout: Duration) -> Result<ServerPingStatus, String> {
    tokio::time::timeout(timeout, ping_server_inner(host, port)).await
        .map_err(|_| format!("status ping timed out after {} ms", timeout.as_millis()))?
}

async fn ping_server_inner(host: &str, port: u16) -> Result<ServerPingStatus, String> {
    let mut stream = TcpStream::connect((host, port)).await.map_err(|e| format!("connect: {e}"))?;
    let mut handshake = Vec::new();
    crate::protocol::write_varint(&mut handshake, 777);
    crate::protocol::write_string(&mut handshake, host);
    handshake.extend_from_slice(&port.to_be_bytes());
    crate::protocol::write_varint(&mut handshake, 1); // STATUS intention
    stream.write_all(&crate::protocol::frame(0, &handshake)).await.map_err(|e| format!("send handshake: {e}"))?;
    stream.write_all(&crate::protocol::frame(0, &[])).await.map_err(|e| format!("send status request: {e}"))?;

    let (status_id, payload) = read_status_packet(&mut stream).await?;
    if status_id != 0 { return Err(format!("expected status response packet 0, got {status_id}")); }
    let mut offset = 0;
    let json_text = read_protocol_string(&payload, &mut offset)?;
    let json: serde_json::Value = serde_json::from_str(&json_text).map_err(|e| format!("invalid status JSON: {e}"))?;
    let description = component_text(json.get("description").unwrap_or(&serde_json::Value::Null));
    let version = json.get("version");
    let players = json.get("players");

    let started = Instant::now();
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
    stream.write_all(&crate::protocol::frame(1, &nonce.to_be_bytes())).await.map_err(|e| format!("send ping: {e}"))?;
    let (pong_id, pong) = read_status_packet(&mut stream).await?;
    if pong_id != 1 || pong.as_slice() != nonce.to_be_bytes() {
        return Err("status ping received an invalid pong".into());
    }
    Ok(ServerPingStatus {
        description,
        version_name: version.and_then(|v| v.get("name")).and_then(serde_json::Value::as_str).map(str::to_owned),
        version_protocol: version.and_then(|v| v.get("protocol")).and_then(serde_json::Value::as_i64),
        players_online: players.and_then(|v| v.get("online")).and_then(serde_json::Value::as_i64),
        players_max: players.and_then(|v| v.get("max")).and_then(serde_json::Value::as_i64),
        latency_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
    })
}

async fn read_status_packet(stream: &mut TcpStream) -> Result<(u32, Vec<u8>), String> {
    let length = read_async_varint(stream).await? as usize;
    if length == 0 || length > 2 * 1024 * 1024 { return Err(format!("invalid status packet length {length}")); }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.map_err(|e| format!("read status packet: {e}"))?;
    let mut offset = 0;
    let id = read_slice_varint(&body, &mut offset)?;
    Ok((id, body[offset..].to_vec()))
}

async fn read_async_varint(stream: &mut TcpStream) -> Result<u32, String> {
    let mut value = 0u32;
    for shift in (0..35).step_by(7) {
        let byte = stream.read_u8().await.map_err(|e| format!("read status length: {e}"))?;
        value |= ((byte & 0x7f) as u32) << shift;
        if byte & 0x80 == 0 { return Ok(value); }
    }
    Err("status packet length varint exceeds 5 bytes".into())
}

fn read_slice_varint(bytes: &[u8], offset: &mut usize) -> Result<u32, String> {
    let mut value = 0u32;
    for shift in (0..35).step_by(7) {
        let byte = *bytes.get(*offset).ok_or_else(|| "truncated status packet id".to_owned())?;
        *offset += 1;
        value |= ((byte & 0x7f) as u32) << shift;
        if byte & 0x80 == 0 { return Ok(value); }
    }
    Err("status packet id varint exceeds 5 bytes".into())
}

fn read_protocol_string(bytes: &[u8], offset: &mut usize) -> Result<String, String> {
    let len = read_slice_varint(bytes, offset)? as usize;
    let end = offset.checked_add(len).ok_or_else(|| "status string length overflow".to_owned())?;
    let text = std::str::from_utf8(bytes.get(*offset..end).ok_or_else(|| "truncated status JSON string".to_owned())?)
        .map_err(|e| format!("status JSON is not UTF-8: {e}"))?;
    *offset = end;
    Ok(text.to_owned())
}

fn component_text(component: &serde_json::Value) -> String {
    match component {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Object(object) => {
            let mut text = object.get("text").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            if let Some(extra) = object.get("extra").and_then(serde_json::Value::as_array) {
                for part in extra { text.push_str(&component_text(part)); }
            }
            text
        }
        serde_json::Value::Array(parts) => parts.iter().map(component_text).collect(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hostname_ipv4_and_bracketed_ipv6_with_default_or_explicit_ports() {
        assert_eq!(parse_address("Example.COM").unwrap(), ("example.com".into(), DEFAULT_PORT));
        assert_eq!(parse_address("localhost:25570").unwrap(), ("localhost".into(), 25570));
        assert_eq!(parse_address("127.0.0.1").unwrap(), ("127.0.0.1".into(), DEFAULT_PORT));
        assert_eq!(parse_address("[::1]:25580").unwrap(), ("::1".into(), 25580));
        assert!(parse_address("::1").is_err());
        assert_eq!(parse_address("münich.example").unwrap(), ("xn--mnich-kva.example".into(), DEFAULT_PORT));
    }

    #[test]
    fn rejects_ambiguous_or_unsafe_addresses() {
        for invalid in ["", "host name", "https://host", "host/path", "host:65536", "[not-ip]:25565"] {
            assert!(parse_address(invalid).is_err(), "accepted {invalid:?}");
        }
        assert_eq!(parse_address("host:0").unwrap(), ("host".into(), 0));
    }

    #[test]
    fn server_list_add_edit_remove_and_persists() {
        let mut list = ServerList::default();
        assert_eq!(list.add(" local ", "localhost").unwrap(), 0);
        list.add("Remote", "example.org").unwrap();
        assert_eq!(list.move_down(0).unwrap(), 1);
        assert_eq!(list.servers[1].name, "local");
        assert_eq!(list.move_up(1).unwrap(), 0);
        list.edit(0, "Local test", "127.0.0.1:25566").unwrap();
        let path = std::env::temp_dir().join(format!("re_minecraft_servers_{}.json", std::process::id()));
        list.save(&path).unwrap();
        assert_eq!(ServerList::load(&path), list);
        assert_eq!(list.remove(0).unwrap().address, "127.0.0.1:25566");
        assert!(list.edit(9, "missing", "localhost").is_err());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn status_rows_show_latency_version_players_description_and_incompatibility() {
        let ready = ServerPingStatus {
            description: "Hello world".into(),
            version_name: Some("26.3".into()),
            version_protocol: Some(777),
            players_online: Some(2),
            players_max: Some(20),
            latency_ms: 17,
        };
        let text = server_row_status_text(Some(&ServerRowPing::Ready(ready.clone())));
        assert!(text.contains("17 ms"), "{text}");
        assert!(text.contains("2/20"), "{text}");
        assert!(text.contains("v26.3"), "{text}");
        assert!(text.contains("Hello world"), "{text}");
        assert!(!text.contains("INCOMPATIBLE"), "{text}");

        let old = ServerPingStatus { version_name: Some("old".into()), version_protocol: Some(765), ..ready.clone() };
        let text = server_row_status_text(Some(&ServerRowPing::Ready(old)));
        assert!(text.contains("vold"), "{text}");
        assert!(text.contains("INCOMPATIBLE PROTOCOL 765"), "{text}");

        let unknown = ServerPingStatus { version_name: None, version_protocol: None, ..ready };
        assert!(server_row_status_text(Some(&ServerRowPing::Ready(unknown))).contains("PROTOCOL UNKNOWN"));
        assert_eq!(server_row_status_text(Some(&ServerRowPing::Pending)), "PINGING");
        assert_eq!(server_row_status_text(Some(&ServerRowPing::Failed("closed".into()))), "FAILED: closed");
        assert_eq!(server_row_status_text(None), "NOT PINGED");
    }

    #[test]
    fn row_ping_results_keep_row_ownership_and_discard_canceled_or_stale_work() {
        let mut list = ServerList::default();
        list.add("A", "localhost:25565").unwrap();
        list.add("B", "localhost:25566").unwrap();
        let mut runtime = ServerListRuntime::default();
        runtime.sync(&list);
        let (a_row, a_req) = runtime.begin(0).unwrap();
        let (b_row, b_req) = runtime.begin(1).unwrap();
        assert!(runtime.apply(ServerPingCompletion { row_id: b_row, request_id: b_req, result: Err("offline".into()) }));
        assert_eq!(runtime.ping(1), Some(&ServerRowPing::Failed("offline".into())));
        assert_eq!(runtime.ping(0), Some(&ServerRowPing::Pending));
        assert!(runtime.cancel(0));
        assert!(!runtime.apply(ServerPingCompletion { row_id: a_row, request_id: a_req, result: Err("late".into()) }));

        let (a_row, stale_req) = runtime.begin(0).unwrap();
        let (_, current_req) = runtime.begin(0).unwrap();
        assert!(!runtime.apply(ServerPingCompletion { row_id: a_row, request_id: stale_req, result: Err("superseded".into()) }));
        assert!(runtime.apply(ServerPingCompletion { row_id: a_row, request_id: current_req, result: Err("current".into()) }));
        assert_eq!(runtime.ping(0), Some(&ServerRowPing::Failed("current".into())));

        list.move_down(0).unwrap();
        runtime.sync(&list);
        assert_eq!(runtime.ping(1), Some(&ServerRowPing::Failed("current".into())));
        list.remove(1).unwrap();
        runtime.sync(&list);
        assert!(!runtime.apply(ServerPingCompletion { row_id: a_row, request_id: current_req, result: Err("removed".into()) }));
    }

    #[test]
    fn ping_worker_batch_returns_tagged_local_failure() {
        let worker = ServerPingWorker::new();
        worker.replace(vec![ServerPingRequest { row_id: 41, request_id: 7, host: "127.0.0.1".into(), port: 0 }]);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Ok(mut results) = worker.completions.lock() {
                if let Some(result) = results.pop() {
                    assert_eq!((result.row_id, result.request_id), (41, 7));
                    assert!(result.result.is_err());
                    break;
                }
            }
            assert!(Instant::now() < deadline, "worker did not complete local closed-port probe");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn preserves_invalid_legacy_rows_for_repair_or_removal() {
        let path = std::env::temp_dir().join(format!("re_minecraft_servers_{}_invalid.json", std::process::id()));
        fs::write(&path, r#"{"servers":[{"name":"Broken","address":"https://bad"}]}"#).unwrap();
        let mut list = ServerList::load(&path);
        assert_eq!(list.servers.len(), 1);
        assert!(list.edit(0, "Fixed", "localhost").is_ok());
        list.save(&path).unwrap();
        assert_eq!(ServerList::load(&path).servers[0].address, "localhost");
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn status_ping_reads_metadata_and_verifies_pong() {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (id, _handshake) = read_status_packet(&mut stream).await.unwrap();
            assert_eq!(id, 0);
            let (id, request) = read_status_packet(&mut stream).await.unwrap();
            assert_eq!(id, 0);
            assert!(request.is_empty());
            let mut json = Vec::new();
            crate::protocol::write_string(&mut json, r#"{"description":{"text":"Hello","extra":[" world"]},"version":{"name":"26.3","protocol":777},"players":{"online":2,"max":20}}"#);
            stream.write_all(&crate::protocol::frame(0, &json)).await.unwrap();
            let (id, payload) = read_status_packet(&mut stream).await.unwrap();
            assert_eq!(id, 1);
            stream.write_all(&crate::protocol::frame(1, &payload)).await.unwrap();
        });
        let result = ping_server("127.0.0.1", port, Duration::from_secs(2)).await.unwrap();
        server.await.unwrap();
        assert_eq!(result.description, "Hello world");
        assert_eq!(result.version_name.as_deref(), Some("26.3"));
        assert_eq!(result.version_protocol, Some(777));
        assert_eq!(result.players_online, Some(2));
        assert_eq!(result.players_max, Some(20));
    }
}
