//! L5-506 configuration-phase packets (decompiled server-26.3.jar).
//!
//! The configuration stage has 9 registered packet types. Five are cleanly
//! byte-replicable and are modeled here; `registry_data` (the full
//! 0x07-registry sync) requires the vanilla datapack resources and is the
//! declared bounded boundary — the client handshake already covers the
//! brand/features/known-packs first group from L1, and this module adds the
//! remaining wire layouts:
//!
//! * `finish_configuration` (clientbound, unit) — zero payload bytes.
//! * `code_of_conduct` (clientbound) — [string UTF8].
//! * `select_known_packs` (clientbound) — [varint n][n × KnownPack];
//!   KnownPack = [string namespace][string id][string version].
//! * `reset_chat` (clientbound, unit) — zero payload bytes.
//! * `update_enabled_features` (clientbound) — [varint n][n × identifier].
//! * `serverbound finish_configuration` / `accept_code_of_conduct` /
//!   `select_known_packs` — the client→server mirrors of the same codecs.

use crate::protocol::{read_varint, write_varint};

fn write_string(buf: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    write_varint(buf, b.len() as u32);
    buf.extend_from_slice(b);
}
fn read_string(buf: &[u8], off: &mut usize) -> String {
    let len = read_varint(buf, off) as usize;
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    s
}

/// A known-pack triple (namespace, id, version), each a UTF8 string.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownPack {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

pub const VANILLA_ENABLED_FEATURES: &[&str] = &["minecraft:vanilla"];
pub const VANILLA_CORE_PACK_ID: &str = "core";

impl KnownPack {
    pub fn vanilla(id: &str, version: &str) -> Self {
        KnownPack { namespace: "minecraft".into(), id: id.into(), version: version.into() }
    }
}

pub fn write_known_pack(buf: &mut Vec<u8>, p: &KnownPack) {
    write_string(buf, &p.namespace);
    write_string(buf, &p.id);
    write_string(buf, &p.version);
}
pub fn read_known_pack(buf: &[u8], off: &mut usize) -> KnownPack {
    KnownPack {
        namespace: read_string(buf, off),
        id: read_string(buf, off),
        version: read_string(buf, off),
    }
}

// finish_configuration / reset_chat — unit (empty payload)
pub fn encode_finish_configuration() -> Vec<u8> {
    Vec::new()
}
pub fn decode_finish_configuration(buf: &[u8], off: &mut usize) {
    // nothing to read; advance nothing
    let _ = (buf, off);
}
pub fn encode_reset_chat() -> Vec<u8> {
    Vec::new()
}
pub fn decode_reset_chat(buf: &[u8], off: &mut usize) {
    let _ = (buf, off);
}

// code_of_conduct — [string]
pub fn encode_code_of_conduct(code: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write_string(&mut out, code);
    out
}
pub fn decode_code_of_conduct(buf: &[u8], off: &mut usize) -> String {
    read_string(buf, off)
}

// select_known_packs — [varint n][n × KnownPack]
pub fn encode_select_known_packs(packs: &[KnownPack]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, packs.len() as u32);
    for p in packs {
        write_known_pack(&mut out, p);
    }
    out
}
pub fn decode_select_known_packs(buf: &[u8], off: &mut usize) -> Vec<KnownPack> {
    let n = read_varint(buf, off) as usize;
    (0..n).map(|_| read_known_pack(buf, off)).collect()
}

// update_enabled_features — [varint n][n × identifier]
pub fn encode_update_enabled_features(features: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, features.len() as u32);
    for f in features {
        write_string(&mut out, f);
    }
    out
}
pub fn decode_update_enabled_features(buf: &[u8], off: &mut usize) -> Vec<String> {
    let n = read_varint(buf, off) as usize;
    (0..n).map(|_| read_string(buf, off)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_packets_are_empty() {
        assert!(encode_finish_configuration().is_empty());
        assert!(encode_reset_chat().is_empty());
        let mut off = 0;
        decode_finish_configuration(&[], &mut off);
        decode_reset_chat(&[], &mut off);
    }

    #[test]
    fn code_of_conduct_round_trip() {
        let buf = encode_code_of_conduct("https://aka.ms/minecraft-code-of-conduct");
        let mut off = 0;
        assert_eq!(decode_code_of_conduct(&buf, &mut off), "https://aka.ms/minecraft-code-of-conduct");
        assert_eq!(off, buf.len());
    }

    #[test]
    fn known_packs_round_trip() {
        let packs = vec![
            KnownPack::vanilla("worldgen/biome/plains", "26.3"),
            KnownPack { namespace: "datapack".into(), id: "test".into(), version: "1.0".into() },
        ];
        let buf = encode_select_known_packs(&packs);
        let mut off = 0;
        let out = decode_select_known_packs(&buf, &mut off);
        assert_eq!(out, packs);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn enabled_features_round_trip() {
        let feats = vec!["minecraft:trial".to_string(), "com.example:custom".to_string()];
        let buf = encode_update_enabled_features(&feats);
        let mut off = 0;
        assert_eq!(decode_update_enabled_features(&buf, &mut off), feats);
    }

    #[test]
    fn known_pack_vanilla_namespace() {
        let p = KnownPack::vanilla("foo", "bar");
        assert_eq!(p.namespace, "minecraft");
        assert_eq!(p.id, "foo");
        assert_eq!(p.version, "bar");
    }

    #[test]
    fn vanilla_server_sync_uses_official_feature_and_core_pack_names() {
        let features = VANILLA_ENABLED_FEATURES.iter().map(|name| (*name).to_string()).collect::<Vec<_>>();
        let feature_payload = encode_update_enabled_features(&features);
        let mut off = 0;
        assert_eq!(decode_update_enabled_features(&feature_payload, &mut off), vec!["minecraft:vanilla"]);
        assert_eq!(off, feature_payload.len());

        let packs = vec![KnownPack::vanilla(VANILLA_CORE_PACK_ID, crate::server::VERSION_NAME)];
        let pack_payload = encode_select_known_packs(&packs);
        let mut off = 0;
        let decoded = decode_select_known_packs(&pack_payload, &mut off);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].namespace, "minecraft");
        assert_eq!(decoded[0].id, "core");
        assert_eq!(decoded[0].version, "26.3");
        assert_eq!(off, pack_payload.len());
    }
}
