//! The authorized launcher session is supplied by the caller's environment;
//! access tokens are used only for the Native SESSION/join HTTPS request.
use sha1::{Digest, Sha1};

pub(crate) struct OnlineSession {
    access_token: String,
    pub uuid: [u8; 16],
    pub name: String,
}

impl OnlineSession {
    pub fn from_environment() -> Option<Self> {
        let access_token = std::env::var("MC_ACCESS_TOKEN").ok()?;
        let uuid = component_core::login_crypto::profile_uuid(&std::env::var("MC_PROFILE_UUID").ok()?)?;
        let name = std::env::var("MC_PROFILE_NAME").ok()?;
        if access_token.is_empty() || name.is_empty() || name.len() > 16
            || name.bytes().any(|b| b <= 32 || b >= 127) { return None; }
        Some(Self { access_token, uuid, name })
    }

    fn join_body(&self, digest: &str) -> serde_json::Value {
        serde_json::json!({"accessToken":self.access_token,"selectedProfile":hex::encode(self.uuid),"serverId":digest})
    }

    pub async fn join(&self, digest: &str) -> Result<(), &'static str> {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none()).build().map_err(|_| "Authentication service is unavailable")?;
        let mut response = client.get("https://discovery.minecraftservices.com/minecraft/client")
            .send().await.map_err(|_| "Authentication service is unavailable")?;
        if !response.status().is_success() { return Err("Authentication service is unavailable"); }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "Authentication service is unavailable")? {
            if bytes.len().saturating_add(chunk.len()) > 1024 * 1024 { return Err("Invalid authentication service response"); }
            bytes.extend_from_slice(&chunk);
        }
        let discovery: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid authentication service response")?;
        let endpoint = join_endpoint(&discovery)?;
        let status = client.post(endpoint).json(&self.join_body(digest)).send().await
            .map_err(|_| "Authentication service is unavailable")?.status();
        if status.is_success() { Ok(()) }
        else if matches!(status.as_u16(), 401 | 403) { Err("The Minecraft session is invalid or expired") }
        else { Err("Authentication service is unavailable") }
    }
}

fn join_endpoint(discovery: &serde_json::Value) -> Result<reqwest::Url, &'static str> {
    if discovery.get("environment").and_then(|v| v.as_str()) == Some("offline") {
        return Err("Authentication service is unavailable");
    }
    let uri = discovery.pointer("/discovery/session/endpoints/join/uri")
        .and_then(|v| v.as_str()).ok_or("Authentication service is unavailable")?;
    let url = reqwest::Url::parse(uri).map_err(|_| "Invalid authentication service endpoint")?;
    if url.scheme() != "https" || url.host_str().is_none() { return Err("Invalid authentication service endpoint"); }
    Ok(url)
}

pub(crate) fn session_digest(server_id: &str, shared: &[u8; 16], public_key: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(server_id.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect::<Vec<_>>());
    hash.update(shared);
    hash.update(public_key);
    let digest = hash.finalize();
    let value = rsa::BigUint::from_bytes_be(&digest);
    if digest[0] & 0x80 != 0 { format!("-{:x}", (rsa::BigUint::from(1u8) << 160usize) - value) }
    else { format!("{value:x}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_session_hash_and_authorized_join_body() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../component_core/data/login_crypto_26_3.json")).unwrap();
        let key: [u8; 16] = hex::decode(fixture["shared_secret"].as_str().unwrap()).unwrap().try_into().unwrap();
        let public = hex::decode(fixture["public_spki"].as_str().unwrap()).unwrap();
        for row in fixture["session_hashes"].as_array().unwrap() {
            assert_eq!(session_digest(row["server_id"].as_str().unwrap(), &key, &public), row["signed_hash"].as_str().unwrap());
        }
        let session = OnlineSession { access_token: "synthetic-test-token".into(), uuid: [0x11; 16], name: "LocalTest".into() };
        assert_eq!(session.join_body("-abc"), fixture["native_join_request"]);
        assert_eq!(join_endpoint(&fixture["native_discovery_shape"]).unwrap().as_str(), "https://example.invalid/join");
        assert!(join_endpoint(&serde_json::json!({"environment":"offline"})).is_err());
    }
}
