//! Server resource-pack negotiation (26.3), replicated from
//! `DedicatedServerProperties.getServerPackInfo`,
//! `MinecraftServer.ServerResourcePackInfo`, `ServerResourcePackConfigurationTask`,
//! `ClientboundResourcePackPushPacket` and
//! `ServerCommonPacketListenerImpl.handleResourcePackResponse`.
//!
//! Evidence:
//!  - Properties: `resource-pack` (URL), `resource-pack-sha1` (preferred hash),
//!    `resource-pack-hash` (deprecated fallback), `resource-pack-id` (UUID),
//!    `require-resource-pack` (bool), `resource-pack-prompt`.
//!  - `getServerPackInfo`: an empty URL means "no pack". A missing id derives
//!    `UUID.nameUUIDFromBytes(url)` (MD5-based v3 UUID); an unparsable id drops
//!    the pack. The hash falls back from `sha1` to `hash`, else empty.
//!  - `ClientboundResourcePackPushPacket` = `[uuid][url][hash(<=40)][required][optional prompt]`.
//!  - `ServerboundResourcePackPacket` = `[uuid][varint action ordinal]` with
//!    `SUCCESSFULLY_LOADED, DECLINED, FAILED_DOWNLOAD, ACCEPTED, DOWNLOADED,
//!    INVALID_URL, FAILED_RELOAD, DISCARDED`; `ACCEPTED`/`DOWNLOADED` are not
//!    terminal.
//!  - `handleResourcePackResponse`: `DECLINED` while the pack is required
//!    disconnects with `multiplayer.requiredTexturePrompt.disconnect`.

/// `ServerboundResourcePackPacket.Action` ordinals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourcePackAction {
    SuccessfullyLoaded,
    Declined,
    FailedDownload,
    Accepted,
    Downloaded,
    InvalidUrl,
    FailedReload,
    Discarded,
}

impl ResourcePackAction {
    pub fn from_ordinal(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::SuccessfullyLoaded,
            1 => Self::Declined,
            2 => Self::FailedDownload,
            3 => Self::Accepted,
            4 => Self::Downloaded,
            5 => Self::InvalidUrl,
            6 => Self::FailedReload,
            7 => Self::Discarded,
            _ => return None,
        })
    }

    /// `Action.isTerminal`: `ACCEPTED` and `DOWNLOADED` are progress reports.
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Accepted | Self::Downloaded)
    }
}

/// `MinecraftServer.ServerResourcePackInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerResourcePackInfo {
    pub id: u128,
    pub url: String,
    pub hash: String,
    pub required: bool,
    pub prompt: Option<String>,
}

/// Java `UUID.nameUUIDFromBytes` (MD5, version 3, IETF variant).
pub fn name_uuid_from_bytes(bytes: &[u8]) -> u128 {
    use md5::Md5;
    use sha1::Digest;
    let mut hasher = Md5::new();
    hasher.update(bytes);
    let mut digest = hasher.finalize();
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest);
    u128::from_be_bytes(bytes)
}

/// Java `UUID.fromString` for the canonical 36-character form.
pub fn parse_uuid(text: &str) -> Option<u128> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 { return None; }
    let mut hex = String::with_capacity(32);
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => { if *byte != b'-' { return None; } }
            _ => {
                if !byte.is_ascii_hexdigit() { return None; }
                hex.push(*byte as char);
            }
        }
    }
    u128::from_str_radix(&hex, 16).ok()
}

fn parse_bool(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "1")
}

/// `DedicatedServerProperties.getServerPackInfo`.
pub fn server_pack_info(properties: &std::collections::BTreeMap<String, String>)
    -> Option<ServerResourcePackInfo>
{
    let get = |key: &str| properties.get(key).map(String::as_str).unwrap_or("").trim();
    let url = get("resource-pack");
    if url.is_empty() { return None; }
    let sha1 = get("resource-pack-sha1");
    let legacy_hash = get("resource-pack-hash");
    let hash = if !sha1.is_empty() { sha1 } else { legacy_hash };
    let prompt = get("resource-pack-prompt");
    let prompt = (!prompt.is_empty()).then(|| prompt.to_string());
    let id = get("resource-pack-id");
    let id = if id.is_empty() {
        name_uuid_from_bytes(url.as_bytes())
    } else {
        parse_uuid(id)?
    };
    Some(ServerResourcePackInfo {
        id,
        url: url.to_string(),
        hash: hash.to_string(),
        required: parse_bool(get("require-resource-pack")),
        prompt,
    })
}

/// `ClientboundResourcePackPushPacket` body. `hash` is capped at
/// `MAX_HASH_LENGTH = 40`; the prompt is an optional trusted component, which
/// for a plain string is a `TAG_String` literal.
pub fn encode_push(info: &ServerResourcePackInfo) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + info.url.len() + info.hash.len());
    out.extend_from_slice(&info.id.to_be_bytes());
    crate::protocol::write_string(&mut out, &info.url);
    let hash: String = info.hash.chars().take(40).collect();
    crate::protocol::write_string(&mut out, &hash);
    out.push(u8::from(info.required));
    match &info.prompt {
        Some(prompt) => {
            out.push(1);
            out.push(8); // TAG_String
            let bytes = prompt.as_bytes();
            out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
            out.extend_from_slice(bytes);
        }
        None => out.push(0),
    }
    out
}

/// `ServerboundResourcePackPacket` body: `[uuid][varint action]`.
pub fn decode_response(payload: &[u8]) -> Option<(u128, ResourcePackAction)> {
    if payload.len() < 17 { return None; }
    let id = u128::from_be_bytes(payload.get(0..16)?.try_into().ok()?);
    let mut offset = 16usize;
    let mut value = 0u32;
    for shift in 0..5 {
        let byte = *payload.get(offset)?;
        offset += 1;
        if shift == 4 && (byte & 0x7f) > 0x0f { return None; }
        value |= u32::from(byte & 0x7f) << (7 * shift);
        if byte & 0x80 == 0 {
            if offset != payload.len() { return None; }
            return ResourcePackAction::from_ordinal(value).map(|action| (id, action));
        }
    }
    None
}

/// `handleResourcePackResponse`: a decline of a required pack disconnects.
pub fn decline_is_fatal(info: Option<&ServerResourcePackInfo>, action: ResourcePackAction) -> bool {
    action == ResourcePackAction::Declined && info.is_some_and(|info| info.required)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn props(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
    }

    #[test]
    fn properties_derive_the_native_pack_info() {
        assert_eq!(server_pack_info(&props(&[])), None, "no url means no pack");
        let info = server_pack_info(&props(&[
            ("resource-pack", "https://example.invalid/pack.zip"),
            ("resource-pack-sha1", "0123456789abcdef0123456789abcdef01234567"),
            ("require-resource-pack", "true"),
            ("resource-pack-prompt", "Please accept"),
        ])).unwrap();
        assert_eq!(info.url, "https://example.invalid/pack.zip");
        assert_eq!(info.hash.len(), 40);
        assert!(info.required);
        assert_eq!(info.prompt.as_deref(), Some("Please accept"));
        // A missing id derives UUID.nameUUIDFromBytes(url); the same URL always
        // produces the same id, and it is a v3 UUID.
        let derived = info.id;
        assert_eq!(derived >> 76 & 0xf, 3, "version 3");
        assert_eq!(derived >> 62 & 0x3, 2, "IETF variant");
        assert_eq!(name_uuid_from_bytes(b"https://example.invalid/pack.zip"), derived);
        // The deprecated hash is the fallback, and sha1 wins when both exist.
        let legacy = server_pack_info(&props(&[
            ("resource-pack", "https://a.invalid/p.zip"),
            ("resource-pack-hash", "deadbeef"),
        ])).unwrap();
        assert_eq!(legacy.hash, "deadbeef");
        let both = server_pack_info(&props(&[
            ("resource-pack", "https://a.invalid/p.zip"),
            ("resource-pack-sha1", "cafebabe"),
            ("resource-pack-hash", "deadbeef"),
        ])).unwrap();
        assert_eq!(both.hash, "cafebabe");
        // An explicit id is honored; an unparsable one drops the pack.
        let explicit = server_pack_info(&props(&[
            ("resource-pack", "https://a.invalid/p.zip"),
            ("resource-pack-id", "123e4567-e89b-12d3-a456-426614174000"),
        ])).unwrap();
        assert_eq!(explicit.id, 0x123e4567e89b12d3a456426614174000);
        assert_eq!(server_pack_info(&props(&[
            ("resource-pack", "https://a.invalid/p.zip"),
            ("resource-pack-id", "not-a-uuid"),
        ])), None);
    }

    #[test]
    fn push_and_response_round_trip() {
        let info = ServerResourcePackInfo {
            id: 0x123e4567e89b12d3a456426614174000,
            url: "https://a.invalid/p.zip".into(),
            hash: "cafebabe".into(),
            required: true,
            prompt: None,
        };
        let push = encode_push(&info);
        assert_eq!(&push[0..16], &info.id.to_be_bytes());
        assert_eq!(push[push.len() - 1], 0, "no prompt");
        let mut offset = 16;
        let url = crate::protocol::read_string(&push, &mut offset);
        assert_eq!(url, info.url);
        assert_eq!(crate::protocol::read_string(&push, &mut offset), "cafebabe");
        assert_eq!(push[offset], 1, "required");

        let mut payload = info.id.to_be_bytes().to_vec();
        payload.push(1); // DECLINED
        assert_eq!(decode_response(&payload), Some((info.id, ResourcePackAction::Declined)));
        payload.pop();
        payload.push(0);
        assert_eq!(decode_response(&payload), Some((info.id, ResourcePackAction::SuccessfullyLoaded)));
        payload.push(0);
        assert_eq!(decode_response(&payload), None, "trailing bytes are rejected");
        assert_eq!(decode_response(&[0u8; 16]), None, "missing action");
        let mut bad = info.id.to_be_bytes().to_vec();
        bad.push(8);
        assert_eq!(decode_response(&bad), None, "unknown action ordinal");

        assert!(ResourcePackAction::Accepted.is_terminal() == false);
        assert!(ResourcePackAction::Downloaded.is_terminal() == false);
        assert!(ResourcePackAction::SuccessfullyLoaded.is_terminal());
        assert!(decline_is_fatal(Some(&info), ResourcePackAction::Declined));
        assert!(!decline_is_fatal(Some(&info), ResourcePackAction::SuccessfullyLoaded));
        let optional = ServerResourcePackInfo { required: false, ..info.clone() };
        assert!(!decline_is_fatal(Some(&optional), ResourcePackAction::Declined));
        assert!(!decline_is_fatal(None, ResourcePackAction::Declined));
    }
}
