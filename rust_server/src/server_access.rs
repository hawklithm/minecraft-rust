//! Startup snapshot of the dedicated server's file-backed login access lists.
//! The list files are loaded once, like `DedicatedPlayerList` construction;
//! command-driven mutations and reload are separate work.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BanRecord {
    pub reason: Option<String>,
    /// Unix milliseconds. `None` represents a permanent entry, including
    /// Native's invalid/missing expiry parse result.
    pub expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginDenial {
    UserBanned(BanRecord),
    NotWhitelisted,
    IpBanned(BanRecord),
}

#[derive(Debug, Clone, Default)]
pub struct OperatorAccess {
    pub operators: HashSet<[u8; 16]>,
    pub bypasses_player_limit: HashSet<[u8; 16]>,
}

#[derive(Debug, Clone, Default)]
pub struct ServerAccess {
    whitelist_enabled: bool,
    operators: HashSet<[u8; 16]>,
    operator_limit_bypass: HashSet<[u8; 16]>,
    whitelist: HashSet<[u8; 16]>,
    user_bans: HashMap<[u8; 16], BanRecord>,
    ip_bans: HashMap<String, BanRecord>,
}

impl ServerAccess {
    pub fn load(directory: &Path, whitelist_enabled: bool) -> Self {
        let ops_json = read_json_array(&directory.join("ops.json"));
        let operators = parse_ops(&ops_json);
        Self {
            whitelist_enabled,
            operators: operators.operators,
            operator_limit_bypass: operators.bypasses_player_limit,
            whitelist: parse_user_list(&read_json_array(&directory.join("whitelist.json"))),
            user_bans: parse_user_bans(&read_json_array(&directory.join("banned-players.json"))),
            ip_bans: parse_ip_bans(&read_json_array(&directory.join("banned-ips.json"))),
        }
    }

    pub fn operator_access(&self) -> OperatorAccess {
        OperatorAccess {
            operators: self.operators.clone(),
            bypasses_player_limit: self.operator_limit_bypass.clone(),
        }
    }

    pub fn operator_bypasses_limit(&self, uuid: &[u8; 16]) -> bool {
        self.operator_limit_bypass.contains(uuid)
    }

    /// Mirrors `PlayerList.canPlayerLogin` order. `now_ms` is injected so the
    /// active/expired boundary can be tested without sleeping.
    pub fn check_login(
        &self,
        uuid: &[u8; 16],
        peer: SocketAddr,
        now_ms: i64,
    ) -> Option<LoginDenial> {
        if let Some(ban) = self.user_bans.get(uuid).filter(|ban| ban.is_active_at(now_ms)) {
            return Some(LoginDenial::UserBanned(ban.clone()));
        }
        if self.whitelist_enabled
            && !self.operators.contains(uuid)
            && !self.whitelist.contains(uuid)
        {
            return Some(LoginDenial::NotWhitelisted);
        }
        let ip = native_ip_from_socket_addr(peer);
        if let Some(ban) = self.ip_bans.get(&ip).filter(|ban| ban.is_active_at(now_ms)) {
            return Some(LoginDenial::IpBanned(ban.clone()));
        }
        None
    }
}

pub(crate) fn parse_ops_json(raw: &str) -> OperatorAccess {
    let Ok(entries) = serde_json::from_str::<Value>(raw) else { return OperatorAccess::default() };
    parse_ops(entries.as_array().map(Vec::as_slice).unwrap_or_default())
}

impl BanRecord {
    fn is_active_at(&self, now_ms: i64) -> bool {
        self.expires_at_ms.map_or(true, |expiry| expiry >= now_ms)
    }
}

/// Native formats SocketAddress through `toString()`, strips through the first
/// slash, then truncates at the first colon. Keep that behavior, including its
/// IPv6 edge case, rather than introducing a different normalization policy.
fn native_ip_from_socket_addr(peer: SocketAddr) -> String {
    let rendered = match peer {
        SocketAddr::V4(addr) => format!("/{addr}"),
        SocketAddr::V6(addr) => {
            // Inet6Address.getHostAddress (used by Native's SocketAddress
            // toString) expands all eight groups instead of Rust's compressed
            // Display form. Native then truncates this string at the first
            // colon, so IPv6 bans look up the literal prefix "[0" etc.
            let mut host = addr
                .ip()
                .segments()
                .iter()
                .map(|segment| format!("{segment:x}"))
                .collect::<Vec<_>>()
                .join(":");
            if addr.scope_id() != 0 {
                host.push('%');
                host.push_str(&addr.scope_id().to_string());
            }
            format!("/[{host}]:{}", addr.port())
        }
    };
    let after_slash = rendered
        .find('/')
        .map(|index| &rendered[index + 1..])
        .unwrap_or(rendered.as_str());
    after_slash
        .find(':')
        .map(|index| after_slash[..index].to_owned())
        .unwrap_or_else(|| after_slash.to_owned())
}

fn read_json_array(path: &Path) -> Vec<Value> {
    let Ok(raw) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else { return Vec::new() };
    value.as_array().cloned().unwrap_or_default()
}

fn parse_ops(entries: &[Value]) -> OperatorAccess {
    let mut by_uuid = HashMap::new();
    for entry in entries {
        if json_primitive_string(entry.get("name")).is_none() {
            continue;
        }
        let Some(uuid) = entry
            .get("uuid")
            .and_then(|value| json_primitive_string(Some(value)))
            .as_deref()
            .and_then(parse_uuid)
        else {
            continue;
        };
        let bypass = entry
            .get("bypassesPlayerLimit")
            .and_then(json_primitive_bool)
            .unwrap_or(false);
        by_uuid.insert(uuid, bypass);
    }
    let operators = by_uuid.keys().copied().collect();
    let bypasses_player_limit = by_uuid
        .into_iter()
        .filter_map(|(uuid, bypass)| bypass.then_some(uuid))
        .collect();
    OperatorAccess { operators, bypasses_player_limit }
}

fn parse_user_list(entries: &[Value]) -> HashSet<[u8; 16]> {
    parse_user_bans(entries).into_keys().collect()
}

fn parse_user_bans(entries: &[Value]) -> HashMap<[u8; 16], BanRecord> {
    let mut records = HashMap::new();
    for entry in entries {
        let Some(uuid) = parse_name_and_id(entry) else { continue };
        records.insert(uuid, parse_ban_record(entry));
    }
    records
}

fn parse_name_and_id(entry: &Value) -> Option<[u8; 16]> {
    // Native NameAndId.fromJson requires both fields. The name is stored for
    // display only; list identity and matching are UUID-based.
    json_primitive_string(entry.get("name"))?;
    parse_uuid(&json_primitive_string(entry.get("uuid"))?)
}

fn parse_ip_bans(entries: &[Value]) -> HashMap<String, BanRecord> {
    let mut records = HashMap::new();
    for entry in entries {
        let Some(ip) = json_primitive_string(entry.get("ip")) else { continue };
        records.insert(ip, parse_ban_record(entry));
    }
    records
}

fn parse_ban_record(entry: &Value) -> BanRecord {
    BanRecord {
        reason: json_primitive_string(entry.get("reason")),
        expires_at_ms: entry
            .get("expires")
            .and_then(|value| json_primitive_string(Some(value)))
            .as_deref()
            .and_then(parse_native_expiry),
    }
}

fn json_primitive_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(value) => Some(value.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

fn json_primitive_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::String(value) => Some(value == "true"),
        _ => None,
    }
}

fn parse_native_expiry(text: &str) -> Option<i64> {
    if text == "forever" {
        return None;
    }
    // BanListEntry uses SimpleDateFormat("yyyy-MM-dd HH:mm:ss Z"). This strict
    // parser covers canonical Native output; Java's lenient date rollover is a
    // remaining edge case, and malformed expiry values become permanent.
    let format = time::format_description::parse(
        "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]",
    )
    .ok()?;
    time::OffsetDateTime::parse(text, &format)
        .ok()?
        .unix_timestamp_nanos()
        .checked_div(1_000_000)?
        .try_into()
        .ok()
}

fn parse_uuid(text: &str) -> Option<[u8; 16]> {
    // UUID.fromString splits five groups and parses each through
    // Long.parseLong(group, 16); it accepts short groups such as 1-2-3-4-5.
    // Keep Java's signed-long parse behavior before combining/truncating the
    // groups into the 32/16/16/16/48 bit fields.
    let mut groups = text.split('-');
    let mut parsed = [0u64; 5];
    for value in &mut parsed {
        *value = i64::from_str_radix(groups.next()?, 16).ok()? as u64;
    }
    if groups.next().is_some() {
        return None;
    }
    let most = (parsed[0] << 32) | (parsed[1] << 16) | parsed[2];
    let least = (parsed[3] << 48) | parsed[4];
    let mut uuid = [0u8; 16];
    uuid[..8].copy_from_slice(&most.to_be_bytes());
    uuid[8..].copy_from_slice(&least.to_be_bytes());
    Some(uuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(value: &str) -> [u8; 16] {
        parse_uuid(value).unwrap()
    }

    #[test]
    fn native_user_entry_fields_expiry_and_last_duplicate_drive_access() {
        let uuid = "00112233-4455-6677-8899-aabbccddeeff";
        let access = ServerAccess {
            whitelist_enabled: true,
            operators: HashSet::new(),
            operator_limit_bypass: HashSet::new(),
            whitelist: HashSet::new(),
            user_bans: parse_user_bans(&serde_json::from_str::<Vec<Value>>(&format!(
                r#"[
                    {{"uuid":"{uuid}","name":"Old","reason":"first","expires":"forever"}},
                    {{"uuid":"{uuid}","reason":"missing-name-is-ignored"}},
                    {{"uuid":"{uuid}","name":"Latest","reason":"latest","expires":"2026-11-29 12:00:00 +0000"}}
                ]"#
            )).unwrap()),
            ip_bans: HashMap::new(),
        };
        let peer = "127.0.0.1:25565".parse().unwrap();
        assert_eq!(access.check_login(&id(uuid), peer, 1_700_000_000_000), Some(LoginDenial::UserBanned(BanRecord {
            reason: Some("latest".into()),
            expires_at_ms: parse_native_expiry("2026-11-29 12:00:00 +0000"),
        })));
        assert_eq!(access.check_login(&id(uuid), peer, i64::MAX), Some(LoginDenial::NotWhitelisted));
    }

    #[test]
    fn operator_whitelist_bypass_and_native_ip_ban_order_are_preserved() {
        let uuid = id("00112233-4455-6677-8899-aabbccddeeff");
        let peer = "127.0.0.1:25565".parse().unwrap();
        let mut access = ServerAccess {
            whitelist_enabled: true,
            operators: HashSet::from([uuid]),
            operator_limit_bypass: HashSet::new(),
            whitelist: HashSet::new(),
            user_bans: HashMap::new(),
            ip_bans: HashMap::new(),
        };
        assert_eq!(access.check_login(&uuid, peer, 0), None);
        access.ip_bans.insert("127.0.0.1".into(), BanRecord { reason: None, expires_at_ms: None });
        assert_eq!(access.check_login(&uuid, peer, 0), Some(LoginDenial::IpBanned(BanRecord { reason: None, expires_at_ms: None })));
        access.operators.clear();
        assert_eq!(access.check_login(&uuid, peer, 0), Some(LoginDenial::NotWhitelisted));
        assert_eq!(native_ip_from_socket_addr("[::1]:25565".parse().unwrap()), "[0");
        assert_eq!(id("1-2-3-4-5"), [
            0, 0, 0, 1, 0, 2, 0, 3, 0, 4, 0, 0, 0, 0, 0, 5,
        ]);
    }

    #[test]
    fn startup_load_reads_native_access_list_files_and_respects_whitelist_switch() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_access_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let op = "00112233-4455-6677-8899-aabbccddeeff";
        let listed = "ffeeddcc-bbaa-9988-7766-554433221100";
        std::fs::write(dir.join("ops.json"), format!(
            r#"[{{"uuid":"{op}","name":"Operator","level":4,"bypassesPlayerLimit":false}}]"#,
        )).unwrap();
        std::fs::write(dir.join("whitelist.json"), format!(
            r#"[{{"uuid":"{listed}","name":"Allowed"}}]"#,
        )).unwrap();
        std::fs::write(dir.join("banned-players.json"), format!(
            r#"[{{"uuid":"{listed}","name":"Allowed","reason":"test","expires":"forever"}}]"#,
        )).unwrap();
        std::fs::write(dir.join("banned-ips.json"), r#"[{"ip":"127.0.0.1","reason":"ip test","expires":"forever"}]"#).unwrap();

        let access = ServerAccess::load(&dir, true);
        let peer = "127.0.0.1:25565".parse().unwrap();
        assert_eq!(access.check_login(&id(op), peer, 0), Some(LoginDenial::IpBanned(BanRecord {
            reason: Some("ip test".into()), expires_at_ms: None,
        })), "an operator bypasses whitelist but not an IP ban");
        assert_eq!(access.check_login(&id(listed), peer, 0), Some(LoginDenial::UserBanned(BanRecord {
            reason: Some("test".into()), expires_at_ms: None,
        })), "UUID bans precede whitelist and IP bans");
        assert_eq!(access.check_login(&[0x77; 16], peer, 0), Some(LoginDenial::NotWhitelisted));
        let open = ServerAccess::load(&dir, false);
        assert_eq!(open.check_login(&[0x77; 16], peer, 0), Some(LoginDenial::IpBanned(BanRecord {
            reason: Some("ip test".into()), expires_at_ms: None,
        })), "disabling white-list proceeds to the IP-ban check");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ops_json_tracks_operator_membership_separately_from_capacity_bypass() {
        let entries: Vec<Value> = serde_json::from_str(r#"[
            {"uuid":"00112233-4455-6677-8899-aabbccddeeff","name":"Op","level":4,"bypassesPlayerLimit":true},
            {"uuid":"00112233-4455-6677-8899-aabbccddeeff","name":"Op","level":4,"bypassesPlayerLimit":false},
            {"uuid":"ffeeddcc-bbaa-9988-7766-554433221100","name":"Op2","level":4,"bypassesPlayerLimit":false}
        ]"#).unwrap();
        let parsed = parse_ops(&entries);
        assert_eq!(parsed.operators.len(), 2);
        assert!(parsed.operators.contains(&id("00112233-4455-6677-8899-aabbccddeeff")));
        assert!(!parsed.bypasses_player_limit.contains(&id("00112233-4455-6677-8899-aabbccddeeff")));
        assert!(parsed.bypasses_player_limit.is_empty());
    }
}
