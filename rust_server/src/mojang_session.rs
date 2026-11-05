//! Online-mode Mojang session check, replicated from
//! `ServerLoginPacketListenerImpl.handleKey` (the "User Authenticator" thread that calls
//! `server.services().sessionService().hasJoinedServer(name, digest, ip)`), backed by the
//! bundled `authlib` `JoinMinecraftServerRequest` / `HasJoinedMinecraftServerResponse`.
//!
//!  - digest = hex(SHA1(random4 || challenge4 || varint(0) || rsaEncryptedKey))
//!    (already computed in `crypt::hasJoined_digest`).
//!  - URL = https://sessionserver.mojang.com/session/minecraft/join?username={name}&serverId={digest}
//!    with `&ip={ip}` appended only when prevent-proxy-connections is on.
//!  - 200 -> ProfileResult { id (uuid), name, properties }; the profile's UUID replaces the
//!    offline UUID and login proceeds.
//!  - 401/403/other -> disconnect "multiplayer.disconnect.unverified_username".
//!  - network/auth-unavailable error -> "multiplayer.disconnect.authservers_down".

use serde::Deserialize;

/// Build the hasJoined URL exactly as authlib does.
pub fn build_join_url(name: &str, digest: &str, ip: Option<&str>) -> String {
    let base = format!(
        "https://sessionserver.mojang.com/session/minecraft/join?username={}&serverId={}",
        url_encode(name),
        url_encode(digest)
    );
    match ip {
        Some(ip) if !ip.is_empty() => format!("{}&ip={}", base, url_encode(ip)),
        _ => base,
    }
}

/// Minimal URL-encoding of the query values (authlib uses a URL-encoded query).
fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

#[derive(Debug, Deserialize)]
struct HasJoinedResponse {
    id: String,
    name: String,
    #[serde(default)]
    properties: Vec<serde_json::Value>,
}

pub struct VerifiedProfile {
    pub uuid: String,
    pub name: String,
}

/// Call the Mojang session endpoint. Returns the verified profile on 200.
pub async fn session_check(
    name: &str,
    digest: &str,
    ip: Option<&str>,
) -> Result<VerifiedProfile, SessionError> {
    let url = build_join_url(name, digest, ip);
    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|_| SessionError::Unavailable)?;
    let status = resp.status();
    if status.is_success() {
        let body: HasJoinedResponse = resp.json().await.map_err(|_| SessionError::Unavailable)?;
        Ok(VerifiedProfile { uuid: body.id, name: body.name })
    } else if status.as_u16() == 401 || status.as_u16() == 403 {
        Err(SessionError::Unverified)
    } else {
        Err(SessionError::Unavailable)
    }
}

pub enum SessionError {
    /// Invalid session (401/403) -> "multiplayer.disconnect.unverified_username"
    Unverified,
    /// Auth servers unreachable -> "multiplayer.disconnect.authservers_down"
    Unavailable,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_url_no_ip() {
        let url = build_join_url("Notch", "abc123", None);
        assert_eq!(
            url,
            "https://sessionserver.mojang.com/session/minecraft/join?username=Notch&serverId=abc123"
        );
    }

    #[test]
    fn join_url_with_ip() {
        let url = build_join_url("Notch", "abc123", Some("1.2.3.4"));
        assert!(url.ends_with("&ip=1.2.3.4"));
        assert!(url.starts_with("https://sessionserver.mojang.com/session/minecraft/join?username=Notch&serverId=abc123"));
    }

    #[test]
    fn url_encode_special() {
        assert_eq!(url_encode("a b+c"), "a%20b%2Bc");
        assert_eq!(url_encode("100%"), "100%25");
    }
}
