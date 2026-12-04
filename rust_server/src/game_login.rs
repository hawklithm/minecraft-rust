//! Game-phase login first-batch packets (E45), replicated from the decompiled
//! server-26.3.jar clientbound `login` / `set_default_spawn_position` /
//! `player_info_update` StreamCodecs.
//!
//! Evidence (work/FINDINGS_LEDGER.md E45):
//!  - `ClientboundLoginPacket` (CB id 46): `[int playerId][bool hardcore]
//!    [set<ResourceKey<DIMENSION>>][varint maxPlayers][varint chunkRadius]
//!    [varint simulationDistance][bool reducedDebugInfo][bool showDeathScreen]
//!    [bool doLimitedCrafting][CommonPlayerSpawnInfo][bool onlineMode]
//!    [bool enforcesSecureChat]`.
//!  - `CommonPlayerSpawnInfo`: `[DimensionType holder (raw registry varint)]
//!    [ResourceKey<DIMENSION> identifier][long seed][GameType varint]
//!    [Optional<GameType> varint, 0 empty / id+1 present][bool isDebug][bool isFlat]
//!    [Optional<GlobalPos>][int portalCooldown][int seaLevel]`.
//!  - `set_default_spawn_position` (CB id 88) carries a `LevelData.RespawnData`:
//!    `[GlobalPos][float yaw BE][float pitch BE]`.
//!  - `player_info_update` (CB id 66) reuses the L5-504 entry codec
//!    (`player_sync::encode_player_info_update`).
//!
//! `DimensionType.STREAM_CODEC` uses `holderRegistry`, which writes the raw
//! registry id; the configured registry packet binds `minecraft:overworld` at id 0.
//! `Optional<GameType>` uses `OPTIONAL_VAR_INT`: 0 means empty and id+1 means
//! present. `ResourceKey` is a length-prefixed identifier.
//! `BlockPos.STREAM_CODEC` = `FriendlyByteBuf.writeBlockPos` → `pos.asLong()`
//! written as a **raw 8-byte BE long** (FriendlyByteBuf.java L299-310), with
//! 26.3 bit widths X26@38 / Y12@0 / Z26@12 (BlockPos.java L55-61,119-122).
//! E45 originally emitted a varint64 with a different (wrong) layout; E63
//! unified this encoder with `block_interaction::write_block_pos`.
//! `Optional<T>` is a 0/1 presence flag then the value.

use crate::protocol as p;

fn write_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn write_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn write_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn write_bool(out: &mut Vec<u8>, b: bool) {
    out.push(b as u8);
}
/// ResourceKey: a length-prefixed UTF-8 identifier.
fn write_identifier(out: &mut Vec<u8>, s: &str) {
    p::write_string(out, s);
}
/// `FriendlyByteBuf.writeBlockPos` = `output.writeLong(pos.asLong())`.
/// Single source of truth: the same codec as every CB 9 / SB player_action.
fn write_block_pos(out: &mut Vec<u8>, x: i32, y: i32, z: i32) {
    crate::block_interaction::write_block_pos(out, (x, y, z));
}
/// GlobalPos: [dimension ResourceKey][BlockPos packed].
fn write_global_pos(out: &mut Vec<u8>, dim: &str, x: i32, y: i32, z: i32) {
    write_identifier(out, dim);
    write_block_pos(out, x, y, z);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnMetadata {
    pub is_flat: bool,
    pub sea_level: i32,
}

impl Default for SpawnMetadata {
    fn default() -> Self {
        Self { is_flat: false, sea_level: crate::terrain::DimensionProfile::OVERWORLD.sea_level }
    }
}

impl SpawnMetadata {
    pub fn for_dimension(plan: &crate::worldgen_plan::WorldgenPlan, dimension: crate::storage::DimensionKey) -> Self {
        match dimension {
            crate::storage::DimensionKey::Overworld => Self { is_flat: plan.is_flat(), sea_level: plan.sea_level() },
            crate::storage::DimensionKey::TheNether => Self { is_flat: false, sea_level: crate::terrain::DimensionProfile::THE_NETHER.sea_level },
            crate::storage::DimensionKey::TheEnd => Self { is_flat: false, sea_level: crate::terrain::DimensionProfile::THE_END.sea_level },
        }
    }
}

/// `CommonPlayerSpawnInfo.STREAM_CODEC`（`CommonPlayerSpawnInfo.java:20-44`）：
/// `[DimensionType holder][ResourceKey<DIMENSION>][long seed][GameType][Optional<GameType>]
///  [bool isDebug][bool isFlat][Optional<GlobalPos> lastDeathLocation][int portalCooldown][int seaLevel]`。
///
/// CB 75 `respawn` 要复用同一段（`ClientboundRespawnPacket` = spawnInfo + byte）。
pub fn encode_common_player_spawn_info(
    seed: i64,
    game_mode: u8,
    last_death: Option<(i32, i32, i32)>,
    metadata: SpawnMetadata,
) -> Vec<u8> {
    encode_common_player_spawn_info_global(seed, game_mode,
        last_death.map(|pos| ("minecraft:overworld", pos)), metadata)
}

pub fn encode_common_player_spawn_info_global(
    seed: i64, game_mode: u8, last_death: Option<(&str, (i32, i32, i32))>, metadata: SpawnMetadata,
) -> Vec<u8> {
    encode_common_player_spawn_info_for_dimension(seed, game_mode, last_death, metadata,
        crate::storage::DimensionKey::Overworld, 0)
}

fn encode_common_player_spawn_info_for_dimension(
    seed: i64, game_mode: u8, last_death: Option<(&str,(i32,i32,i32))>, metadata: SpawnMetadata,
    dimension: crate::storage::DimensionKey, dimension_type_id: u32,
) -> Vec<u8> {
    let mut c = Vec::new();
    p::write_varint(&mut c, dimension_type_id);
    write_identifier(&mut c, dimension.as_resource_location());
    write_i64(&mut c, seed);
    // GameType.STREAM_CODEC = varint ordinal.
    p::write_varint(&mut c, game_mode as u32);
    // GameType.OPTIONAL_STREAM_CODEC: empty is varint 0; present is id + 1.
    p::write_varint(&mut c, 0);
    write_bool(&mut c, false); // isDebug
    write_bool(&mut c, metadata.is_flat);
    // Optional<GlobalPos> lastDeathLocation
    match last_death {
        Some((dimension, (x, y, z))) => {
            write_bool(&mut c, true);
            write_identifier(&mut c, dimension);
            // BlockPos = Y12@0 | Z26@12 | X26@38（E63）
            let packed: u64 = ((y as u64 & 0xFFF)
                | ((z as u64 & 0x3FF_FFFF) << 12)
                | ((x as u64 & 0x3FF_FFFF) << 38)) as u64;
            write_i64(&mut c, packed as i64);
        }
        None => write_bool(&mut c, false),
    }
    // E94/T2: both are `ByteBufCodecs.VAR_INT`, NOT 4-byte ints. Writing i32
    // here produced exactly 6 extra bytes (3+3) and the vanilla client
    // rejected CB 50 with "found 6 bytes extra whilst reading login".
    p::write_varint(&mut c, 0); // portalCooldown
    p::write_varint(&mut c, metadata.sea_level as u32);
    c
}

fn dimension_type_id(context: &component_core::registry_context::RegistryContext,
    dimension: crate::storage::DimensionKey) -> Result<u32,String> {
    let name=dimension.as_resource_location();
    match context.entries("minecraft:dimension_type") {
        Some(_) => context.id_by_registry("minecraft:dimension_type",name)
            .ok_or_else(|| format!("dimension type {name} is missing from the connection registry")),
        // The legacy test profile has no dimension packet and historically uses id 0.
        None if dimension == crate::storage::DimensionKey::Overworld => Ok(0),
        None => Err(format!("dimension type registry is missing for {name}")),
    }
}

pub fn encode_respawn_for_dimension(seed:i64, game_mode:u8, last_death:Option<(&str,(i32,i32,i32))>,
    data_to_keep:u8, metadata:SpawnMetadata, dimension:crate::storage::DimensionKey,
    context:&component_core::registry_context::RegistryContext) -> Result<Vec<u8>,String> {
    let id=dimension_type_id(context,dimension)?;
    let mut out=encode_common_player_spawn_info_for_dimension(seed,game_mode,last_death,metadata,dimension,id);
    out.push(data_to_keep); Ok(out)
}

/// CB 75 `respawn`：`[CommonPlayerSpawnInfo][byte dataToKeep]`。
///
/// `dataToKeep` 位：`1 KEEP_ATTRIBUTE_MODIFIERS`、`2 KEEP_ENTITY_DATA`
/// （`ClientboundRespawnPacket.java:23-25`）。死亡重生用 0（全部重置）。
pub fn encode_respawn(
    seed: i64,
    game_mode: u8,
    last_death: Option<(i32, i32, i32)>,
    data_to_keep: u8,
    metadata: SpawnMetadata,
) -> Vec<u8> {
    let mut out = encode_common_player_spawn_info(seed, game_mode, last_death, metadata);
    out.push(data_to_keep);
    out
}

pub fn encode_respawn_global(
    seed: i64, game_mode: u8, last_death: Option<(&str, (i32, i32, i32))>,
    data_to_keep: u8, metadata: SpawnMetadata,
) -> Vec<u8> {
    let mut out = encode_common_player_spawn_info_global(seed, game_mode, last_death, metadata);
    out.push(data_to_keep);
    out
}

/// `login` first batch (CB id 46).
pub fn encode_login(
    player_id: i32,
    seed: i64,
    game_mode: u8,
    hardcore: bool,
    metadata: SpawnMetadata,
) -> Vec<u8> {
    encode_login_with_last_death(player_id, seed, game_mode, hardcore, metadata, None)
}

pub fn encode_login_with_last_death(
    player_id: i32, seed: i64, game_mode: u8, hardcore: bool, metadata: SpawnMetadata,
    last_death: Option<(&str, (i32, i32, i32))>,
) -> Vec<u8> {
    encode_login_packet(player_id,seed,game_mode,hardcore,metadata,last_death,
        crate::storage::DimensionKey::Overworld,0)
}

pub fn encode_login_for_dimension(player_id:i32, seed:i64, game_mode:u8, hardcore:bool,
    metadata:SpawnMetadata, last_death:Option<(&str,(i32,i32,i32))>, dimension:crate::storage::DimensionKey,
    context:&component_core::registry_context::RegistryContext) -> Result<Vec<u8>,String> {
    Ok(encode_login_packet(player_id,seed,game_mode,hardcore,metadata,last_death,dimension,dimension_type_id(context,dimension)?))
}

fn encode_login_packet(player_id:i32,seed:i64,game_mode:u8,hardcore:bool,metadata:SpawnMetadata,
    last_death:Option<(&str,(i32,i32,i32))>,dimension:crate::storage::DimensionKey, dimension_type_id:u32) -> Vec<u8> {
    let mut b = Vec::new();
    write_i32(&mut b, player_id);
    write_bool(&mut b, hardcore);
    // The supported world set consists of all three vanilla dimensions.
    p::write_varint(&mut b, 3);
    for key in [crate::storage::DimensionKey::Overworld, crate::storage::DimensionKey::TheNether, crate::storage::DimensionKey::TheEnd] {
        write_identifier(&mut b, key.as_resource_location());
    }
    p::write_varint(&mut b, 20); // maxPlayers
    p::write_varint(&mut b, 5); // chunkRadius
    p::write_varint(&mut b, 10); // simulationDistance
    write_bool(&mut b, false); // reducedDebugInfo
    write_bool(&mut b, true); // showDeathScreen
    write_bool(&mut b, false); // doLimitedCrafting
    b.extend_from_slice(&encode_common_player_spawn_info_for_dimension(seed, game_mode, last_death, metadata, dimension, dimension_type_id));
    write_bool(&mut b, false); // onlineMode (offline server)
    write_bool(&mut b, false); // enforcesSecureChat
    b
}

/// `set_default_spawn_position` first batch (CB id 88): a `LevelData.RespawnData`.
pub fn encode_set_default_spawn_position(spawn: &crate::storage::SharedSpawn) -> Vec<u8> {
    let mut b = Vec::new();
    // ResourceKey's stream codec writes its canonical ResourceLocation id.
    let dimension = component_core::identifier::canonical(&spawn.dimension)
        .expect("CB88 SharedSpawn dimension must be a valid identifier");
    write_global_pos(&mut b, &dimension, spawn.x, spawn.y, spawn.z);
    write_f32(&mut b, spawn.yaw);
    write_f32(&mut b, spawn.pitch);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_and_respawn_use_connection_dimension_registry() {
        use crate::storage::DimensionKey;
        let mut registry = component_core::registry_context::RegistryContext::default();
        let mut frame = Vec::new();
        p::write_string(&mut frame, "minecraft:dimension_type");
        p::write_varint(&mut frame, 3);
        for name in ["minecraft:the_nether", "minecraft:overworld", "minecraft:the_end"] {
            p::write_string(&mut frame, name);
            frame.push(0);
        }
        registry.observe_registry_data(&frame).unwrap();
        let metadata = SpawnMetadata::default();
        for (dimension, id) in [(DimensionKey::Overworld, 1), (DimensionKey::TheNether, 0), (DimensionKey::TheEnd, 2)] {
            let login = encode_login_for_dimension(4, 42, 0, false, metadata, None, dimension, &registry).unwrap();
            let mut offset = 5;
            assert_eq!(p::read_varint(&login, &mut offset), 3);
            for name in ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"] {
                assert_eq!(p::read_string(&login, &mut offset), name);
            }
            for _ in 0..3 { p::read_varint(&login, &mut offset); }
            offset += 3;
            assert_eq!(p::read_varint(&login, &mut offset), id);
            assert_eq!(p::read_string(&login, &mut offset), dimension.as_resource_location());
            let respawn = encode_respawn_for_dimension(42, 0, None, 0, metadata, dimension, &registry).unwrap();
            let mut offset = 0;
            assert_eq!(p::read_varint(&respawn, &mut offset), id);
            assert_eq!(p::read_string(&respawn, &mut offset), dimension.as_resource_location());
        }
        let empty = component_core::registry_context::RegistryContext::default();
        assert!(encode_login_for_dimension(4, 42, 0, false, metadata, None, DimensionKey::TheEnd, &empty).is_err());
        assert_eq!(dimension_type_id(&empty, DimensionKey::Overworld).unwrap(), 0);
        let native = crate::inventory::native_component_context();
        assert_eq!(dimension_type_id(&native, DimensionKey::Overworld).unwrap(), 0);
        assert_eq!(dimension_type_id(&native, DimensionKey::TheEnd).unwrap(), 2);
        assert_eq!(dimension_type_id(&native, DimensionKey::TheNether).unwrap(), 3);
    }

    #[test]
    fn login_and_respawn_encode_last_death_in_its_original_dimension() {
        let metadata = SpawnMetadata::default();
        for dimension in ["minecraft:the_nether", "minecraft:the_end"] {
            let death = Some((dimension, (-12, 65, 23)));
            let login = encode_login_with_last_death(1, 42, 0, false, metadata, death);
            let respawn = encode_respawn_global(42, 0, death, 0, metadata);
            assert!(login.windows(dimension.len()).any(|bytes| bytes == dimension.as_bytes()));
            assert!(respawn.windows(dimension.len()).any(|bytes| bytes == dimension.as_bytes()));
        }
    }

    #[test]
    fn login_packet_layout_is_structurally_correct() {
        let b = encode_login(1, 42, 0, false, SpawnMetadata::default());
        let mut off = 0usize;
        // int playerId
        let pid = i32::from_be_bytes(b[off..off + 4].try_into().unwrap());
        off += 4;
        assert_eq!(pid, 1);
        // bool hardcore
        assert_eq!(b[off], 0);
        off += 1;
        // levels set count
        let n = p::read_varint(&b, &mut off);
        assert_eq!(n, 3);
        for dim in ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"] {
            assert_eq!(p::read_string(&b, &mut off),dim);
        }
        // maxPlayers / chunkRadius / simulationDistance
        assert_eq!(p::read_varint(&b, &mut off), 20);
        assert_eq!(p::read_varint(&b, &mut off), 5);
        assert_eq!(p::read_varint(&b, &mut off), 10);
    }

    fn login_game_mode(bytes: &[u8]) -> u32 {
        let mut off = 4 + 1;
        assert_eq!(p::read_varint(bytes, &mut off), 3);
        for dim in ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"] {
            assert_eq!(p::read_string(bytes, &mut off),dim);
        }
        for expected in [20, 5, 10] {
            assert_eq!(p::read_varint(bytes, &mut off), expected);
        }
        off += 3; // reducedDebugInfo, showDeathScreen, doLimitedCrafting
        assert_eq!(p::read_varint(bytes, &mut off), 0); // raw overworld holder id
        assert_eq!(p::read_string(bytes, &mut off), "minecraft:overworld");
        off += 8; // seed
        p::read_varint(bytes, &mut off)
    }

    #[test]
    fn login_packet_carries_authoritative_survival_and_creative_modes() {
        assert_eq!(login_game_mode(&encode_login(1, 42, 0, false, SpawnMetadata::default())), 0);
        assert_eq!(login_game_mode(&encode_login(1, 42, 1, false, SpawnMetadata::default())), 1);
    }

    #[test]
    fn common_spawn_info_uses_native_holder_and_optional_game_type_ids() {
        let common = encode_common_player_spawn_info(42, 0, None, SpawnMetadata::default());
        let mut off = 0usize;
        assert_eq!(p::read_varint(&common, &mut off), 0); // raw dimension holder id
        assert_eq!(p::read_string(&common, &mut off), "minecraft:overworld");
        off += 8; // seed
        assert_eq!(p::read_varint(&common, &mut off), 0); // current GameType
        assert_eq!(p::read_varint(&common, &mut off), 0); // Optional<GameType>::None
        assert_eq!(&common[off..off + 3], &[0, 0, 0]); // isDebug, isFlat, no death pos
        off += 3;
        assert_eq!(p::read_varint(&common, &mut off), 0); // portal cooldown
        assert_eq!(p::read_varint(&common, &mut off), 63); // 26.3 overworld noise_settings.sea_level
        assert_eq!(off, common.len());

        let respawn = encode_respawn(42, 0, None, 0, SpawnMetadata::default());
        assert_eq!(&respawn[..common.len()], common.as_slice());
        assert_eq!(respawn[common.len()], 0);
    }

    #[test]
    fn flat_spawn_metadata_keeps_overworld_holder_and_native_sea_level() {
        let metadata = SpawnMetadata { is_flat: true, sea_level: -63 };
        let login = encode_login(7, 123, 1, true, metadata);
        let mut off = 4;
        assert_eq!(login[off], 1);
        off += 1;
        assert_eq!(p::read_varint(&login, &mut off), 3);
        for dim in ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"] {
            assert_eq!(p::read_string(&login, &mut off),dim);
        }
        for expected in [20, 5, 10] {
            assert_eq!(p::read_varint(&login, &mut off), expected);
        }
        off += 3;
        assert_eq!(p::read_varint(&login, &mut off), 0);
        assert_eq!(p::read_string(&login, &mut off), "minecraft:overworld");
        assert_eq!(i64::from_be_bytes(login[off..off + 8].try_into().unwrap()), 123);
        off += 8;
        assert_eq!(p::read_varint(&login, &mut off), 1);
        assert_eq!(p::read_varint(&login, &mut off), 0);
        assert_eq!(&login[off..off + 3], &[0, 1, 0]);
        off += 3;
        assert_eq!(p::read_varint(&login, &mut off), 0);
        assert_eq!(p::read_varint(&login, &mut off) as i32, -63);
        assert_eq!(off, login.len() - 2);
    }

    #[test]
    fn spawn_position_is_globalpos_plus_two_floats() {
        let b = encode_set_default_spawn_position(&crate::storage::SharedSpawn::default());
        // [VarInt len + "minecraft:overworld"] [BlockPos 8B] [f32 yaw] [f32 pitch]
        assert_eq!(b.len(), 20 + 8 + 4 + 4);
        let mut off = 0usize;
        let dim = p::read_string(&b, &mut off);
        assert_eq!(dim, "minecraft:overworld");
        // Native RespawnData.DEFAULT is BlockPos.ZERO.
        let packed = u64::from_be_bytes(b[off..off + 8].try_into().unwrap());
        off += 8;
        assert_eq!(packed, 0);
        assert_eq!(crate::block_interaction::unpack_block_pos(packed), (0, 0, 0));
        let yaw = f32::from_be_bytes(b[off..off + 4].try_into().unwrap());
        off += 4;
        let pitch = f32::from_be_bytes(b[off..off + 4].try_into().unwrap());
        off += 4;
        assert_eq!((yaw, pitch), (0.0, 0.0));
        assert_eq!(off, b.len());
    }

    #[test]
    fn block_pos_zero_is_eight_zero_bytes() {
        let mut out = Vec::new();
        write_block_pos(&mut out, 0, 0, 0);
        assert_eq!(out, vec![0u8; 8]);
    }

    #[test]
    fn spawn_pos_codec_matches_every_other_block_pos_writer() {
        let mut spawn = Vec::new();
        write_block_pos(&mut spawn, 7, 63, -9);
        let mut shared = Vec::new();
        crate::block_interaction::write_block_pos(&mut shared, (7, 63, -9));
        assert_eq!(spawn, shared);
        let mut off = 0;
        assert_eq!(
            crate::block_interaction::unpack_block_pos_from_bytes(&spawn, &mut off),
            Some((7, 63, -9))
        );
    }
}
