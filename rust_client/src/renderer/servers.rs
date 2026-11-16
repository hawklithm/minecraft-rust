//! Saved multiplayer servers and Minecraft host/port validation.

use serde::{Deserialize, Serialize};
use std::fs;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};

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
        list.edit(0, "Local test", "127.0.0.1:25566").unwrap();
        let path = std::env::temp_dir().join(format!("re_minecraft_servers_{}.json", std::process::id()));
        list.save(&path).unwrap();
        assert_eq!(ServerList::load(&path), list);
        assert_eq!(list.remove(0).unwrap().address, "127.0.0.1:25566");
        assert!(list.edit(9, "missing", "localhost").is_err());
        let _ = fs::remove_file(path);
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
}
