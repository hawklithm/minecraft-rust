//! `server.properties` replicated from `net.minecraft.server.dedicated.DedicatedServerProperties`
//! (constructor L128-206) and the Java `Properties.store(os, "Minecraft server properties")`
//! format written by `Settings.store` (Settings.java L114-118):
//! `#yyyy/MM/dd HH:mm:ss` timestamp line, then `# Minecraft server properties`,
//! then one `key=value` line per property.

use std::collections::BTreeMap;
use time::OffsetDateTime;

/// Every server.properties key with its vanilla default value, in the order the
/// constructor assigns them (order only affects the generated file's readability).
pub const PROPERTY_ORDER: &[&str] = &[
    "online-mode",
    "prevent-proxy-connections",
    "server-ip",
    "allow-flight",
    "motd",
    "enable-code-of-conduct",
    "bug-report-link",
    "force-gamemode",
    "enforce-whitelist",
    "difficulty",
    "gamemode",
    "level-name",
    "server-port",
    "management-server-enabled",
    "management-server-host",
    "management-server-port",
    "management-server-secret",
    "management-server-tls-enabled",
    "management-server-tls-keystore",
    "management-server-tls-keystore-password",
    "management-server-allowed-origins",
    "announce-player-achievements",
    "enable-query",
    "query.port",
    "enable-rcon",
    "rcon.port",
    "rcon.password",
    "hardcore",
    "use-native-transport",
    "spawn-protection",
    "op-permission-level",
    "function-permission-level",
    "max-tick-time",
    "max-chained-neighbor-updates",
    "rate-limit",
    "command-spam-threshold-seconds",
    "chat-spam-threshold-seconds",
    "view-distance",
    "simulation-distance",
    "max-players",
    "network-compression-threshold",
    "broadcast-rcon-to-ops",
    "broadcast-console-to-ops",
    "max-world-size",
    "sync-chunk-writes",
    "region-file-compression",
    "enable-jmx-monitoring",
    "enable-status",
    "hide-online-players",
    "entity-broadcast-range-percentage",
    "text-filtering-config",
    "text-filtering-version",
    "level-seed",
    "generate-structures",
    "generator-settings",
    "level-type",
    "resource-pack",
    "resource-pack-id",
    "resource-pack-sha1",
    "require-resource-pack",
    "resource-pack-prompt",
    "initial-enabled-packs",
    "initial-disabled-packs",
    "player-idle-timeout",
    "status-heartbeat-interval",
    "white-list",
    "enforce-secure-profile",
    "log-ips",
    "pause-when-empty-seconds",
    "accepts-transfers",
];

/// Build a fresh properties map with the vanilla defaults (DedicatedServerProperties L128-206).
/// `secret` is the generated management-server-secret.
pub fn default_properties(secret: &str) -> BTreeMap<String, String> {
    let mut p: BTreeMap<String, String> = BTreeMap::new();
    macro_rules! d {
        ($k:expr, $v:expr) => {
            p.insert($k.to_string(), $v.to_string());
        };
    }
    d!("online-mode", "true");
    d!("prevent-proxy-connections", "false");
    d!("server-ip", "");
    d!("allow-flight", "false");
    d!("motd", "A Minecraft Server");
    d!("enable-code-of-conduct", "false");
    d!("bug-report-link", "");
    d!("force-gamemode", "false");
    d!("enforce-whitelist", "false");
    d!("difficulty", "easy");
    d!("gamemode", "survival");
    d!("level-name", "world");
    d!("server-port", "25565");
    d!("management-server-enabled", "false");
    d!("management-server-host", "localhost");
    d!("management-server-port", "0");
    d!("management-server-secret", secret);
    d!("management-server-tls-enabled", "true");
    d!("management-server-tls-keystore", "");
    d!("management-server-tls-keystore-password", "");
    d!("management-server-allowed-origins", "");
    // announce-player-achievements has no default (getLegacyBoolean) -> omitted
    d!("enable-query", "false");
    d!("query.port", "25565");
    d!("enable-rcon", "false");
    d!("rcon.port", "25575");
    d!("rcon.password", "");
    d!("hardcore", "false");
    d!("use-native-transport", "true");
    d!("spawn-protection", "16");
    d!("op-permission-level", "4");
    d!("function-permission-level", "2");
    d!("max-tick-time", "60000");
    d!("max-chained-neighbor-updates", "1000000");
    d!("rate-limit", "0");
    d!("command-spam-threshold-seconds", "10");
    d!("chat-spam-threshold-seconds", "10");
    d!("view-distance", "10");
    d!("simulation-distance", "10");
    d!("max-players", "20");
    d!("network-compression-threshold", "256");
    d!("broadcast-rcon-to-ops", "true");
    d!("broadcast-console-to-ops", "true");
    d!("max-world-size", "29999984");
    d!("sync-chunk-writes", "true");
    d!("region-file-compression", "deflate");
    d!("enable-jmx-monitoring", "false");
    d!("enable-status", "true");
    d!("hide-online-players", "false");
    d!("entity-broadcast-range-percentage", "100");
    d!("text-filtering-config", "");
    d!("text-filtering-version", "0");
    d!("player-idle-timeout", "0");
    d!("status-heartbeat-interval", "0");
    d!("white-list", "true");
    d!("enforce-secure-profile", "true");
    d!("log-ips", "true");
    d!("pause-when-empty-seconds", "60");
    d!("accepts-transfers", "false");
    d!("level-seed", "");
    d!("generate-structures", "true");
    d!("generator-settings", "{}");
    d!("level-type", "minecraft:overworld");
    d!("resource-pack", "");
    d!("resource-pack-id", "");
    d!("resource-pack-sha1", "");
    d!("require-resource-pack", "false");
    d!("resource-pack-prompt", "");
    d!("initial-enabled-packs", "vanilla");
    d!("initial-disabled-packs", "");
    p
}

/// Serialize in Java `Properties.store` order: timestamp comment, title comment,
/// then the fixed vanilla key order (values from the map).
pub fn to_java_properties_file(map: &BTreeMap<String, String>, now: OffsetDateTime) -> String {
    use time::macros::format_description;
    let fmt = format_description!("[year]/[month]/[day] [hour]:[minute]:[second]");
    let ts = now.format(&fmt).unwrap_or_else(|_| now.to_string());
    let mut out = String::new();
    out.push_str(&format!("#{}\n", ts));
    out.push_str("# Minecraft server properties\n");
    for k in PROPERTY_ORDER {
        if let Some(v) = map.get(*k) {
            out.push_str(&format!("{}={}\n", k, v));
        }
    }
    // Any keys not in the vanilla order are appended at the end.
    for (k, v) in map {
        if !PROPERTY_ORDER.contains(&k.as_str()) {
            out.push_str(&format!("{}={}\n", k, v));
        }
    }
    out
}

/// Parse a Java properties file (key=value lines, `#` comments, blank lines).
pub fn parse_java_properties(content: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for line in content.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with('!') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            m.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_evidence() {
        let p = default_properties("sec");
        assert_eq!(p.get("server-port").unwrap(), "25565");
        assert_eq!(p.get("network-compression-threshold").unwrap(), "256");
        assert_eq!(p.get("motd").unwrap(), "A Minecraft Server");
        assert_eq!(p.get("management-server-enabled").unwrap(), "false");
        assert_eq!(p.get("rcon.port").unwrap(), "25575");
        assert_eq!(p.get("enforce-secure-profile").unwrap(), "true");
    }
}
