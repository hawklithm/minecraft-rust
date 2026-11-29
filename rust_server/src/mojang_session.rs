//! Native authlib10 resolves SESSION/verify from the discovery document.
const DISCOVERY: &str = "https://discovery.minecraftservices.com/minecraft/client";

pub struct VerifiedProfile { pub uuid: [u8; 16], pub name: String }
#[derive(Debug, PartialEq, Eq)]
pub enum SessionError { Unverified, Unavailable }

async fn json(mut response: reqwest::Response) -> Result<serde_json::Value, SessionError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| SessionError::Unavailable)? {
        if bytes.len().saturating_add(chunk.len()) > 1024 * 1024 { return Err(SessionError::Unavailable); }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| SessionError::Unavailable)
}

fn verification_endpoint(discovery: &serde_json::Value) -> Result<reqwest::Url, SessionError> {
    if discovery.get("environment").and_then(|v| v.as_str()) == Some("offline") {
        return Err(SessionError::Unavailable);
    }
    let uri = discovery.pointer("/discovery/session/endpoints/verify/uri")
        .and_then(|v| v.as_str()).ok_or(SessionError::Unavailable)?;
    let url = reqwest::Url::parse(uri).map_err(|_| SessionError::Unavailable)?;
    if url.scheme() != "https" || url.host_str().is_none() { return Err(SessionError::Unavailable); }
    Ok(url)
}

fn verified_profile(body: &serde_json::Value, requested_name: &str) -> Result<VerifiedProfile, SessionError> {
    let uuid = body.get("id").and_then(|v| v.as_str())
        .and_then(component_core::login_crypto::profile_uuid).ok_or(SessionError::Unverified)?;
    // Native authlib10 retains the requested name, not a JSON name field.
    // shortcut: properties are omitted; retain them when implementing profile tracking.
    Ok(VerifiedProfile { uuid, name: requested_name.into() })
}

pub async fn session_check(name: &str, digest: &str, ip: Option<&str>) -> Result<VerifiedProfile, SessionError> {
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none()).build().map_err(|_| SessionError::Unavailable)?;
    let response = client.get(DISCOVERY).send().await.map_err(|_| SessionError::Unavailable)?;
    if !response.status().is_success() { return Err(SessionError::Unavailable); }
    let mut url = verification_endpoint(&json(response).await?)?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("username", name).append_pair("serverId", digest);
        if let Some(ip) = ip { query.append_pair("ip", ip); }
    }
    let response = client.get(url).send().await.map_err(|_| SessionError::Unavailable)?;
    match response.status().as_u16() {
        204 | 401 | 403 | 404 => Err(SessionError::Unverified),
        200 => verified_profile(&json(response).await?, name),
        _ => Err(SessionError::Unavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_service_uses_discovered_verification_and_verified_identity() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../component_core/data/login_crypto_26_3.json")).unwrap();
        assert_eq!(verification_endpoint(&fixture["native_discovery_shape"]).unwrap().as_str(), "https://example.invalid/verify");
        assert!(verification_endpoint(&serde_json::json!({"environment":"offline"})).is_err());
        let body = serde_json::json!({"id":"11111111222233334444555555555555","name":"Ignored"});
        let profile = verified_profile(&body, "NativeName").unwrap();
        assert_eq!(profile.name, "NativeName");
        assert_eq!(profile.uuid, [0x11,0x11,0x11,0x11,0x22,0x22,0x33,0x33,0x44,0x44,0x55,0x55,0x55,0x55,0x55,0x55]);
        assert_eq!(verified_profile(&serde_json::json!({"id":"invalid"}), "Name").err(), Some(SessionError::Unverified));
    }
}
