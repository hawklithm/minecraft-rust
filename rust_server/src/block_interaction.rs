//! S1 block interaction (E55): the server-side block dig / place / drop
//! runtime, replicated from the decompiled server-26.3.jar.
//!
//! Evidence (work/FINDINGS_LEDGER.md E55):
//!  - serverbound `player_action` (SB id 36, ServerboundPlayerActionPacket):
//!    `[varint Action ordinal][BlockPos = raw 8-byte BE long][u8 Direction
//!    3D data value][varint sequence]`. Action ordinals: 0 START_DESTROY_BLOCK,
//!    1 CHANGE_DESTROY_DIRECTION, 2 ABORT_DESTROY_BLOCK, 3 STOP_DESTROY_BLOCK,
//!    4 DROP_ALL_ITEMS, 5 DROP_ITEM, 6 RELEASE_USE_ITEM,
//!    7 SWAP_ITEM_WITH_OFFHAND, 8 STAB.
//!  - serverbound `use_item_on` (SB id 59, ServerboundUseItemOnPacket):
//!    `[varint hand][BlockHitResult][varint sequence]` where BlockHitResult =
//!    `[BlockPos][Direction varint][f32 clickX/Y/Z relative to the block corner,
//!    BE][bool inside][bool worldBorderHit]`.
//!  - 26.3 BlockPos packing (BlockPos.java L55-61 + L119-122, FriendlyByteBuf
//!    .java L299-310): `Level.MAX_LEVEL_SIZE = 30000000` →
//!    `smallestEncompassingPowerOfTwo = 2^25` → `Mth.log2 = 25` →
//!    `PACKED_HORIZONTAL_LENGTH = 1 + 25 = 26`, `PACKED_Y_LENGTH = 64 - 52 = 12`;
//!    `asLong = (x & 2^26-1) << 38 | (y & 2^12-1) << 0 | (z & 2^26-1) << 12`
//!    (Y lowest, then Z, then X), emitted as a **raw 8-byte BE long**, not a
//!    varint. E55 had an off-by-one in `log2(2^25)` and used `27/10/37`; E63
//!    corrects it here, in `game_login.rs`, in the client and in every Python
//!    mirror (see FINDINGS_LEDGER.md E63).
//!  - clientbound replies: `block_changed_ack` (CB 5, varint sequence —
//!    coalesced: ServerGamePacketListenerImpl records
//!    `ackBlockChangesUpTo = max(seq)` per packet and sends ONE packet per
//!    connection tick, L1557-1561 + L309-311); `block_update` (CB 9,
//!    `[BlockPos long][varint Block.BLOCK_STATE_REGISTRY id]`);
//!    `block_destruction` (CB 6, `[varint breakerId][BlockPos][u8 progress]`,
//!    progress = `(int)(destroyProgress*10)`, 255 = the -1 reset).
//!  - dig model (ServerPlayerGameMode.handleBlockBreakAction L160-250 +
//!    incrementDestroyProgress + tick L108-142):
//!    per-tick progress = `getDestroyProgress(state)` and the running total is
//!    `per_tick * (ticksSpent + 1)`. START with total >= 1 -> insta mine;
//!    STOP with total >= 0.7 -> destroy now, else the block goes into the
//!    delayed-destroy state and keeps ticking until the total reaches 1.0.
//!    ABORT cancels and broadcasts the -1 reset. Starting a second block while
//!    one is in progress sends a block_update restoring the old block.
//!  - destroy progress (BlockBehaviour.getDestroyProgress L351-358):
//!    destroyTime == -1 -> 0.0 (unbreakable); otherwise
//!    `(player.getDigSpeed(state) / destroyTime) / (canHarvest ? 30 : 100)`.
//!    Bare hand dig speed is 1.0 and `canHarvest` == `hasCorrectToolForDrops`
//!    == `!requiresCorrectToolForDrops` (Player.hasCorrectToolForDrops).
//!    Pinned vanilla dig durations (bare hand): dirt 15 ticks (0.75s),
//!    grass_block 18 (0.9s), sand 15 (0.75s), oak_log 60 (3s),
//!    stone 150 (7.5s, canHarvest false -> /100).
//!  - requiresCorrectToolForDrops (Blocks.java, grep-verified): stone L78 and
//!    deepslate L1824 set `.requiresCorrectToolForDrops()`; grass_block L85,
//!    dirt L86, sand L142, oak_log L178 (logProperties) do NOT. bedrock L133
//!    is `.noLootTable()` + strength(-1) (unbreakable, never drops).
//!  - block loot (jar data/minecraft/loot_table/blocks/*.json): stone =
//!    alternatives(can_silk_touch -> stone, survives_explosion -> cobblestone);
//!    grass_block = alternatives(silk -> grass_block, else dirt); dirt / sand /
//!    oak_log = plain survives_explosion self-drop. Without explosions
//!    survives_explosion always passes; the silk path needs an enchanted tool.
//!  - drops (ServerPlayerGameMode.destroyBlock L272-306): only when
//!    `hasCorrectToolForDrops(adjustedState)`; item entity via
//!    Block.popResource at the block centre with a small random horizontal +
//!    0.2 vertical impulse. Wire: `add_entity` (CB 2) for an `item` entity
//!    then `set_entity_data` (CB 90) carrying DATA_ITEM.
//!  - item entity metadata (ItemEntity.java L44 + Entity.java L270-277): the
//!    Entity base defines accessors 0..7, ItemEntity extends Entity directly,
//!    so DATA_ITEM = index 8; the serializer is ITEM_STACK (wire id 7,
//!    EntityDataSerializers registration order). set_entity_data payload =
//!    `[varint entityId][per entry: u8 accessor index][varint serializerId]
//!    [value]...[0xFF EOF]` (SynchedEntityData.DataValue.write L164-172 +
//!    ClientboundSetEntityDataPacket.pack).
//!  - ItemStack wire (ItemStack.OPTIONAL_STREAM_CODEC, L188-213):
//!    `[varint count (0 = empty)][varint item holder id + 1][component patch]`
//!    with an empty patch = two zero varints (added/removed counts).
//!  - placement (ServerPlayerGameMode.useItemOn L343-414 + BlockItem.place):
//!    an empty main hand is a PASS (L390 `itemStack.isEmpty()`); the ack is
//!    sent regardless (L1423). With a block item the clicked position is used
//!    when its state canBeReplaced, otherwise the position offset by the hit
//!    face normal. Replacement set implemented here: air + fluids (vanilla's
//!    replaceable set also covers snow layers, short grass, ... — future work).
//!
//! Documented boundaries (honest deltas, all pinned here so a later round can
//! lift them):
//!  - wire block ids are the L2 block registry ordinals (the id space this
//!    server's chunk palette already uses, acceptance A3), NOT the vanilla
//!    global BLOCK_STATE_REGISTRY palette; for single-state blocks the two
//!    agree, multi-state blocks are out of scope.
//!  - no spawn protection / mayInteract checks (spawn radius 0 here).
//!  - level_event dig particles (2019/2020) and the random horizontal pop
//!    impulse are not reproduced (deterministic zero impulse).
//!  - dig range (isWithinBlockInteractionRange) is not enforced.
//!  - the loot evaluator is the verified subset above (self-drops + the two
//!    stone-family alternatives); the full 1202-table data-driven evaluation
//!    is future work.
//!  - item entity UUIDs are deterministic (entity id in the first bytes), not
//!    random.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::entity_packets::AddEntityPacket;
use crate::entity_types::EntityRegistry;
use crate::protocol::{read_varint, write_varint};
use crate::worldgen::{generate_chunk, is_fluid, WorldChunk, HEIGHT, MIN_Y};

// Canonical ids live in `game_packets_data.rs` (generated from
// GameProtocols.java and validated against a live 26.3 server).
pub use crate::game_packets_data::{
    CB_ADD_ENTITY, CB_BLOCK_CHANGED_ACK, CB_BLOCK_DESTRUCTION, CB_BLOCK_UPDATE,
    CB_SET_ENTITY_DATA, SB_PLAYER_ACTION, SB_USE_ITEM_ON,
};







/// ItemEntity.DATA_ITEM accessor index (Entity defines 0..7).
pub const ITEM_ENTITY_DATA_ITEM_INDEX: u8 = 8;
/// ITEM_STACK EntityDataSerializer wire id (registration order).
pub const ITEM_STACK_SERIALIZER_ID: u32 = 7;

/// Vanilla `Direction` 3D data values (Direction.BY_ID order).
pub const DIR_DOWN: u8 = 0;
pub const DIR_UP: u8 = 1;
pub const DIR_NORTH: u8 = 2;
pub const DIR_SOUTH: u8 = 3;
pub const DIR_WEST: u8 = 4;
pub const DIR_EAST: u8 = 5;

fn sign_extend(v: i64, bits: u32) -> i64 {
    let shift = 64 - bits;
    (v << shift) >> shift
}

pub type Pos = (i32, i32, i32);

fn dir_normal(dir: u8) -> Pos {
    match dir {
        DIR_DOWN => (0, -1, 0),
        DIR_UP => (0, 1, 0),
        DIR_NORTH => (0, 0, -1),
        DIR_SOUTH => (0, 0, 1),
        DIR_WEST => (-1, 0, 0),
        DIR_EAST => (1, 0, 0),
        _ => (0, 0, 0),
    }
}

/// E99: `Direction` name used by state properties (`facing`/`axis`/...).
/// E102: the item a `*_wall_*` block drops (`wall_torch` → `torch`,
/// `oak_wall_sign` → `oak_sign`). The wall forms have no item of their own.
fn bare_block_form(block_name: &str) -> String {
    if let Some(rest) = block_name.strip_prefix("wall_") {
        rest.to_string()
    } else if let Some((head, tail)) = block_name.split_once("_wall_") {
        format!("{head}_{tail}")
    } else {
        block_name.to_string()
    }
}

fn dir_name(dir: u8) -> Option<&'static str> {
    match dir {
        DIR_DOWN => Some("down"),
        DIR_UP => Some("up"),
        DIR_NORTH => Some("north"),
        DIR_SOUTH => Some("south"),
        DIR_WEST => Some("west"),
        DIR_EAST => Some("east"),
        _ => None,
    }
}

/// E100: `StandingAndWallBlockItem` — 这些物品点墙面时会换成 wall 变体。
///
/// 原版里 `wall_torch` **不是独立物品**（26.3 物品注册表只有 1658 项，无此项），
/// `Items.TORCH` 是 `StandingAndWallBlockItem`，放置时由
/// `getPlacementState` 优先尝试 `Blocks.WALL_TORCH`。
fn wall_variant_id(block_name: &str) -> Option<u32> {
    let wall: String = match block_name {
        "torch" => "wall_torch".into(),
        "soul_torch" => "soul_wall_torch".into(),
        "redstone_torch" => "redstone_wall_torch".into(),
        _ => {
            // `*_wall_sign` / `*_wall_hanging_sign` / `*_wall_banner` *are* the
            // wall form already.
            if block_name.contains("_wall_") {
                return None;
            }
            if let Some(base) = block_name.strip_suffix("_hanging_sign") {
                format!("{base}_wall_hanging_sign")
            } else if let Some(base) = block_name.strip_suffix("_sign") {
                format!("{base}_wall_sign")
            } else if let Some(base) = block_name.strip_suffix("_banner") {
                format!("{base}_wall_banner")
            } else {
                return None;
            }
        }
    };
    crate::worldgen::block_id(&wall)
}

/// E101: fill in the properties the placement rule did not decide, using the
/// block's **default state** values.
///
/// `wall_sign` / `wall_hanging_sign` carry `facing` + `waterlogged`, but the
/// facing rule only supplies `facing`; without this the state lookup would fall
/// back to the default state and silently lose the facing.
fn complete_props(
    block_id: u32,
    mut props: Vec<(&'static str, &'static str)>,
) -> Vec<(&'static str, &'static str)> {
    if let Some((_, defaults)) =
        crate::state_props::state_values(crate::block_states::state_of(block_id))
    {
        for (name, value) in defaults {
            if !props.iter().any(|(n, _)| *n == name) {
                props.push((name, value));
            }
        }
    }
    props
}

/// E99: `getStateForPlacement` 的属性推导。
///
/// 侧面安装的方块（`wall_torch` 等）贴在"被点击的那个面"上，火把从墙面**伸出**，
/// 所以 `facing` 就是点击面的法线方向（= 指向玩家的方向）。
/// 原版 `WallTorchBlock.getStateForPlacement` 用 `getNearestLookingDirections`，
/// 在"对着墙按右键"的场景下与点击面法线等价。
fn placement_props(block_name: &str, hit_dir: u8) -> Vec<(&'static str, &'static str)> {
    if !matches!(
        crate::blocks::support_requirement(block_name),
        crate::blocks::SupportRequirement::SideSolid
    ) {
        return Vec::new();
    }
    match hit_dir {
        DIR_NORTH | DIR_SOUTH | DIR_WEST | DIR_EAST => {
            vec![("facing", dir_name(hit_dir).unwrap_or("north"))]
        }
        // A wall torch cannot hang from a floor/ceiling face.
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Wire codecs (serverbound decode + clientbound encode)
// ---------------------------------------------------------------------------

/// ServerboundPlayerActionPacket.Action ordinals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    StartDestroyBlock,
    ChangeDestroyDirection,
    AbortDestroyBlock,
    StopDestroyBlock,
    DropAllItems,
    DropItem,
    ReleaseUseItem,
    SwapItemWithOffhand,
    Stab,
}

impl Action {
    fn from_ordinal(v: u32) -> Option<Action> {
        Some(match v {
            0 => Action::StartDestroyBlock,
            1 => Action::ChangeDestroyDirection,
            2 => Action::AbortDestroyBlock,
            3 => Action::StopDestroyBlock,
            4 => Action::DropAllItems,
            5 => Action::DropItem,
            6 => Action::ReleaseUseItem,
            7 => Action::SwapItemWithOffhand,
            8 => Action::Stab,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerAction {
    pub action: Action,
    pub pos: Pos,
    pub direction: u8,
    pub sequence: u32,
}

/// Decode the SB 36 payload (FriendlyByteBuf.readEnum + readBlockPos +
/// readUnsignedByte + readVarInt).
pub fn decode_player_action(payload: &[u8]) -> Option<PlayerAction> {
    let mut off = 0;
    let action = Action::from_ordinal(read_varint(payload, &mut off))?;
    let pos = unpack_block_pos_from_bytes(payload, &mut off)?;
    let direction = *payload.get(off)?;
    off += 1;
    let sequence = read_varint(payload, &mut off);
    Some(PlayerAction { action, pos, direction, sequence })
}

/// 26.3 `BlockPos.asLong` (E63 correction): Y 12 bits @0, Z 26 bits @12,
/// X 26 bits @38. Derived from `Mth.log2(2^25) = 25` — E55 wrongly used 26.
pub const BP_HORIZONTAL_BITS: u32 = 26;
pub const BP_Y_BITS: u32 = 12;

/// FriendlyByteBuf.writeBlockPos = the raw `pos.asLong()` as 8 BE bytes.
pub fn unpack_block_pos_from_bytes(buf: &[u8], off: &mut usize) -> Option<Pos> {
    let packed = u64::from_be_bytes(buf.get(*off..*off + 8)?.try_into().ok()?);
    *off += 8;
    Some(unpack_block_pos(packed))
}

pub fn unpack_block_pos(packed: u64) -> Pos {
    let x = sign_extend((packed >> (BP_Y_BITS + BP_HORIZONTAL_BITS)) as i64, BP_HORIZONTAL_BITS) as i32;
    let y = sign_extend((packed & ((1u64 << BP_Y_BITS) - 1)) as i64, BP_Y_BITS) as i32;
    let z = sign_extend(((packed >> BP_Y_BITS) & ((1u64 << BP_HORIZONTAL_BITS) - 1)) as i64, BP_HORIZONTAL_BITS) as i32;
    (x, y, z)
}

pub fn pack_block_pos((x, y, z): Pos) -> u64 {
    ((x as u64 & ((1u64 << BP_HORIZONTAL_BITS) - 1)) << (BP_Y_BITS + BP_HORIZONTAL_BITS))
        | ((y as u64 & ((1u64 << BP_Y_BITS) - 1)) << 0)
        | ((z as u64 & ((1u64 << BP_HORIZONTAL_BITS) - 1)) << BP_Y_BITS)
}

/// FriendlyByteBuf.writeBlockPos emits the packed long as a raw 8-byte BE.
pub fn write_block_pos(out: &mut Vec<u8>, pos: Pos) {
    out.extend_from_slice(&pack_block_pos(pos).to_be_bytes());
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockHit {
    /// 0 = main hand, 1 = off hand (InteractionHand ordinal).
    pub hand: u32,
    pub pos: Pos,
    pub direction: u8,
    /// Click location relative to the block corner (BlockHitResult wire).
    pub click: (f32, f32, f32),
    pub inside: bool,
    pub world_border_hit: bool,
    pub sequence: u32,
}

/// Decode the SB 59 payload (InteractionHand.STREAM_CODEC +
/// BlockHitResult.STREAM_CODEC + VAR_INT).
pub fn decode_use_item_on(payload: &[u8]) -> Option<BlockHit> {
    let mut off = 0;
    let hand = read_varint(payload, &mut off);
    let pos = unpack_block_pos_from_bytes(payload, &mut off)?;
    let direction = read_varint(payload, &mut off) as u8; // Direction idMapper varint
    let read_f = |buf: &[u8], off: &mut usize| -> Option<f32> {
        let v = f32::from_be_bytes(buf.get(*off..*off + 4)?.try_into().ok()?);
        *off += 4;
        Some(v)
    };
    let cx = read_f(payload, &mut off)?;
    let cy = read_f(payload, &mut off)?;
    let cz = read_f(payload, &mut off)?;
    if payload.len() < off + 2 {
        return None;
    }
    let inside = payload[off] != 0;
    let world_border_hit = payload[off + 1] != 0;
    off += 2;
    let sequence = read_varint(payload, &mut off);
    Some(BlockHit { hand, pos, direction, click: (cx, cy, cz), inside, world_border_hit, sequence })
}

/// CB 9 `block_update`: `[BlockPos raw 8B BE long][varint block id]`.
pub fn encode_block_update(pos: Pos, block_id: u32) -> Vec<u8> {
    // E87 (M4-1): 线上是 `Block.BLOCK_STATE_REGISTRY` 的 id（state），
    // 不是方块注册表 id —— 发 block id 会让多状态方块渲染错。
    encode_block_update_state(pos, crate::block_states::state_of(block_id))
}

/// CB 5 with an explicit wire state id (E96: crops carry an `age` property that
/// the world stores out-of-band, so the caller resolves the state itself).
pub fn encode_block_update_state(pos: Pos, state_id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_block_pos(&mut out, pos);
    write_varint(&mut out, state_id);
    out
}

/// CB 3 `animate`: `[varint entityId][u8 animation]`。
///
/// `AnimatePacket.Action`（26.3）：0 `SWING_MAIN_HAND`、1 `HURT`、
/// 2 `WAKE_UP`、3 `SWING_OFF_HAND`、4 `CRITICAL_EFFECT`、5 `MAGIC_CRITICAL_EFFECT`。
pub fn encode_animate(entity_id: u32, animation: u8) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    out.push(animation);
    out
}

/// CB 5 `block_changed_ack`: `[varint sequence]`.
pub fn encode_block_changed_ack(sequence: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, sequence);
    out
}

/// CB 6 `block_destruction`: `[varint breakerId][BlockPos][u8 progress]`
/// (progress 0..=10 while digging, 255 = vanilla's -1 reset).
pub fn encode_block_destruction(breaker_id: u32, pos: Pos, progress: u8) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, breaker_id);
    write_block_pos(&mut out, pos);
    out.push(progress);
    out
}

/// CB 2 `add_entity` payload for an item entity (zero rotation, small
/// upward impulse; vanilla Block.popResource applies a random horizontal
/// impulse that is deliberately not reproduced).
pub fn encode_item_entity_add(entity_id: u32, x: f64, y: f64, z: f64) -> Vec<u8> {
    let mut buf = Vec::new();
    AddEntityPacket {
        id: entity_id,
        uuid: item_entity_uuid(entity_id),
        entity_type_id: item_entity_type_id(),
        x,
        y,
        z,
        movement: (0.0, 0.2, 0.0),
        x_rot: 0,
        y_rot: 0,
        y_head_rot: 0,
        data: 0,
    }
    .encode(&mut buf);
    buf
}

/// CB 90 `set_entity_data` payload setting DATA_ITEM (index 8, ITEM_STACK):
/// `[varint entityId][u8 8][varint 7][varint count][varint item id + 1]
/// [0][0][0xFF]`.
pub fn encode_item_entity_data(entity_id: u32, item_registry_id: u32, count: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    out.push(ITEM_ENTITY_DATA_ITEM_INDEX);
    write_varint(&mut out, ITEM_STACK_SERIALIZER_ID);
    write_varint(&mut out, count);
    // Item.STREAM_CODEC = holderRegistry(ITEM): a reference holder writes id+1.
    write_varint(&mut out, item_registry_id.wrapping_add(1));
    write_varint(&mut out, 0); // added component count
    write_varint(&mut out, 0); // removed component count
    out.push(0xFF); // EOF marker
    out
}

fn item_entity_uuid(entity_id: u32) -> [u8; 16] {
    let mut uuid = [0u8; 16];
    uuid[0..4].copy_from_slice(&entity_id.to_be_bytes());
    uuid[0] = 0x4D; // version-4 marker byte shape, deterministic content
    uuid
}

fn item_entity_type_id() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| {
        EntityRegistry::builtin()
            .id_of("item")
            .expect("item entity type must exist in the L2 registry") as u32
    })
}

/// Resolve an item registry id by path (for tests and the connection layer).
pub fn item_id_of(name: &str) -> Option<usize> {
    crate::items::item_registry().id_of(name)
}

// ---------------------------------------------------------------------------
// Server-side world storage
// ---------------------------------------------------------------------------

/// The live server world: lazily generated chunks + block edits. Chunks are
/// generated with the pinned worldgen (seed) so the initial wire bytes are
/// byte-identical to the pre-S1 chunk batch (SHA-256 pin unchanged).
/// E74: 一次已结算、还没发给客户端的伤害（CB 24 + 40 + 92）。
#[derive(Debug, Clone, PartialEq)]
pub struct PendingDamage {
    pub victim: u64,
    pub entity_id: i32,
    pub source: crate::damage::DamageSource,
    pub outcome: crate::damage::DamageOutcome,
}

/// `Player#getCurrentItemAttackStrengthDelay` 的空手/剑值（20 tick）。
pub const ATTACK_DELAY: u32 = 20;

/// E85: 一次生物受击的结果（供连接层转成 CB 24/40/92/32/73 + 掉落物）。
#[derive(Debug, Clone, PartialEq)]
pub struct MobHit {
    pub outcome: crate::damage::DamageOutcome,
    pub died: bool,
    pub pos: (f64, f64, f64),
    pub path: &'static str,
    /// `(item registry id, count)`
    pub drops: Vec<(u32, u32)>,
}

pub struct BlockWorld {
    pub seed: u64,
    pub chunks: HashMap<(i32, i32), WorldChunk>,
    pub next_entity_id: u32,
    /// S2 (E56): the fluid `LEVEL`/`FALLING` side map. A fluid cell with no
    /// entry is a source (LiquidBlock LEVEL 0) — the wire block id space has no
    /// block-state palette, so the state lives here (documented boundary).
    pub fluid_levels: HashMap<Pos, crate::fluid_dynamics::FluidState>,
    /// S2 (E56): the scheduled-tick fluid runtime (`LevelTicks`).
    pub fluid: crate::fluid_dynamics::FluidRuntime,
    /// S2 (E56): wall clock of the last global fluid tick, so N connections
    /// advance the shared world at 20 Hz total instead of 20·N Hz.
    last_fluid_tick: Option<std::time::Instant>,
    /// S3 (E57): spawned mobs (`Mob`), id -> mob. BTreeMap keeps iteration
    /// deterministic for the spawn caps and the despawn pass.
    pub mobs: std::collections::BTreeMap<u32, crate::mob_spawn::Mob>,
    /// S3 (E57): the `NaturalSpawner` runtime (RNG + game time + diagnostics).
    pub spawner: crate::mob_spawn::MobSpawner,
    /// S3 (E57): player positions the natural-spawn rules measure against,
    /// keyed by connection id (uuid-derived) so a disconnect drops its entry.
    pub players: std::collections::BTreeMap<u64, (f64, f64, f64)>,
    /// S3 (E57): wall clock of the last global spawn tick (same 20 Hz gate as
    /// the fluid runtime).
    last_spawn_tick: Option<std::time::Instant>,
    /// S4 (E58): the mob AI runtime (per-mob brains + deterministic RNG).
    pub mob_ai: crate::mob_ai::MobAi,
    /// S4 (E58): wall clock of the last global AI tick (20 Hz gate).
    last_ai_tick: Option<std::time::Instant>,
    /// S5 (E59): the scheduled-tick redstone runtime.
    pub redstone: crate::redstone_runtime::RedstoneRuntime,
    /// E95 (M4-3): the generic scheduled block-tick queue
    /// (`LevelTicks<BlockPos>`), driving `canSurvive` and later RandomTick /
    /// structure updates. Its own `ticks` counter is the game-time base.
    pub block_ticks: crate::block_ticks::BlockTicks,
    /// E96 (M4-3): `RandomTick` crop state (age per position + the sections
    /// that need sampling).
    pub crops: crate::crop_growth::CropRuntime,
    /// E97 (M4-2): positions whose wire state differs from the block's default
    /// state (`facing`/`half`/`waterlogged`/...). Only non-default states are
    /// stored; `state_at` falls back to `state_of(block)`.
    pub states: HashMap<Pos, u32>,
    /// E98: state-aware placements waiting to be broadcast as CB 5. Filled by
    /// `set_block_with_props` (RCON `setblock ...[k=v]`, later interactive
    /// placement) and drained once per game tick by the connection loop.
    pub prop_broadcast: Vec<(Pos, u32)>,
    /// E103: item entities spawned this tick (support loss drops), waiting for
    /// the CB 1 + CB 92 pair so clients see them immediately.
    pub pending_item_spawns: Vec<u32>,
    /// E107: clientbound packets queued by RCON/debug commands, drained once per
    /// game tick as `(packet_id, payload)`.
    pub pending_client_packets: Vec<(u32, Vec<u8>)>,
    /// S5 (E59): wall clock of the last global redstone tick.
    last_redstone_tick: Option<std::time::Instant>,
    /// S6 (E60): container / hopper block-entity runtime.
    pub block_entities: crate::block_entities::BlockEntityRuntime,
    /// S6 (E60): wall clock of the last global block-entity tick.
    last_block_entity_tick: Option<std::time::Instant>,
    /// E65: Anvil persistence. `None` keeps the world purely in memory (the
    /// unit tests and any caller that does not want disk I/O).
    pub storage: Option<crate::storage::WorldStorage>,
    /// E65: chunks whose blocks changed since the last `save_world`.
    dirty_chunks: std::collections::BTreeSet<(i32, i32)>,
    /// E91 (M4-2): chunks whose block-light field needs recomputing before
    /// the next CB 49 `light_update` broadcast. Coalesced per 20 TPS tick.
    light_dirty: std::collections::BTreeSet<(i32, i32)>,
    /// E92 (G1.6): decoded SB 14 `client_information`, keyed by player key
    /// (same id as `players` / `inventories`).
    pub client_information: std::collections::BTreeMap<u64, crate::client_info::ClientInformation>,
    /// E65: wall clock of the last autosave (vanilla: every 6000 ticks).
    last_save: Option<std::time::Instant>,
    /// E66: per-player inventories (keyed by the same id as `players`).
    pub inventories: std::collections::BTreeMap<u64, crate::inventory::PlayerInventory>,
    /// E66: item entities on the ground that a player can still pick up.
    pub dropped_items: std::collections::BTreeMap<u32, crate::inventory::DroppedItem>,
    /// E66: wall clock of the last global pickup pass (20 Hz gate).
    last_pickup_tick: Option<std::time::Instant>,
    /// E67: the container window each player currently has open.
    pub menus: std::collections::BTreeMap<u64, crate::containers::OpenMenu>,
    /// E67: `ServerPlayer` container id allocator (0 = player inventory).
    next_container_id: u32,
    /// E72: login name per player key — the `playerdata/<name>.dat` filename.
    pub player_names: std::collections::BTreeMap<u64, String>,
    /// E73: per-player vitals (health / food / experience / game mode).
    /// Loaded from `playerdata/<name>.dat` on the first join of a session.
    pub vitals: std::collections::BTreeMap<u64, crate::vitals::Vitals>,
    /// E74: last reported `(yRot, xRot)` per player — CB 40's `hurtDir` needs it.
    pub player_rot: std::collections::BTreeMap<u64, (f32, f32)>,
    /// E74: damage events waiting to be pushed to the owning connection
    /// (`damage_event` CB 24 / `hurt_animation` CB 40 / `set_entity_motion` CB 92).
    pub pending_damage: Vec<PendingDamage>,
    /// E74: wall clock of the last vitals-timer step (20 Hz gate).
    last_vitals_tick: Option<std::time::Instant>,
    /// E75: 每个玩家的最近死亡点（CB 75 的 `lastDeathLocation`）。
    pub last_death_pos: std::collections::BTreeMap<u64, (i32, i32, i32)>,
    /// E76: 世界时钟（gameTime + overworld 时钟的 totalTicks）。
    pub clock: crate::worldclock::WorldClock,
    /// E76: 天气状态机。
    pub weather: crate::worldclock::Weather,
    /// E76: 待广播的 `game_event`(CB 37) 事件。
    pub pending_game_events: Vec<(u8, f32)>,
    /// E76: 世界 tick 的 20 Hz 闸门时间戳。
    last_world_tick: Option<std::time::Instant>,
    /// E76: 天气重掷用的确定性 RNG 状态。
    weather_seed: u64,
    /// E76: `/time set|add` 之后要立刻发一条带 clock 条目的 set_time
    /// （原版 `ServerClockManager#modifyClock` 的行为）。
    time_update_pending: bool,
    /// E78 (M1-6): 会话包统计（供 `session` 调试命令与 T2 互操作诊断）。
    pub session_counters: crate::session::SessionCounters,
    /// E78: `rotate <yaw> <pitch>` 待发的 CB 69（由连接 tick 取走）。
    pub pending_rotation: Option<(f32, f32)>,
    /// E79: 从 `playerdata` 恢复出来的位姿，等连接层发 CB 68 后取走。
    restored_pose: std::collections::BTreeMap<u64, ((f64, f64, f64), (f32, f32))>,
    /// E80 (M2-1): 每个玩家背包里的 2×2 合成格运行时。
    pub crafting: std::collections::BTreeMap<u64, crate::crafting::CraftingRuntime>,
    /// E81 (M2-2): 工作台 3×3 运行时。
    pub workbenches: std::collections::BTreeMap<u64, crate::crafting::WorkbenchRuntime>,
    /// E81: 熔炉/高炉/烟熏运行时（调试面一人一炉）。
    pub furnaces: std::collections::BTreeMap<u64, crate::furnace::FurnaceRuntime>,
    /// E81: 待广播的 CB 20 `container_set_data`。
    pub pending_furnace_data: Vec<(u8, u16, u16)>,
    /// E83 (M4-3): 需要检查重力的方块（沙子/沙砾/混凝土粉末）。
    gravity_queue: std::collections::BTreeSet<Pos>,
    /// E83: 重力落块的 20 Hz 闸门。
    last_gravity_tick: Option<std::time::Instant>,
    /// E84: 掉落物物理的 20 Hz 闸门。
    last_item_tick: Option<std::time::Instant>,
    /// E85 (M3-1): 生物的生命/冷却状态（懒初始化，key = entity id）。
    pub mob_vitals: std::collections::BTreeMap<u32, crate::vitals::Vitals>,
    /// E86 (M3-2): 每个玩家的攻击冷却计时（`attackStrengthTicker`）。
    pub attack_ticks: std::collections::BTreeMap<u64, u32>,
    /// E77 (M1-5): 世界难度 —— 饥饿结算与饿伤阈值都依赖它。
    pub difficulty: crate::food::Difficulty,
    /// E77: `GameRules.NATURAL_HEALTH_REGENERATION`（默认 true）。
    pub natural_regen: bool,
}

impl BlockWorld {
    pub fn new(seed: u64) -> Self {
        BlockWorld {
            seed,
            chunks: HashMap::new(),
            next_entity_id: 1001,
            fluid_levels: HashMap::new(),
            fluid: crate::fluid_dynamics::FluidRuntime::new(),
            last_fluid_tick: None,
            mobs: std::collections::BTreeMap::new(),
            spawner: crate::mob_spawn::MobSpawner::new(seed),
            players: std::collections::BTreeMap::new(),
            last_spawn_tick: None,
            mob_ai: crate::mob_ai::MobAi::new(seed),
            last_ai_tick: None,
            redstone: crate::redstone_runtime::RedstoneRuntime::new(seed),
            last_redstone_tick: None,
            block_ticks: crate::block_ticks::BlockTicks::new(),
            crops: crate::crop_growth::CropRuntime::new(),
            states: HashMap::new(),
            prop_broadcast: Vec::new(),
            pending_item_spawns: Vec::new(),
            pending_client_packets: Vec::new(),
            block_entities: crate::block_entities::BlockEntityRuntime::new(),
            last_block_entity_tick: None,
            storage: None,
            dirty_chunks: std::collections::BTreeSet::new(),
            light_dirty: std::collections::BTreeSet::new(),
            client_information: std::collections::BTreeMap::new(),
            last_save: None,
            inventories: std::collections::BTreeMap::new(),
            dropped_items: std::collections::BTreeMap::new(),
            last_pickup_tick: None,
            menus: std::collections::BTreeMap::new(),
            next_container_id: 1,
            player_names: std::collections::BTreeMap::new(),
            vitals: std::collections::BTreeMap::new(),
            player_rot: std::collections::BTreeMap::new(),
            pending_damage: Vec::new(),
            last_vitals_tick: None,
            last_death_pos: std::collections::BTreeMap::new(),
            clock: crate::worldclock::WorldClock::default(),
            weather: crate::worldclock::Weather::default(),
            pending_game_events: Vec::new(),
            last_world_tick: None,
            weather_seed: seed ^ 0x5DEE_CE66_D000_0000,
            time_update_pending: false,
            session_counters: crate::session::SessionCounters::new(),
            pending_rotation: None,
            restored_pose: std::collections::BTreeMap::new(),
            crafting: std::collections::BTreeMap::new(),
            workbenches: std::collections::BTreeMap::new(),
            furnaces: std::collections::BTreeMap::new(),
            pending_furnace_data: Vec::new(),
            gravity_queue: std::collections::BTreeSet::new(),
            last_gravity_tick: None,
            last_item_tick: None,
            mob_vitals: std::collections::BTreeMap::new(),
            attack_ticks: std::collections::BTreeMap::new(),
            difficulty: crate::food::Difficulty::Normal,
            natural_regen: true,
        }
    }

    // ---------------------------------------------------------------------
    // E66: inventory + item pickup
    // ---------------------------------------------------------------------

    /// E72: remember the login name so the inventory can be written to
    /// `playerdata/<name>.dat` (the key alone is a one-way hash).
    pub fn register_player_name(&mut self, key: u64, name: &str) {
        self.player_names.insert(key, name.to_string());
    }

    /// `ServerPlayer` joins. E72: the stored inventory is loaded on first use
    /// (`PlayerDataStorage.load`), so a reconnect keeps the hotbar.
    /// E73: the same file carries the vitals, so both maps are filled together.
    pub fn join_inventory(&mut self, key: u64) -> &mut crate::inventory::PlayerInventory {
        self.join_player_state(key);
        self.inventories
            .get_mut(&key)
            .expect("join_player_state inserts the inventory")
    }

    /// E73: the player's vitals (default = fresh survival player).
    pub fn join_vitals(&mut self, key: u64) -> &mut crate::vitals::Vitals {
        self.join_player_state(key);
        self.vitals.get_mut(&key).expect("join_player_state inserts vitals")
    }

    /// Load `playerdata/<name>.dat` **once** per session and seed both maps.
    /// A player with no file (or no storage at all) gets the vanilla defaults.
    fn join_player_state(&mut self, key: u64) {
        if self.inventories.contains_key(&key) {
            return;
        }
        let stored = self
            .player_names
            .get(&key)
            .cloned()
            .and_then(|name| self.storage.as_mut().and_then(|s| s.load_player(&name)));
        let (inventory, vitals, pos, rotation, last_death) = match stored {
            Some(player) => (
                player.inventory, player.vitals, player.pos, player.rotation, player.last_death,
            ),
            None => (
                crate::inventory::PlayerInventory::default(),
                crate::vitals::Vitals::default(),
                None, None, None,
            ),
        };
        self.inventories.insert(key, inventory);
        self.vitals.insert(key, vitals);
        if let Some(pos) = pos {
            self.players.insert(key, pos);
            // 连接层要在 join 首包之后补一条 CB 68，否则客户端仍站在出生点。
            self.restored_pose
                .insert(key, (pos, rotation.unwrap_or((0.0, 0.0))));
        }
        if let Some(rotation) = rotation {
            self.player_rot.insert(key, rotation);
        }
        if let Some(death) = last_death {
            self.last_death_pos.insert(key, death);
        }
    }

    /// E79: 取走从存档恢复的位姿（连接层据此发 CB 68 / CB 69）。
    pub fn take_restored_pose(&mut self, key: u64) -> Option<((f64, f64, f64), (f32, f32))> {
        self.restored_pose.remove(&key)
    }

    /// E79: 当前位姿与死亡点。
    fn stored_pose(
        &self,
        key: u64,
    ) -> (Option<(f64, f64, f64)>, Option<(f32, f32)>, Option<(i32, i32, i32)>) {
        (
            self.players.get(&key).copied(),
            self.player_rot.get(&key).copied(),
            self.last_death_pos.get(&key).copied(),
        )
    }

    /// E73: `ServerPlayer`'s current vitals (`None` before the first join).
    pub fn player_vitals(&self, key: u64) -> Option<crate::vitals::Vitals> {
        self.vitals.get(&key).copied()
    }

    /// E74: `LivingEntity#hurtServer` on the player — full pipeline
    /// (guards → armor/resistance → absorption → cooldown → knockback).
    /// On a real hit the outgoing packets are queued in `pending_damage`.
    ///
    /// Entity id 用 1：登录包 `game_login::encode_login(1, 42)` 里的 playerId，
    /// 客户端就是按它认「自己」的（CB 24/40 的 entityId 必须是同一个）。
    pub fn hurt_player(
        &mut self,
        key: u64,
        amount: f32,
        source: &crate::damage::DamageSource,
    ) -> Option<crate::damage::DamageOutcome> {
        self.join_vitals(key);
        let (pos, yaw) = (
            self.players.get(&key).copied().unwrap_or((0.0, 64.0, 0.0)),
            self.player_rot.get(&key).map(|(yaw, _)| *yaw).unwrap_or(0.0),
        );
        let ctx = crate::damage::DamageContext {
            pos,
            // 服务端不积分玩家速度（客户端权威移动），击退只用于 CB 92 广播。
            velocity: (0.0, 0.0, 0.0),
            on_ground: true,
            armor: 0.0,
            armor_toughness: 0.0,
            resistance: None,
            knockback_resistance: 0.0,
            yaw,
        };
        let mut rng = crate::damage::Rng::new(key ^ self.seed.rotate_left(7));
        let vitals = self.vitals.get_mut(&key)?;
        let outcome = crate::damage::apply(vitals, source, &ctx, amount, &mut rng)?;
        self.pending_damage.push(PendingDamage {
            victim: key,
            entity_id: PLAYER_ENTITY_ID as i32,
            source: source.clone(),
            outcome: outcome.clone(),
        });
        Some(outcome)
    }

    /// E76: 世界 tick（20 Hz 闸门）—— 推进时钟与天气，产出待广播事件。
    ///
    /// 返回本次实际推进的 tick 数（用于诊断）。每个连接都会调，靠闸门保证
    /// 全局只推一次。
    pub fn tick_world_at(&mut self, now: std::time::Instant) -> u32 {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let Some(mut last) = self.last_world_tick else {
            self.last_world_tick = Some(now);
            return 0;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            self.clock.tick();
            // E77: 每个世界 tick 都要跑一遍 `FoodData#tick`（原版由
            // `ServerPlayer#doTick` 每 tick 调一次，不分 20 Hz 闸门之外）。
            self.tick_all_food();
            self.tick_all_furnaces();
            let mut seed = self.weather_seed;
            let events = self.weather.tick(|bound| {
                // 简单 LCG，只用于重掷天气时长（不参与任何判定断言）
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (((seed >> 33) as i32).unsigned_abs() % bound.max(1) as u32) as i32
            });
            self.weather_seed = seed;
            self.pending_game_events.extend(events);
            last += STEP;
            ran += 1;
        }
        // 落后太多就直接丢掉（否则一次卡顿后每 tick 都要追 4 步）。
        self.last_world_tick = Some(now);
        ran
    }

    /// E77: 对一个玩家跑一次 `FoodData#tick`；饿伤走 E74 的完整伤害管线。
    ///
    /// 返回 `true` 表示这一次真的饿伤了（调用方不需要额外做事——伤害事件已经在
    /// `pending_damage` 队列里，连接层下一 tick 会发 CB 24/40/92 + 95）。
    pub fn tick_player_food(&mut self, key: u64) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else {
            return false;
        };
        // 死者不消化（原版 `ServerPlayer#doTick` 在 `isAlive()` 分支里才 tick food）。
        if vitals.is_dead() {
            return false;
        }
        let outcome = crate::food::tick(vitals, self.difficulty, self.natural_regen);
        if outcome != crate::food::FoodTick::Starve {
            return false;
        }
        let source = crate::damage::DamageSource::of_type("starve");
        self.hurt_player(key, 1.0, &source).is_some()
    }

    /// E77: 给所有在线玩家跑饥饿 tick（`tick_world_at` 每个 step 调一次）。
    fn tick_all_food(&mut self) {
        let keys: Vec<u64> = self.vitals.keys().copied().collect();
        for key in keys {
            self.tick_player_food(key);
        }
    }

    /// E77: `/food <level> [saturation]` —— 直接设饥饿/饱和度（调试面）。
    pub fn set_food(&mut self, key: u64, food: i32, saturation: Option<f32>) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else {
            return false;
        };
        vitals.food = food.clamp(0, crate::vitals::MAX_FOOD);
        if let Some(saturation) = saturation {
            vitals.saturation = saturation.clamp(0.0, vitals.food as f32);
        } else {
            // 没给饱和度就夹到当前的 food（原版 `setFoodLevel` 不夹 saturation，
            // 但那样会造出 saturation > food 的非法状态）。
            vitals.saturation = vitals.saturation.min(vitals.food as f32);
        }
        // 饥饿值一变，回血/饿伤计时器就该重来（否则刚吃饱就立刻回血）。
        vitals.food_tick_timer = 0;
        // 疲劳也一起归零：这是个调试命令，语义是"把饥饿状态设成给定的样子"。
        // 不清的话，残留的 >4 疲劳会在下一 tick 立刻再扣一点饥饿，
        // 探针就无法稳定地摆出一个已知状态（E77 实踩）。
        vitals.exhaustion = 0.0;
        true
    }

    /// E77: 进食（`FoodData#eat`）—— 调用方给 nutrition 与饱和度倍率。
    pub fn eat_food(&mut self, key: u64, nutrition: i32, saturation_modifier: f32) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else {
            return false;
        };
        crate::food::eat(vitals, nutrition, saturation_modifier);
        true
    }

    /// E77: 累积疲劳（走 `Player#causeFoodExhaustion` 的无敌守卫）。
    pub fn cause_exhaustion(&mut self, key: u64, amount: f32) {
        if let Some(vitals) = self.vitals.get_mut(&key) {
            crate::food::cause_exhaustion(vitals, amount);
        }
    }

    /// E82: 标记一个区块为脏（容器内容变化时由调试面调用）。
    pub fn mark_chunk_dirty(&mut self, cx: i32, cz: i32) {
        self.dirty_chunks.insert((cx, cz));
    }

    /// E82: 把运行时容器槽写进区块的方块实体 `data.Items`。
    fn embed_container_items(&self, chunk: &mut crate::worldgen::WorldChunk) {
        for be in chunk.block_entities.iter_mut() {
            let pos = (be.x, be.y, be.z);
            let Some(slots) = self.block_entities.slots_of(pos) else { continue };
            let mut items = Vec::new();
            for (index, stack) in slots.iter().enumerate() {
                if stack.count == 0 || stack.item == 0 {
                    continue;
                }
                let mut entry = crate::nbt::Compound::new();
                entry.put_byte("Slot", index as i8);
                let name = crate::items::item_registry()
                    .name_of(stack.item as usize)
                    .unwrap_or("air");
                entry.put_string("id", &format!("minecraft:{name}"));
                entry.put_int("count", stack.count as i32);
                items.push(crate::nbt::Tag::Compound(entry));
            }
            be.data.put_list("Items", items);
        }
    }

    /// E82: 从区块 NBT 里读回容器槽（原版 `ItemStackWithSlot` 的简化形态）。
    fn container_items_from_chunk(
        chunk: &crate::worldgen::WorldChunk,
    ) -> Vec<(Pos, Vec<crate::block_entities::ItemStack>)> {
        let mut out = Vec::new();
        for be in &chunk.block_entities {
            let Some(list) = be.data.get_list("Items") else { continue };
            let mut slots = vec![
                crate::block_entities::ItemStack { item: 0, count: 0 };
                if be.id.contains("hopper") { 5 } else { 27 }
            ];
            for tag in list {
                let crate::nbt::Tag::Compound(entry) = tag else { continue };
                let slot = match entry.get("Slot") {
                    Some(crate::nbt::Tag::Byte(v)) => *v as usize,
                    Some(crate::nbt::Tag::Int(v)) => *v as usize,
                    _ => continue,
                };
                let Some(crate::nbt::Tag::String(id)) = entry.get("id") else { continue };
                let path = id.split(':').nth(1).unwrap_or(id.as_str());
                let Some(item) = crate::items::item_registry().id_of(path) else { continue };
                let count = match entry.get("count") {
                    Some(crate::nbt::Tag::Int(v)) => (*v).max(0) as u32,
                    _ => 1,
                };
                if slot < slots.len() {
                    slots[slot] = crate::block_entities::ItemStack { item: item as u32, count };
                }
            }
            out.push(((be.x, be.y, be.z), slots));
        }
        out
    }

    /// E81: 推进所有非空熔炉一个 20 TPS tick；属性变化排队发 CB 20。
    fn tick_all_furnaces(&mut self) {
        for furnace in self.furnaces.values_mut() {
            let before = furnace.properties();
            let event = furnace.tick();
            if event.slots_changed || event.produced {
                let after = furnace.properties();
                if after[2] != before[2] || after[0] != before[0] {
                    self.pending_furnace_data.push((14, 2, after[2]));
                    self.pending_furnace_data.push((14, 0, after[0]));
                }
            }
        }
        // 队列不能无限增长（属性包只是 UI 反馈，丢了不影响状态）。
        if self.pending_furnace_data.len() > 64 {
            self.pending_furnace_data.drain(..self.pending_furnace_data.len() - 64);
        }
    }

    pub fn take_furnace_data(&mut self) -> Vec<(u8, u16, u16)> {
        std::mem::take(&mut self.pending_furnace_data)
    }

    /// E81: 手动推进熔炉 N 个 tick（探针用，避免等 10 秒）。
    pub fn fast_forward_furnace(&mut self, key: u64, ticks: u32) {
        if let Some(f) = self.furnaces.get_mut(&key) {
            for _ in 0..ticks {
                let event = f.tick();
                if event.produced {
                    self.pending_furnace_data.push((14, 2, 0));
                }
            }
        }
    }

    /// E80: 处理玩家背包菜单（container 0）的合成格点击。
    ///
    /// 返回 `(state_id, 槽位更新, 本次新增的产物)`；产物直接进背包
    /// （本仓没有 container-0 的 carried 运行时，见 crafting.rs 边界）。
    pub fn click_crafting(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<(i32, Vec<(i16, crate::inventory::Stack)>, crate::inventory::Stack)> {
        if click.container_id != crate::inventory::PLAYER_CONTAINER_ID {
            return None;
        }
        if click.slot < 0 || click.slot > 4 {
            return None;
        }
        let (state_id, updates, produced) = {
            let rt = self.crafting.entry(key).or_default();
            if click.slot == crate::crafting::RESULT_MENU_SLOT {
                let (carried, updates) = rt.take_result(&click.carried)?;
                let added = carried.count.saturating_sub(click.carried.count);
                let produced = crate::inventory::Stack::of(carried.item?, added);
                (rt.state_id, updates, produced)
            } else {
                // 客户端在 `changedSlots` 里带上该格的新内容；没有就按
                // 「手上拿着什么就放什么 / 空手就清空」处理。
                let stack = click
                    .changed_slots
                    .iter()
                    .find(|(slot, _)| *slot == click.slot)
                    .map(|(_, stack)| *stack)
                    .unwrap_or(click.carried);
                if !rt.set_slot(click.slot, stack) {
                    return None;
                }
                let updates = vec![(click.slot, stack), (0, rt.result)];
                (rt.state_id, updates, crate::inventory::Stack::EMPTY)
            }
        };
        if !produced.is_empty() {
            let inv = self.join_inventory(key);
            let left = inv.add(produced.item.expect("non-empty"), produced.count);
            inv.dirty = true;
            let _ = left; // 背包满时 remainder 掉在地上，留给 M2 的掉落物
        }
        Some((state_id, updates, produced))
    }

    /// E80: 调试面用——直接放一格/取结果。
    pub fn craft_set(&mut self, key: u64, slot: i16, stack: crate::inventory::Stack) -> bool {
        self.crafting.entry(key).or_default().set_slot(slot, stack)
    }

    pub fn craft_state(&self, key: u64) -> crate::crafting::CraftingRuntime {
        self.crafting.get(&key).cloned().unwrap_or_default()
    }

    /// E78: 取走待发的 `player_rotation`（CB 69）。
    pub fn take_rotation(&mut self) -> Option<(f32, f32)> {
        self.pending_rotation.take()
    }

    /// E76: `/time set <phase>`。
    pub fn set_time(&mut self, phase: i64) {
        self.clock.set_phase(phase);
        self.time_update_pending = true;
    }

    /// E76: `/time add <ticks>`。
    pub fn add_time(&mut self, ticks: i64) {
        self.clock.add_ticks(ticks);
        self.time_update_pending = true;
    }

    /// E76: `/weather <clear|rain|thunder> [duration]` —— 事件进队列等广播。
    pub fn set_weather(&mut self, raining: bool, thundering: bool, ticks: i32) {
        let events = self.weather.set(raining, thundering, ticks);
        self.pending_game_events.extend(events);
    }

    /// E76: `/time set` 之后的即时同步（带一条 overworld clock 记录）。
    pub fn take_time_update(&mut self) -> Option<(i64, i64, f32)> {
        if !self.time_update_pending {
            return None;
        }
        self.time_update_pending = false;
        Some((self.clock.game_time, self.clock.day_time, self.clock.rate()))
    }

    /// E76: 取走待广播的 `game_event` 事件。
    pub fn take_game_events(&mut self) -> Vec<(u8, f32)> {
        std::mem::take(&mut self.pending_game_events)
    }

    /// E75: `ServerPlayer#die` 的掉落部分 —— 非 `keepInventory` 时整包掉在原地。
    ///
    /// 返回掉落的**(实体 id, 坐标)**列表，供连接层逐条发 CB 2 `add_entity`
    /// （`encode_item_entity_add`）。背包清空后 `dirty` 置位，下一 tick 会发 CB 19。
    pub fn record_death(&mut self, key: u64) -> Vec<(u32, f64, f64, f64)> {
        let pos = self.players.get(&key).copied().unwrap_or((0.0, 64.0, 0.0));
        self.last_death_pos.insert(
            key,
            (pos.0.floor() as i32, pos.1.floor() as i32, pos.2.floor() as i32),
        );
        let Some(inv) = self.inventories.get(&key) else {
            return Vec::new();
        };
        let stacks: Vec<(usize, crate::inventory::Stack)> = inv
            .entries()
            .into_iter()
            .filter(|(_, stack)| stack.item.is_some() && stack.count > 0)
            .collect();
        if stacks.is_empty() {
            return Vec::new();
        }
        {
            let inv = self.inventories.get_mut(&key).expect("checked above");
            for (slot, _) in &stacks {
                inv.set_slot(*slot, crate::inventory::Stack::EMPTY);
            }
            inv.dirty = true;
        }
        let mut dropped = Vec::with_capacity(stacks.len());
        for (index, (_, stack)) in stacks.into_iter().enumerate() {
            let id = self.take_entity_id();
            let Some(item) = stack.item else { continue };
            // 每件略微错开，避免叠在同一点（原版用随机冲量，这里用固定序列）。
            let offset = 0.25 * (index as f64 % 4.0) - 0.375;
            let drop_pos = (pos.0 + offset, pos.1 + 0.25, pos.2 - offset);
            self.dropped_items.insert(
                id,
                crate::inventory::DroppedItem::new(id, drop_pos, item, stack.count),
            );
            dropped.push((id, drop_pos.0, drop_pos.1, drop_pos.2));
        }
        dropped
    }

    /// E85 (M3-1): 生物当前血量（首次访问按实体类型初始化到满血）。
    pub fn mob_health(&mut self, id: u32) -> Option<f32> {
        let path = self.mob_path(id)?;
        let max = crate::mob_spawn::max_health(path);
        let entry = self.mob_vitals.entry(id).or_insert_with(|| {
            let mut v = crate::vitals::Vitals::default();
            v.health = max;
            v
        });
        Some(entry.health)
    }

    /// E85: 生物的实体类型路径（`minecraft:zombie` → `zombie`）。
    pub fn mob_path(&self, id: u32) -> Option<&'static str> {
        let mob = self.mobs.get(&id)?;
        crate::entity_types::ENTITY_TYPES
            .by_id(mob.entity_type as usize)
            .map(|t| t.path)
    }

    /// E85 (M3-1): 让生物走 `LivingEntity.hurtServer` 同一条管线（E74 的
    /// 冷却 / 护甲 / 抗性 / 吸收 / 击退都在里面）。
    ///
    /// 死亡时把生物从 `mobs` 移走并返回战利品清单，调用方负责发
    /// CB 32（死亡动画）/ CB 73（移除）/ CB 2+90（掉落物）。
    pub fn hurt_mob(
        &mut self,
        id: u32,
        amount: f32,
        source: &crate::damage::DamageSource,
    ) -> Option<MobHit> {
        let (path, pos) = {
            let mob = self.mobs.get(&id)?;
            (self.mob_path(id)?, mob.pos())
        };
        let max = crate::mob_spawn::max_health(path);
        let vitals = self.mob_vitals.entry(id).or_insert_with(|| {
            let mut v = crate::vitals::Vitals::default();
            v.health = max;
            v
        });
        let ctx = crate::damage::DamageContext {
            pos,
            velocity: (0.0, 0.0, 0.0),
            on_ground: true,
            armor: 0.0,
            armor_toughness: 0.0,
            resistance: None,
            knockback_resistance: 0.0,
            yaw: 0.0,
        };
        let mut rng = crate::damage::Rng::new(self.seed.rotate_left(11) ^ id as u64);
        let outcome = crate::damage::apply(vitals, source, &ctx, amount, &mut rng)?;
        let died = vitals.is_dead();
        if !died {
            return Some(MobHit { outcome, died: false, pos, path, drops: Vec::new() });
        }
        // `Mob#dropAllDeathLoot` 的有界子集：固定掉落，随机数量用实体 id 播种。
        let mut drops: Vec<(u32, u32)> = Vec::new();
        let mut roll = (id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for (item, min, max) in crate::mob_spawn::loot_for(path) {
            let Some(item_id) = crate::items::item_registry().id_of(item) else { continue };
            roll = roll.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let span = max.saturating_sub(*min) as u64 + 1;
            let count = *min + ((roll >> 33) % span) as u32;
            if count > 0 {
                drops.push((item_id as u32, count));
            }
        }
        self.mobs.remove(&id);
        self.mob_vitals.remove(&id);
        Some(MobHit { outcome, died: true, pos, path, drops })
    }

    /// E86 (M3-2): 玩家攻击强度系数（0.2‥1.0）。
    pub fn attack_scale(&self, key: u64) -> f32 {
        // 没有条目 = 本会话还没攻击过（原版 join 之后 20 tick 就满了）→ 满强度。
        let ticks = self.attack_ticks.get(&key).copied().unwrap_or(ATTACK_DELAY);
        crate::damage::attack_damage_scale(crate::damage::attack_strength_scale(ticks, ATTACK_DELAY))
    }

    /// E86: 攻击后重置 `attackStrengthTicker`。
    pub fn reset_attack_ticks(&mut self, key: u64) {
        self.attack_ticks.insert(key, 0);
    }

    /// E75: 最近死亡点（`lastDeathLocation`）。
    pub fn death_position(&self, key: u64) -> Option<(i32, i32, i32)> {
        self.last_death_pos.get(&key).copied()
    }

    /// E74→M1-3 前的兜底：`ServerPlayer#respawn` 的状态部分。
    ///
    /// vanilla 走 `die()` → 死亡屏 → `respawn` 包（CB 75）。CB 75 与死亡屏属 M1-3，
    /// 这里只做状态复位：满血、饥饿回满、清掉伤害计时器。**注意保留经验**
    /// （vanilla 重生不扣经验，只有在死亡时按 `keepInventory` 规则处理掉落）。
    pub fn respawn_player(&mut self, key: u64) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else {
            return false;
        };
        let default = crate::vitals::Vitals::default();
        vitals.health = crate::vitals::MAX_HEALTH;
        vitals.food = crate::vitals::MAX_FOOD;
        vitals.saturation = default.saturation;
        vitals.exhaustion = 0.0;
        vitals.absorption = 0.0;
        vitals.damage_cooldown = 0.0;
        vitals.hurt_time = 0;
        vitals.last_hurt = 0.0;
        // E75: 回到世界出生点（`death::WORLD_SPAWN`），朝向归零。
        self.players
            .insert(key, crate::death::WORLD_SPAWN);
        self.player_rot.insert(key, (0.0, 0.0));
        true
    }

    /// E74: 记录客户端上报的朝向（SB 27/28）。
    pub fn set_player_rot(&mut self, key: u64, yaw: f32, pitch: f32) {
        self.player_rot.insert(key, (yaw, pitch));
    }

    /// E74: 取走该玩家待发的伤害事件（由所属连接在 tick 里消费）。
    pub fn take_damage_events(&mut self, key: u64) -> Vec<PendingDamage> {
        let mut mine = Vec::new();
        let mut rest = Vec::with_capacity(self.pending_damage.len());
        for event in self.pending_damage.drain(..) {
            if event.victim == key {
                mine.push(event);
            } else {
                rest.push(event);
            }
        }
        self.pending_damage = rest;
        mine
    }

    /// E74: 每 tick 递减伤害计时器（`hurtTime--` / `damageCooldown--`）。
    /// 20 Hz 闸门（和其它 `tick_*_at` 一致：每个连接都会调，但只有真正到点才动）。
    pub fn tick_vitals_at(&mut self, now: std::time::Instant) -> bool {
        let due = match self.last_vitals_tick {
            Some(last) => now.duration_since(last).as_millis() >= 50,
            None => true,
        };
        if !due {
            return false;
        }
        self.last_vitals_tick = Some(now);
        for vitals in self.vitals.values_mut() {
            vitals.tick_timers();
        }
        // E85: 生物也有 `damageCooldownTime` / `hurtTime` —— 不推进的话
        // 生物会在第一刀之后永久停在冷却窗口里（E86 探针抓到的真 bug）。
        for vitals in self.mob_vitals.values_mut() {
            vitals.tick_timers();
        }
        // E86: `Player.tick` 的 `attackStrengthTicker++`。
        for ticks in self.attack_ticks.values_mut() {
            *ticks = ticks.saturating_add(1);
        }
        true
    }

    /// E73: `Player#giveExperiencePoints` (levels + progress + total).
    pub fn give_player_experience(&mut self, key: u64, points: i32) {
        self.join_vitals(key).give_experience_points(points);
    }

    /// E73: `ServerPlayer#setGameMode` — only the ability flags are modelled
    /// so far (no respawn/teleport side effects; those belong to M1-2).
    pub fn set_player_game_mode(&mut self, key: u64, mode: crate::vitals::GameMode) {
        self.join_vitals(key).set_game_mode(mode);
    }

    /// E72/E73: `PlayerDataStorage.save` for one player — inventory + vitals.
    pub fn save_player_state(&mut self, key: u64) -> Result<(), String> {
        let Some(name) = self.player_names.get(&key).cloned() else {
            return Ok(());
        };
        let Some(inventory) = self.inventories.get(&key).cloned() else {
            return Ok(());
        };
        let vitals = self.vitals.get(&key).copied().unwrap_or_default();
        let (pos, rotation, last_death) = self.stored_pose(key);
        let Some(storage) = self.storage.as_mut() else {
            return Ok(());
        };
        storage.save_player(
            &name,
            &crate::storage::StoredPlayer { inventory, vitals, pos, rotation, last_death },
        )
    }

    /// Backwards-compatible alias (E72 call sites).
    pub fn save_player_inventory(&mut self, key: u64) -> Result<(), String> {
        self.save_player_state(key)
    }

    pub fn leave_inventory(&mut self, key: u64) {
        self.inventories.remove(&key);
        self.vitals.remove(&key);
    }

    /// E70: `Inventory#getSelectedItem()` — the item name in the selected
    /// hotbar slot, `None` for an empty hand.
    pub fn selected_item_name(&self, key: u64) -> Option<&'static str> {
        let inv = self.inventories.get(&key)?;
        let stack = inv.slot(inv.selected());
        crate::items::item_registry().name_of(stack.item? as usize)
    }

    /// E70: `ItemStack.shrink(1)` on the selected slot (`BlockItem` placement).
    /// Returns true when a stack was actually decremented.
    pub fn consume_selected_item(&mut self, key: u64) -> bool {
        let Some(inv) = self.inventories.get_mut(&key) else {
            return false;
        };
        let selected = inv.selected();
        let stack = inv.slot(selected);
        if stack.count == 0 || stack.item.is_none() {
            return false;
        }
        let item = stack.item.expect("checked above");
        let left = stack.count - 1;
        inv.set_slot(selected, crate::inventory::Stack::of(item, left));
        inv.bump_state();
        true
    }

    /// E71: `ItemStack.hurtAndBreak` on the selected slot — the durability path
    /// behind `Item#mineBlock`. Returns the item id when the tool broke, so the
    /// caller can report it.
    ///
    /// `processDurabilityChange` short-circuits to 0 for a stack without
    /// `MAX_DAMAGE` (`ItemStack.java:476-483`); `applyDamage` clamps at
    /// `getMaxDamage()` and `shrink(1)`s once `isBroken()` is true
    /// (`ItemStack.java:491-500`). Enchantment-based reductions (Unbreaking)
    /// are not modelled — see the E71 boundaries.
    pub fn hurt_held_tool(&mut self, key: u64, amount: u32) -> Option<u32> {
        if amount == 0 {
            return None;
        }
        let Some(inv) = self.inventories.get_mut(&key) else {
            return None;
        };
        let selected = inv.selected();
        let stack = inv.slot(selected);
        let Some(item) = stack.item else {
            return None;
        };
        if stack.count == 0 {
            return None;
        }
        let max = crate::items::item_registry()
            .by_id(item as usize)
            .map_or(0, |i| i.max_damage as u32);
        if max == 0 {
            return None; // not a damageable item
        }
        let damage = stack.damage.saturating_add(amount).min(max);
        inv.set_slot(selected, crate::inventory::Stack::damaged(item, stack.count, damage));
        inv.bump_state();
        if damage >= max {
            // `applyDamage` → `isBroken()` → `shrink(1)`; tools stack to 1, so
            // the slot ends up empty.
            let left = stack.count - 1;
            inv.set_slot(selected, crate::inventory::Stack::of(item, left));
            inv.bump_state();
            return Some(item);
        }
        None
    }

    /// One pickup pass (`ItemEntity.tick` → `playerTouch`): age every ground
    /// stack by one tick, then let the nearest player inside
    /// `PICKUP_RADIUS_SQR` collect it (merging into a matching stack or an empty
    /// slot; the entity is removed when its count reaches zero).
    pub fn tick_pickup(&mut self) -> crate::inventory::PickupOutcome {
        use crate::inventory::PickupOutcome;
        let mut outcome = PickupOutcome::default();
        if self.dropped_items.is_empty() || self.inventories.is_empty() {
            for item in self.dropped_items.values_mut() {
                item.age = item.age.saturating_add(1);
            }
            return outcome;
        }
        // E75: 死掉的玩家不能拾取（否则死亡掉落的整包会被自己立刻捡回去）。
        let players: Vec<(u64, (f64, f64, f64))> = self
            .players
            .iter()
            .filter(|(k, _)| self.vitals.get(k).map_or(true, |v| !v.is_dead()))
            .map(|(k, p)| (*k, *p))
            .collect();
        let keys: Vec<u32> = self.dropped_items.keys().copied().collect();
        for id in keys {
            let Some(mut item) = self.dropped_items.get(&id).copied() else { continue };
            item.age = item.age.saturating_add(1);
            if item.age < crate::inventory::PICKUP_DELAY_TICKS {
                self.dropped_items.insert(id, item);
                continue;
            }
            // Nearest player whose inflated box touches the stack:
            // `Entity#playerTouch` fires when
            // `player.getBoundingBox().inflate(1.0, 0.5, 1.0).intersects(item box)`
            // — player box is 0.6×1.8×0.6, item box 0.25³, so the test is
            // |dx|,|dz| <= 1.3 + 0.125 and feet-0.5-0.125 <= iy <= feet+1.8+0.5+0.125.
            let mut best: Option<(u64, f64)> = None;
            for (key, pos) in &players {
                let dx = (item.pos.0 - pos.0).abs();
                let dz = (item.pos.2 - pos.2).abs();
                let iy = item.pos.1;
                let y_lo = pos.1 - 0.5 - 0.125;
                let y_hi = pos.1 + 1.8 + 0.5 + 0.125;
                if dx <= 1.425 && dz <= 1.425 && iy >= y_lo && iy <= y_hi {
                    let d2 = dx * dx + dz * dz + (iy - pos.1).powi(2);
                    if best.map_or(true, |(_, b)| d2 < b) {
                        best = Some((*key, d2));
                    }
                }
            }
            let Some((key, _)) = best else {
                self.dropped_items.insert(id, item);
                continue;
            };
            let Some(inv) = self.inventories.get_mut(&key) else {
                self.dropped_items.insert(id, item);
                continue;
            };
            let before: Vec<crate::inventory::Stack> =
                (0..crate::inventory::SLOT_COUNT).map(|i| inv.slot(i)).collect();
            let leftover = inv.add(item.item, item.count);
            let taken = item.count - leftover;
            if taken > 0 {
                // E84: 客户端要播「物品飞向玩家」的动画（CB 34）。
                outcome.taken.push((id, key, taken));
                inv.pickups += 1;
                inv.bump_state();
                for slot in 0..crate::inventory::SLOT_COUNT {
                    let now = inv.slot(slot);
                    if now != before[slot] {
                        outcome.slots.push((key, slot, now));
                    }
                }
            }
            if leftover == 0 {
                self.dropped_items.remove(&id);
                outcome.removed.push(id);
            } else {
                item.count = leftover;
                self.dropped_items.insert(id, item);
                outcome.updated.push(item);
            }
        }
        outcome
    }

    /// E84: `ItemEntity#tick` 的竖直部分 —— 重力积分 + 落到实心方块顶面。
    ///
    /// 返回 `(entity id, dy)`，由连接层转成 CB 50 `move_entity_pos`；
    /// 已经落地的物品不再产生条目（不再发移动包）。
    pub fn tick_items_at(&mut self, now: std::time::Instant) -> Vec<(u32, f64)> {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut moves = Vec::new();
        let Some(mut last) = self.last_item_tick else {
            self.last_item_tick = Some(now);
            return moves;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            moves.extend(self.step_items());
            last += STEP;
            ran += 1;
        }
        moves
    }

    /// 一 tick 的物品物理（`Entity#applyGravity` 0.04 + 空中阻尼 0.98）。
    fn step_items(&mut self) -> Vec<(u32, f64)> {
        let ids: Vec<u32> = self.dropped_items.keys().copied().collect();
        let mut moves = Vec::new();
        for id in ids {
            let Some(mut item) = self.dropped_items.get(&id).copied() else { continue };
            if item.on_ground {
                continue;
            }
            let prev_y = item.pos.1;
            item.vy = (item.vy - 0.04) * 0.98;
            let next_y = prev_y + item.vy;
            let (bx, bz) = (item.pos.0.floor() as i32, item.pos.2.floor() as i32);
            let foot = next_y.floor() as i32;
            let top = (foot + 1) as f64;
            let solid = self
                .block((bx, foot, bz))
                .map(|b| block_name_of(b) != "air")
                .unwrap_or(false);
            if item.vy < 0.0 && solid && prev_y >= top - 1e-9 {
                item.pos.1 = top;
                item.vy = 0.0;
                item.on_ground = true;
                moves.push((id, top - prev_y));
            } else {
                item.pos.1 = next_y;
                moves.push((id, next_y - prev_y));
            }
            self.dropped_items.insert(id, item);
        }
        moves
    }

    /// E66: 20 Hz world-level gate for `tick_pickup` (same shape as the other
    /// `tick_*_at` helpers, so N connections never pick twice per tick).
    pub fn tick_pickup_at(&mut self, now: std::time::Instant) -> crate::inventory::PickupOutcome {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut outcome = crate::inventory::PickupOutcome::default();
        let Some(mut last) = self.last_pickup_tick else {
            self.last_pickup_tick = Some(now);
            return outcome;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            let step = self.tick_pickup();
            outcome.slots.extend(step.slots);
            outcome.removed.extend(step.removed);
            outcome.updated.extend(step.updated);
            outcome.taken.extend(step.taken);
            last += STEP;
            ran += 1;
        }
        outcome
    }

    // ---------------------------------------------------------------------
    // E67: container windows (chest / hopper)
    // ---------------------------------------------------------------------

    /// `ChestBlock#useWithoutItem` / `HopperBlock#useWithoutItem` →
    /// `ServerPlayer#openMenu`: allocate a container id, make sure the runtime
    /// container exists and remember the open menu.
    pub fn open_container(&mut self, key: u64, pos: Pos, kind: crate::containers::MenuKind) -> u32 {
        self.block_entities.ensure_container(pos, kind.container_kind());
        let id = self.next_container_id;
        self.next_container_id += 1;
        self.menus.insert(key, crate::containers::OpenMenu {
            container_id: id,
            kind,
            pos,
            state_id: 1,
            carried: crate::inventory::Stack::EMPTY,
        });
        id
    }

    pub fn open_menu(&self, key: u64) -> Option<&crate::containers::OpenMenu> {
        self.menus.get(&key)
    }

    /// The content packet body for an open menu (CB 19).
    pub fn menu_content_payload(&self, key: u64) -> Option<Vec<u8>> {
        let menu = self.menus.get(&key)?;
        let container = self.block_entities.slots_of(menu.pos).unwrap_or_default();
        let inv = self.inventories.get(&key).cloned().unwrap_or_default();
        let stacks = crate::containers::menu_content(menu.kind, &container, &inv);
        Some(crate::inventory::encode_set_content(
            menu.container_id,
            menu.state_id,
            &stacks,
            &menu.carried,
        ))
    }

    /// Apply one `container_click` to the open menu. Returns the new state id
    /// and the menu slots whose contents changed (for CB 21), or `None` when
    /// there is no matching open menu.
    pub fn click_menu(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<(i32, Vec<(i16, crate::inventory::Stack)>)> {
        let (kind, pos) = {
            let menu = self.menus.get(&key)?;
            if menu.container_id != click.container_id {
                return None;
            }
            (menu.kind, menu.pos)
        };
        let mut slots = self.block_entities.slots_of(pos).unwrap_or_default();
        let mut inv = self.inventories.remove(&key).unwrap_or_default();
        let (changed, carried, state_id) = {
            let menu = self.menus.get_mut(&key)?;
            let changed = {
                let mut view = crate::containers::MenuView {
                    kind,
                    container: &mut slots,
                    inventory: &mut inv,
                };
                crate::containers::apply_click(&mut view, &mut menu.carried, click)
            };
            menu.state_id = menu.state_id.wrapping_add(1);
            (changed, menu.carried, menu.state_id)
        };
        self.block_entities.set_slots(pos, &slots);
        inv.dirty = true;
        self.inventories.insert(key, inv);
        let inv = self.inventories.get(&key).expect("just inserted");
        let updates: Vec<(i16, crate::inventory::Stack)> = changed
            .iter()
            .map(|&slot| (slot, crate::containers::read_menu_slot(kind, &slots, inv, slot)))
            .collect();
        let _ = carried;
        Some((state_id, updates))
    }

    /// `ServerPlayer#doCloseContainer`: return the carried stack to the
    /// inventory (dropping the remainder on the floor like vanilla's
    /// `drop(container)` path is left to the caller).
    pub fn close_container(&mut self, key: u64) -> Option<crate::containers::OpenMenu> {
        let menu = self.menus.remove(&key)?;
        if !menu.carried.is_empty() {
            if let Some(item) = menu.carried.item {
                if let (Some(inv), Some(_)) = (self.inventories.get_mut(&key), Some(menu.carried.count)) {
                    let leftover = inv.add(item, menu.carried.count);
                    if leftover > 0 {
                        let id = self.take_entity_id();
                        self.dropped_items.insert(
                            id,
                            crate::inventory::DroppedItem::new(
                                id,
                                (menu.pos.0 as f64 + 0.5, menu.pos.1 as f64 + 1.0, menu.pos.2 as f64 + 0.5),
                                item,
                                leftover,
                            ),
                        );
                    }
                }
            }
        }
        Some(menu)
    }

    /// E65: a world backed by an Anvil directory. The stored `level.dat` seed
    /// wins over the argument so a restarted server regenerates the same world.
    pub fn with_storage(seed: u64, dir: impl AsRef<std::path::Path>) -> Self {
        let mut world = BlockWorld::new(seed);
        let storage = crate::storage::WorldStorage::open(dir);
        world.seed = storage.level.seed as u64;
        world.spawner = crate::mob_spawn::MobSpawner::new(world.seed);
        world.mob_ai = crate::mob_ai::MobAi::new(world.seed);
        world.redstone = crate::redstone_runtime::RedstoneRuntime::new(world.seed);
        // E76: 时钟/天气从 `level.dat` 恢复（读不到就是默认值：第 0 天白天、晴）。
        world.clock = crate::worldclock::WorldClock {
            game_time: storage.level.game_time,
            day_time: storage.level.day_time,
            ticking: true,
        };
        world.weather = crate::worldclock::Weather {
            raining: storage.level.raining,
            thundering: storage.level.thundering,
            rain_time: storage.level.rain_time.max(1),
            thunder_time: storage.level.thunder_time.max(1),
            rain_level: if storage.level.raining { 1.0 } else { 0.0 },
            thunder_level: if storage.level.thundering { 1.0 } else { 0.0 },
        };
        // E79: 世界规则也来自 `level.dat`。
        world.difficulty = crate::food::Difficulty::from_id(storage.level.difficulty)
            .unwrap_or(crate::food::Difficulty::Normal);
        world.natural_regen = storage.level.natural_regen;
        // E105: state 覆盖从 sidecar 恢复（重启后 `wall_torch[facing=east]` 仍保持）。
        world.states = crate::storage::WorldStorage::load_state_overrides(storage.root())
            .into_iter()
            .map(|(x, y, z, state)| ((x, y, z), state))
            .collect();
        world.storage = Some(storage);
        world
    }

    /// E65: `ChunkMap`/`ChunkStorage` read path — a stored chunk is used as-is,
    /// only a miss falls through to generation (and is queued for saving so the
    /// first generation is persisted exactly like vanilla's
    /// `ChunkStatus.LIGHT` → `save`).
    pub fn get_or_generate(&mut self, cx: i32, cz: i32) -> &mut WorldChunk {
        if !self.chunks.contains_key(&(cx, cz)) {
            let stored = self.storage.as_mut().and_then(|s| s.load_chunk(cx, cz));
            let chunk = stored.unwrap_or_else(|| generate_chunk(cx, cz, self.seed));
            // E82: 从方块实体的 `Items` 恢复箱子/漏斗内容。
            let restored = Self::container_items_from_chunk(&chunk);
            self.chunks.insert((cx, cz), chunk);
            for (pos, slots) in restored {
                self.block_entities.ensure_container(
                    pos,
                    if slots.len() <= 5 {
                        crate::block_entities::ContainerKind::Hopper
                    } else {
                        crate::block_entities::ContainerKind::Chest
                    },
                );
                self.block_entities.set_slots(pos, &slots);
            }
            self.dirty_chunks.insert((cx, cz));
        }
        self.chunks.get_mut(&(cx, cz)).expect("chunk just inserted")
    }

    /// E65: how many chunks actually came back from disk (probe diagnostic).
    pub fn chunks_loaded_from_storage(&self) -> u64 {
        self.storage.as_ref().map_or(0, |s| s.chunks_loaded)
    }

    /// E65: write every dirty chunk + `level.dat`, then flush region images.
    pub fn save_world(&mut self) -> Result<(), String> {
        let keys: Vec<(i32, i32)> = self.dirty_chunks.iter().copied().collect();
        // E82: 先把运行时容器内容嵌进区块快照，再拿 `&mut self.storage`
        // （否则与 `&self` 借用冲突）。
        let mut snapshots = Vec::with_capacity(keys.len());
        for &(cx, cz) in &keys {
            if let Some(chunk) = self.chunks.get(&(cx, cz)) {
                let mut copy = chunk.clone();
                self.embed_container_items(&mut copy);
                snapshots.push(copy);
            }
        }
        let Some(storage) = self.storage.as_mut() else { return Ok(()) };
        for chunk in &snapshots {
            storage.save_chunk(chunk)?;
        }
        storage.level.seed = self.seed as i64;
        // E76: 时钟/天气一起落盘
        storage.level.day_time = self.clock.day_time;
        storage.level.game_time = self.clock.game_time;
        storage.level.raining = self.weather.raining;
        storage.level.thundering = self.weather.thundering;
        storage.level.rain_time = self.weather.rain_time.max(0);
        storage.level.thunder_time = self.weather.thunder_time.max(0);
        // E79
        storage.level.difficulty = self.difficulty.id();
        storage.level.natural_regen = self.natural_regen;
        // E105: state 覆盖不在区块 NBT 里，单独写 sidecar。
        // 这一步失败**不能**阻断世界保存（覆盖表丢了只是朝向回默认，
        // 而 flush 才是容器/方块数据的落盘点）。
        let overrides: Vec<(i32, i32, i32, u32)> = self
            .states
            .iter()
            .map(|(p, s)| (p.0, p.1, p.2, *s))
            .collect();
        if let Err(e) = storage.save_state_overrides(&overrides) {
            eprintln!("state_overrides: {e}");
        }
        storage.flush()?;
        storage.save_level()?;
        // E72: `MinecraftServer.saveEverything` also saves every player.
        let players: Vec<(u64, String)> = self
            .player_names
            .iter()
            .map(|(k, n)| (*k, n.clone()))
            .collect();
        for (key, name) in players {
            if let Some(inv) = self.inventories.get(&key) {
                // E73: the same file also carries health / food / xp / gamemode.
                let vitals = self.vitals.get(&key).copied().unwrap_or_default();
                // 字段级借用（不能调 `self.stored_pose()`：那会与上面的
                // `&mut self.storage` 冲突）。
                let pos = self.players.get(&key).copied();
                let rotation = self.player_rot.get(&key).copied();
                let last_death = self.last_death_pos.get(&key).copied();
                storage.save_player(
                    &name,
                    &crate::storage::StoredPlayer {
                        inventory: inv.clone(), vitals, pos, rotation, last_death,
                    },
                )?;
            }
        }
        self.dirty_chunks.clear();
        self.last_save = Some(std::time::Instant::now());
        Ok(())
    }

    /// E65: `MinecraftServer.saveEverything` — autosave every `AUTOSAVE_TICKS`
    /// (6000 ticks = 5 min of wall clock, since our ticks are wall-clocked).
    pub fn maybe_autosave(&mut self, now: std::time::Instant) -> bool {
        if self.storage.is_none() || self.dirty_chunks.is_empty() {
            return false;
        }
        let due = match self.last_save {
            Some(last) => now.duration_since(last).as_secs() >= 300,
            None => true,
        };
        if !due {
            return false;
        }
        self.save_world().is_ok()
    }

    /// Current block id at (x,y,z): None when the chunk is not loaded or y is
    /// outside the world.
    pub fn block(&self, pos: Pos) -> Option<u32> {
        let (x, y, z) = pos;
        if y < MIN_Y || y >= MIN_Y + HEIGHT {
            return None;
        }
        let chunk = self.chunks.get(&(x >> 4, z >> 4))?;
        let lx = (x & 15) as usize;
        let lz = (z & 15) as usize;
        Some(chunk.block_at(lx, y, lz))
    }

    /// Set a block through the vanilla `Level#setBlockAndUpdate` surface: the
    /// mutation plus the neighbour notifications (S2: fluid scheduling +
    /// lava/water conversion). Returns false when the position is outside the
    /// world.
    pub fn set_block(&mut self, pos: Pos, id: u32) -> bool {
        if !self.set_block_raw(pos, id) {
            return false;
        }
        self.notify_block_change(pos);
        // E95 (M4-3): 方块变化后，这一格与上方一格在下一 tick 重判
        // `canSurvive`（原版 `neighborChanged` → `scheduleTick(pos, 1, NORMAL)`）。
        self.block_ticks
            .schedule(pos, 1, crate::block_ticks::TickPriority::Normal);
        let (sx, sy, sz) = pos;
        self.block_ticks
            .schedule((sx, sy + 1, sz), 1, crate::block_ticks::TickPriority::Normal);
        // E97: 普通 `set_block` 总是回到默认状态，清掉旧的属性覆盖。
        self.states.remove(&pos);
        // E96: 作物登记/注销（`age` 从 0 开始；非作物则清掉旧 age）。
        if crate::crop_growth::crop_index(id).is_some() {
            self.crops.plant(pos);
        } else {
            self.crops.remove(pos);
            // E106: 这些方块没有 `age` 属性，但同样要在 RandomTick 里被采样。
            if matches!(
                block_name_of(id),
                "grass_block" | "sugar_cane" | "cactus"
            ) {
                self.crops.activate(pos);
            }
        }
        // E83: 放下（或挖掉）方块后，这一格与上方一格都要重新判重力。
        if is_gravity_block(block_name_of(id)) {
            self.gravity_queue.insert(pos);
        }
        let (x, y, z) = pos;
        if let Some(above) = self.block((x, y + 1, z)) {
            if is_gravity_block(block_name_of(above)) {
                self.gravity_queue.insert((x, y + 1, z));
            }
        }
        true
    }

    /// E97 (M4-2): place a block **with its state properties**
    /// (`setblock ... wall_torch[facing=east]`).
    ///
    /// The property list must cover every property of the block; anything else
    /// falls back to the default state (never guesses a partial combination).
    pub fn set_block_with_props(
        &mut self,
        pos: Pos,
        block_id: u32,
        props: &[(&str, &str)],
    ) -> bool {
        if !self.set_block(pos, block_id) {
            return false;
        }
        let default = crate::block_states::state_of(block_id);
        let state = crate::state_props::state_id_or_default(block_id, props);
        if state != default {
            self.states.insert(pos, state);
        }
        // E98: tell the wire what was actually placed (the resolved state, not
        // the block's default state).
        self.prop_broadcast.push((pos, self.state_at(pos)));
        true
    }

    /// E98: drain the pending state-aware block updates (CB 5 sources).
    pub fn take_prop_broadcast(&mut self) -> Vec<(Pos, u32)> {
        std::mem::take(&mut self.prop_broadcast)
    }

    /// E103: drain the item entities spawned this tick (CB 1 + CB 92 sources).
    pub fn take_item_spawns(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.pending_item_spawns)
    }

    /// E107: drain the packets queued by RCON/debug commands.
    pub fn take_client_packets(&mut self) -> Vec<(u32, Vec<u8>)> {
        std::mem::take(&mut self.pending_client_packets)
    }

    /// E97: the wire state id at `pos` — an explicit property override when set,
    /// otherwise the default state plus the out-of-band crop `age` (E96).
    pub fn state_at(&self, pos: Pos) -> u32 {
        if let Some(&state) = self.states.get(&pos) {
            return state;
        }
        let Some(id) = self.block(pos) else { return 0 };
        let base = crate::block_states::state_of(id);
        if let Some(age) = self.crops.age_at(pos) {
            return base + age as u32;
        }
        base
    }

    /// E95 (M4-3): advance the generic `LevelTicks<BlockPos>` queue by one game
    /// tick, run `canSurvive` on everything that came due and remove the blocks
    /// that lost their support. Returns `(pos, removed id)` for CB 8 broadcast.
    pub fn tick_block_ticks(&mut self) -> Vec<(Pos, u32)> {
        let now = self.block_ticks.ticks + 1;
        self.block_ticks.advance(now);
        let due = self.block_ticks.collect_due(now);
        let mut removed = Vec::new();
        for pos in due {
            let Some(id) = self.block(pos) else { continue };
            if id == 0 || self.can_survive(id, pos) {
                continue;
            }
            // `Level.removeBlock` — the block is gone, so its loot must not
            // vanish with it.
            if self.set_block(pos, 0) {
                // E102: `Block#dropResources(state, level, pos)` with the default
                // parameters (no silk touch, harvestable). Blocks whose loot
                // table is not modelled fall back to "drops itself", which is
                // exactly right for torches/plants/saplings — and the wall form
                // drops its standing counterpart (`wall_torch` → `torch`).
                let name = block_name_of(id);
                let drops: Vec<(String, u32)> = match block_drops(name, false, true) {
                    Some(v) => v.into_iter().map(|d| (d.item.to_string(), d.count)).collect(),
                    None if !matches!(name, "air" | "water" | "lava" | "bedrock") => {
                        vec![(bare_block_form(name), 1)]
                    }
                    None => Vec::new(),
                };
                if !drops.is_empty() {
                    let (bx, by, bz) = pos;
                    let stack_pos = (bx as f64 + 0.5, by as f64 + 0.5, bz as f64 + 0.5);
                    for (item_name, count) in drops {
                        let entity_id = self.take_entity_id();
                        if let Some(item_id) = item_id_of(&item_name) {
                            self.dropped_items.insert(
                                entity_id,
                                crate::inventory::DroppedItem {
                                    entity_id,
                                    pos: stack_pos,
                                    age: 0,
                                    item: item_id as u32,
                                    count,
                                    vy: 0.0,
                                    on_ground: false,
                                },
                            );
                            self.pending_item_spawns.push(entity_id);
                        }
                    }
                }
                removed.push((pos, id));
            }
        }
        removed
    }

    /// E96 (M4-3): the `RandomTick` pass. Vanilla rolls `randomTickSpeed`
    /// positions per section; we sample only sections that contain a crop
    /// (same per-crop probability shape, bounded cost) and grow it one age step
    /// on a `1/26` roll (`getGrowthSpeed` pinned to `1.0F`).
    ///
    /// Returns `(pos, new wire state id)` for the CB 5 broadcast.
    pub fn tick_random_ticks(&mut self) -> Vec<(Pos, u32)> {
        let speed = self.crops.random_tick_speed.min(4096);
        if speed == 0 || self.crops.sections.is_empty() {
            return Vec::new();
        }
        let sections: Vec<(i32, i32, i32)> = self.crops.sections.iter().copied().collect();
        let mut out = Vec::new();
        for (sx, sy, sz) in sections {
            for _ in 0..speed {
                let rx = self.crops.next_u32();
                let ry = self.crops.next_u32();
                let rz = self.crops.next_u32();
                let pos = (
                    (sx << 4) + (rx % 16) as i32,
                    (sy << 4) + (ry % 16) as i32,
                    (sz << 4) + (rz % 16) as i32,
                );
                let Some(id) = self.block(pos) else { continue };
                // E106: 非作物方块走自己的 RandomTick 规则（草蔓延 / 甘蔗仙人掌长高）。
                let Some(def) = crate::crop_growth::crop_def(id) else {
                    if let Some(update) = self.random_tick_other(pos, id) {
                        out.push(update);
                    }
                    continue;
                };
                if self.crops.next_u32() % 26 != 0 {
                    continue;
                }
                let age = self.crops.age_at(pos).unwrap_or(0);
                if age >= def.max_age {
                    continue;
                }
                let new_age = age + 1;
                self.crops.set_age(pos, new_age);
                let state = crate::block_states::state_of(id) + new_age as u32;
                out.push((pos, state));
            }
        }
        out
    }

    /// E106: 非作物的 `RandomTick` 规则。
    ///
    /// - `grass_block`：随机选一个水平邻居，若是 `dirt` 且其上方是空气 → 蔓延。
    ///   （原版还要求上方光照，这里按“上方是空气”近似，见交接单的边界说明。）
    /// - `sugar_cane` / `cactus`：顶端且整列高度 < 3 → 上方长一格。
    fn random_tick_other(&mut self, pos: Pos, id: u32) -> Option<(Pos, u32)> {
        let name = block_name_of(id);
        let (x, y, z) = pos;
        match name {
            "grass_block" => {
                let dirs = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)];
                let (dx, dz) = dirs[(self.crops.next_u32() as usize) % 4];
                let target = (x + dx, y, z + dz);
                if self.block(target).is_some_and(|t| block_name_of(t) == "dirt")
                    && self
                        .block((target.0, target.1 + 1, target.2))
                        .is_some_and(|t| block_name_of(t) == "air")
                {
                    let grass = crate::worldgen::block_id("grass_block")?;
                    if self.set_block(target, grass) {
                        return Some((target, crate::block_states::state_of(grass)));
                    }
                }
                None
            }
            "sugar_cane" | "cactus" => {
                let above = (x, y + 1, z);
                if !self
                    .block(above)
                    .is_some_and(|t| block_name_of(t) == "air")
                {
                    return None;
                }
                // 只有整列的顶端才能长高。
                if self
                    .block((x, y + 1, z))
                    .is_some_and(|t| block_name_of(t) == name)
                {
                    return None;
                }
                let mut height = 1;
                let mut cur = (x, y - 1, z);
                while self.block(cur).is_some_and(|t| block_name_of(t) == name) && height < 4 {
                    height += 1;
                    cur = (cur.0, cur.1 - 1, cur.2);
                }
                if height >= 3 {
                    return None;
                }
                let new_id = crate::worldgen::block_id(name)?;
                if self.set_block(above, new_id) {
                    return Some((above, crate::block_states::state_of(new_id)));
                }
                None
            }
            _ => None,
        }
    }

    /// E95: `BlockState.canSurvive(LevelReader, BlockPos)`.
    pub fn can_survive(&self, id: u32, pos: Pos) -> bool {
        let name = block_name_of(id);
        let below = self.block((pos.0, pos.1 - 1, pos.2));
        match crate::blocks::support_requirement(name) {
            crate::blocks::SupportRequirement::None => true,
            crate::blocks::SupportRequirement::SolidBelow => {
                below.is_some_and(crate::worldgen::is_solid)
            }
            crate::blocks::SupportRequirement::SoilBelow => {
                below.is_some_and(|b| crate::blocks::is_soil(block_name_of(b)))
            }
            crate::blocks::SupportRequirement::SandBelow => {
                below.is_some_and(|b| {
                    matches!(block_name_of(b), "minecraft:sand" | "minecraft:red_sand")
                })
            }
            crate::blocks::SupportRequirement::SideSolid => {
                let (x, y, z) = pos;
                // E97: with a `facing` property we mirror `WallTorchBlock`
                // exactly — the support must be on the opposite side. Without
                // one (E96 behaviour) any solid neighbour counts.
                if let Some(facing) =
                    crate::state_props::state_value(self.state_at(pos), "facing")
                {
                    // `WallTorchBlock.FACING` is the direction the torch *points*
                    // (away from the wall), so the support sits on
                    // `FACING.getOpposite()` — north<->south, west<->east.
                    let side = match facing {
                        "north" => (x, y, z + 1),
                        "south" => (x, y, z - 1),
                        "west" => (x + 1, y, z),
                        "east" => (x - 1, y, z),
                        _ => return true,
                    };
                    return self.block(side).is_some_and(crate::worldgen::is_solid);
                }
                [(x - 1, y, z), (x + 1, y, z), (x, y, z - 1), (x, y, z + 1)]
                    .iter()
                    .any(|&side| self.block(side).is_some_and(crate::worldgen::is_solid))
            }
        }
    }

    /// E83: 推进重力方块（M4-3 的第一块）。返回需要广播的 `(pos, 新 id)`。
    pub fn tick_gravity_at(&mut self, now: std::time::Instant) -> Vec<(Pos, u32)> {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX: usize = 64;
        let due = match self.last_gravity_tick {
            Some(last) => now.duration_since(last) >= STEP,
            None => true,
        };
        if !due {
            return Vec::new();
        }
        self.last_gravity_tick = Some(now);
        let mut updates = Vec::new();
        let pending: Vec<Pos> = self.gravity_queue.iter().copied().take(MAX).collect();
        for pos in pending {
            self.gravity_queue.remove(&pos);
            let (x, y, z) = pos;
            let Some(id) = self.block(pos) else { continue };
            if !is_gravity_block(block_name_of(id)) {
                continue;
            }
            let below = (x, y - 1, z);
            let Some(target) = self.block(below) else { continue };
            if block_name_of(target) != "air" {
                continue;
            }
            self.set_block_raw(pos, crate::worldgen::AIR);
            self.set_block_raw(below, id);
            updates.push((pos, crate::worldgen::AIR));
            updates.push((below, id));
            if let Some(above) = self.block((x, y + 1, z)) {
                if is_gravity_block(block_name_of(above)) {
                    self.gravity_queue.insert((x, y + 1, z));
                }
            }
            self.gravity_queue.insert(below);
        }
        updates
    }

    /// The mutation alone, without neighbour notifications (vanilla
    /// `Level#setBlock` without the UPDATE_NEIGHBORS flag).
    pub fn set_block_raw(&mut self, pos: Pos, id: u32) -> bool {
        let (x, y, z) = pos;
        if y < MIN_Y || y >= MIN_Y + HEIGHT {
            return false;
        }
        let cx = x >> 4;
        let cz = z >> 4;
        let chunk = self.get_or_generate(cx, cz);
        let lx = (x & 15) as usize;
        let lz = (z & 15) as usize;
        chunk.set_block_in_section(lx, y, lz, id);
        // A block write resets the fluid state: a fluid block becomes a source.
        self.fluid_levels.remove(&pos);
        // E65: queue the chunk for the next Anvil save.
        self.dirty_chunks.insert((cx, cz));
        // E91: a placed/removed emitter or an opaque block changes the
        // chunk's light field. Recompute once per tick, not per write.
        self.light_dirty.insert((cx, cz));
        true
    }

    /// E91 (M4-2): drain the dirty chunk set, recompute each chunk's block
    /// light with `light_engine`, and return the wire payloads for CB 49
    /// `light_update`. Sky light is static in this world model, so the delta
    /// carries **only** the block layer (vanilla sends only changed layers).
    pub fn take_light_updates(
        &mut self,
    ) -> Vec<(i32, i32, crate::chunk_packet::LightUpdateData)> {
        use crate::chunk_packet::LightUpdateData;
        use crate::worldgen::SECTION_COUNT;
        let dirty: std::collections::BTreeSet<(i32, i32)> =
            std::mem::take(&mut self.light_dirty);

        // E93 (M4-4 follow-up): solve a 3x3 region whenever all nine chunks
        // are loaded, so block light crosses chunk borders instead of being
        // cut off (E91's documented limitation). At the view edge fall back
        // to the single-chunk solver. Overlapping dirty regions are merged
        // by chunk coordinate so each chunk is solved once.
        let mut solved: std::collections::BTreeMap<(i32, i32), Vec<u8>> =
            std::collections::BTreeMap::new();
        for &(cx, cz) in &dirty {
            if let Some(results) = crate::light_engine::solve_region((cx, cz), &self.chunks) {
                for (pos, field) in results {
                    solved.insert(pos, field);
                }
            } else if let Some(chunk) = self.chunks.get(&(cx, cz)) {
                solved.insert((cx, cz), crate::light_engine::solve(&chunk.sections));
            }
        }

        // Emit the dirty (centre) chunks first: probes expect the packet for
        // the chunk they just edited, not an alphabetically earlier neighbour.
        let mut order: Vec<(i32, i32)> = dirty.iter().copied().collect();
        for pos in solved.keys() {
            if !dirty.contains(pos) {
                order.push(*pos);
            }
        }

        let mut out = Vec::new();
        for pos in order {
            let Some(field) = solved.get(&pos) else { continue };
            let Some(chunk) = self.chunks.get_mut(&pos) else { continue };
            let before: Vec<Vec<i8>> = chunk
                .sections
                .iter()
                .map(|s| s.block_light.data.clone())
                .collect();
            crate::light_engine::apply_to_sections(&mut chunk.sections, field);
            // Only send CB 49 for chunks whose light field really changed —
            // a 3x3 solve touches nine chunks but usually only one differs.
            let changed = chunk
                .sections
                .iter()
                .zip(before.iter())
                .any(|(s, b)| s.block_light.data != *b);
            if !changed {
                continue;
            }
            let mut block_y_mask = 0u64;
            let mut empty_block_y_mask = 0u64;
            let mut block_updates = Vec::new();
            for (si, section) in chunk.sections.iter().enumerate() {
                if section.block_light.data.iter().any(|&b| b != 0) {
                    block_y_mask |= 1u64 << si;
                    block_updates.push(section.block_light.data.clone());
                } else {
                    empty_block_y_mask |= 1u64 << si;
                }
            }
            debug_assert_eq!(block_updates.len(), block_y_mask.count_ones() as usize);
            debug_assert_eq!(block_y_mask | empty_block_y_mask, (1u64 << SECTION_COUNT) - 1);
            out.push((
                pos.0,
                pos.1,
                LightUpdateData {
                    sky_y_mask: 0,
                    block_y_mask,
                    empty_sky_y_mask: 0,
                    empty_block_y_mask,
                    sky_updates: Vec::new(),
                    block_updates,
                },
            ));
        }
        out
    }

    /// The fluid state at pos (`Level#getFluidState`), None for a non-fluid.
    pub fn fluid_state(&self, pos: Pos) -> Option<crate::fluid_dynamics::FluidState> {
        let kind = match self.block(pos)? {
            crate::worldgen::WATER => crate::fluids::FluidKind::Water,
            crate::worldgen::LAVA => crate::fluids::FluidKind::Lava,
            _ => return None,
        };
        Some(
            self.fluid_levels
                .get(&pos)
                .copied()
                .unwrap_or_else(|| crate::fluid_dynamics::FluidState::source(kind)),
        )
    }

    /// Write a fluid state (block id + LEVEL/FALLING) without notifications.
    pub fn set_fluid_raw(&mut self, pos: Pos, state: crate::fluid_dynamics::FluidState) -> bool {
        if !self.set_block_raw(pos, state.block_id()) {
            return false;
        }
        if !state.source {
            self.fluid_levels.insert(pos, state);
        }
        true
    }

    /// E92 (G1.6): record a decoded SB 14 `client_information` for this
    /// player. The debug surface (`session`) exposes the scalar fields so an
    /// offline probe can prove the packet was really decoded, not just ignored.
    pub fn set_client_information(
        &mut self,
        key: u64,
        info: crate::client_info::ClientInformation,
    ) {
        self.session_counters.client_information_seen += 1;
        self.session_counters.client_view_distance = info.view_distance;
        self.session_counters.client_main_hand = info.main_hand;
        self.session_counters.client_language_len = info.language.len() as u32;
        self.client_information.insert(key, info);
    }

    /// `Level#setBlockAndUpdate` neighbour surface for this world model:
    /// `LiquidBlock.neighborChanged` / `updateShape` (schedule a fluid tick) and
    /// `LiquidBlock.shouldSpreadLiquid` (the lava + water conversions).
    pub fn notify_block_change(&mut self, pos: Pos) {
        use crate::fluid_dynamics::{offset, Dir};
        self.apply_lava_water_interaction(pos);
        let mut due: Vec<(Pos, crate::fluids::FluidKind)> = Vec::new();
        if let Some(st) = self.fluid_state(pos) {
            due.push((pos, st.kind));
        }
        for dir in Dir::ALL {
            let n = offset(pos, dir.step());
            if let Some(st) = self.fluid_state(n) {
                due.push((n, st.kind));
            }
        }
        for (p, kind) in due {
            let delay = self.fluid.tick_delay(kind);
            self.fluid.schedule(p, kind, delay);
        }
    }

    /// `LiquidBlock.shouldSpreadLiquid` for every lava cell touched by the
    /// change at `pos`: a lava SOURCE becomes obsidian, a flowing lava becomes
    /// cobblestone, and it stops spreading. `POSSIBLE_FLOW_DIRECTIONS` is
    /// DOWN + horizontal, so the checked neighbours are UP + horizontal.
    fn apply_lava_water_interaction(&mut self, pos: Pos) {
        use crate::fluid_dynamics::{offset, Dir};
        let mut candidates = vec![pos];
        for dir in Dir::ALL {
            let n = offset(pos, dir.step());
            if self.block(n) == Some(crate::worldgen::LAVA) {
                candidates.push(n);
            }
        }
        for lava_pos in candidates {
            if self.block(lava_pos) != Some(crate::worldgen::LAVA) {
                continue;
            }
            let Some(state) = self.fluid_state(lava_pos) else { continue };
            let mut touches_water = false;
            for dir in [Dir::Up, Dir::North, Dir::South, Dir::West, Dir::East] {
                let n = offset(lava_pos, dir.step());
                if let Some(ns) = self.fluid_state(n) {
                    if ns.kind == crate::fluids::FluidKind::Water {
                        touches_water = true;
                        break;
                    }
                }
            }
            if touches_water {
                let id = if state.source {
                    crate::fluid_dynamics::obsidian_block()
                } else {
                    crate::fluid_dynamics::cobblestone_block()
                };
                self.set_block_raw(lava_pos, id);
            }
        }
    }

    /// S2 (E56): advance the fluid runtime by exactly one server tick.
    pub fn tick_fluids(&mut self) -> Vec<(Pos, u32)> {
        // The runtime lives inside the world, so lend it out for the tick. The
        // in-world slot becomes a clock-identical stub that collects the
        // schedules made *during* the tick (spreadTo -> onPlace ->
        // scheduleTick); those are merged back afterwards.
        let mut rt = std::mem::take(&mut self.fluid);
        self.fluid = rt.stub_placeholder();
        let updates = rt.tick(self);
        let during = std::mem::take(&mut self.fluid);
        rt.absorb(during);
        self.fluid = rt;
        updates
    }

    /// S2 (E56): the 20 TPS gate used by every game-phase connection. Runs at
    /// most `catch_up` ticks and never more than one per 50 ms of wall clock,
    /// so concurrent connections do not accelerate the shared world.
    pub fn tick_fluids_at(&mut self, now: std::time::Instant) -> Vec<(Pos, u32)> {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut updates = Vec::new();
        let Some(mut last) = self.last_fluid_tick else {
            self.last_fluid_tick = Some(now);
            return updates;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            updates.extend(self.tick_fluids());
            last += STEP;
            ran += 1;
        }
        if ran > 0 {
            self.last_fluid_tick = Some(last);
        }
        updates
    }

    // ---------------------------------------------------------------------
    // S3 (E57): the world surface the natural-spawn pipeline reads
    // ---------------------------------------------------------------------

    pub fn chunk(&self, cx: i32, cz: i32) -> Option<&WorldChunk> {
        self.chunks.get(&(cx, cz))
    }

    /// `Level#getBiome(pos)`: global biome registry id of the 4×4×4 cell.
    pub fn biome_at(&self, pos: Pos) -> u32 {
        let (x, y, z) = pos;
        if y < MIN_Y || y >= MIN_Y + HEIGHT {
            return 0;
        }
        match self.chunks.get(&(x >> 4, z >> 4)) {
            Some(c) => c.biome_at((x & 15) as usize, y, (z & 15) as usize),
            None => 0,
        }
    }

    /// `Level#getBrightness(LightLayer.SKY, pos)` — 15 for unloaded cells so
    /// they never spawn a dark-loving mob.
    pub fn sky_light_at(&self, pos: Pos) -> u8 {
        let (x, y, z) = pos;
        if y < MIN_Y || y >= MIN_Y + HEIGHT {
            return 15;
        }
        match self.chunks.get(&(x >> 4, z >> 4)) {
            Some(c) => c.sky_light_at((x & 15) as usize, y, (z & 15) as usize),
            None => 15,
        }
    }

    /// `Level#getBrightness(LightLayer.BLOCK, pos)` — this server never
    /// computes block light (no light sources exist in the world model).
    pub fn block_light_at(&self, _pos: Pos) -> u8 {
        0
    }

    /// `Level#getMaxLocalRawBrightness(pos)` with a sky darkening of 0.
    pub fn raw_brightness(&self, pos: Pos) -> u8 {
        self.sky_light_at(pos).max(self.block_light_at(pos))
    }

    /// `LevelChunk#getHeight(WORLD_SURFACE, x, z)` — the first y above the
    /// highest non-air block.
    pub fn surface_height(&self, pos: Pos) -> i32 {
        let (x, _, z) = pos;
        match self.chunks.get(&(x >> 4, z >> 4)) {
            Some(c) => c.height_surface((x & 15) as usize, (z & 15) as usize),
            None => MIN_Y,
        }
    }

    /// Fluid kind at a cell (`Level#getFluidState` reduced to the two fluids).
    pub fn fluid_kind_at(&self, pos: Pos) -> Option<crate::fluids::FluidKind> {
        self.fluid_state(pos).map(|s| s.kind)
    }

    /// `BlockState#isValidSpawn` default: the block below is a sturdy full
    /// cube whose light emission is < 14 (lava is the only emitter here).
    pub fn mob_spawn_below_ok(&self, pos: Pos) -> bool {
        matches!(self.block((pos.0, pos.1 - 1, pos.2)), Some(b) if crate::worldgen::is_solid(b))
    }

    pub fn player_positions(&self) -> Vec<(f64, f64, f64)> {
        self.players.values().copied().collect()
    }

    pub fn set_player_pos(&mut self, key: u64, pos: (f64, f64, f64)) {
        self.players.insert(key, pos);
    }

    pub fn remove_player_pos(&mut self, key: u64) {
        self.players.remove(&key);
    }

    /// The loaded chunks a player can spawn mobs in: chebyshev chunk distance
    /// <= `NaturalSpawner.SPAWN_DISTANCE_CHUNK` (8).
    pub fn spawn_chunks(&self, players: &[(f64, f64, f64)]) -> Vec<(i32, i32)> {
        const R: i32 = crate::mob_spawn::SPAWN_DISTANCE_CHUNK;
        let mut keys: Vec<(i32, i32)> = self
            .chunks
            .keys()
            .copied()
            .filter(|(cx, cz)| {
                players.iter().any(|p| {
                    let px = (p.0 / 16.0).floor() as i32;
                    let pz = (p.2 / 16.0).floor() as i32;
                    (cx - px).abs() <= R && (cz - pz).abs() <= R
                })
            })
            .collect();
        keys.sort_unstable();
        keys
    }

    /// `ServerLevel#canSpawnEntitiesInChunk` — the chunk must be loaded.
    pub fn can_spawn_entities_in_chunk(&self, pos: Pos) -> bool {
        self.chunks.contains_key(&(pos.0 >> 4, pos.2 >> 4))
    }

    /// S3 (E57): one natural-spawn tick for the shared world.
    pub fn tick_spawns(&mut self, spawn_enemies: bool) -> crate::mob_spawn::SpawnOutcome {
        let mut sp = std::mem::take(&mut self.spawner);
        let outcome = sp.tick(self, spawn_enemies);
        self.spawner = sp;
        outcome
    }

    /// S3 (E57): 20 Hz gate, same shape as the fluid runtime.
    pub fn tick_spawns_at(
        &mut self,
        now: std::time::Instant,
        spawn_enemies: bool,
    ) -> crate::mob_spawn::SpawnOutcome {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut outcome = crate::mob_spawn::SpawnOutcome::default();
        let Some(mut last) = self.last_spawn_tick else {
            self.last_spawn_tick = Some(now);
            return outcome;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            let step = self.tick_spawns(spawn_enemies);
            outcome.spawned.extend(step.spawned);
            outcome.removed.extend(step.removed);
            last += STEP;
            ran += 1;
        }
        if ran > 0 {
            self.last_spawn_tick = Some(last);
        }
        outcome
    }

    // ---------------------------------------------------------------------
    // S4 (E58) / S5 (E59) / S6 (E60): world-level runtimes, all gated at
    // 20 Hz so N game-phase connections never accelerate the shared world.
    // ---------------------------------------------------------------------

    pub fn tick_ai(&mut self) -> crate::mob_ai::AiOutcome {
        let mut ai = std::mem::take(&mut self.mob_ai);
        let outcome = ai.tick(self);
        self.mob_ai = ai;
        outcome
    }

    pub fn tick_ai_at(&mut self, now: std::time::Instant) -> crate::mob_ai::AiOutcome {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut outcome = crate::mob_ai::AiOutcome::default();
        let Some(mut last) = self.last_ai_tick else {
            self.last_ai_tick = Some(now);
            return outcome;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            let step = self.tick_ai();
            outcome.moves.extend(step.moves);
            outcome.teleports.extend(step.teleports);
            outcome.removed.extend(step.removed);
            outcome.block_updates.extend(step.block_updates);
            outcome.explosions.extend(step.explosions);
            outcome.fire_damage += step.fire_damage;
            outcome.despawns += step.despawns;
            last += STEP;
            ran += 1;
        }
        if ran > 0 {
            self.last_ai_tick = Some(last);
        }
        outcome
    }

    pub fn tick_redstone(&mut self) -> crate::redstone_runtime::RedstoneOutcome {
        let mut rt = std::mem::take(&mut self.redstone);
        let outcome = rt.tick(self);
        self.redstone = rt;
        outcome
    }

    pub fn tick_redstone_at(&mut self, now: std::time::Instant) -> crate::redstone_runtime::RedstoneOutcome {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut outcome = crate::redstone_runtime::RedstoneOutcome::default();
        let Some(mut last) = self.last_redstone_tick else {
            self.last_redstone_tick = Some(now);
            return outcome;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            let step = self.tick_redstone();
            outcome.block_updates.extend(step.block_updates);
            outcome.signal_changes.extend(step.signal_changes);
            outcome.device_events.extend(step.device_events);
            last += STEP;
            ran += 1;
        }
        if ran > 0 {
            self.last_redstone_tick = Some(last);
        }
        outcome
    }

    pub fn tick_block_entities(&mut self) -> crate::block_entities::BlockEntityOutcome {
        let mut rt = std::mem::take(&mut self.block_entities);
        let outcome = rt.tick(self);
        self.block_entities = rt;
        outcome
    }

    pub fn tick_block_entities_at(&mut self, now: std::time::Instant) -> crate::block_entities::BlockEntityOutcome {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut outcome = crate::block_entities::BlockEntityOutcome::default();
        let Some(mut last) = self.last_block_entity_tick else {
            self.last_block_entity_tick = Some(now);
            return outcome;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            let step = self.tick_block_entities();
            outcome.game_time = step.game_time;
            outcome.moves.extend(step.moves);
            outcome.open_events.extend(step.open_events);
            last += STEP;
            ran += 1;
        }
        if ran > 0 {
            self.last_block_entity_tick = Some(last);
        }
        outcome
    }

    /// S3 (E57): generate every chunk of a `(2*radius+1)²` region around a
    /// centre chunk and return the keys in a stable order (batch streaming).
    pub fn ensure_region(&mut self, center: (i32, i32), radius: i32) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        for dcx in -radius..=radius {
            for dcz in -radius..=radius {
                let key = (center.0 + dcx, center.1 + dcz);
                self.get_or_generate(key.0, key.1);
                out.push(key);
            }
        }
        out
    }

    /// Remove the block entity at pos (vanilla `Level.removeBlock` ->
    /// `level.removeBlockEntity`), returning whether one was there.
    pub fn remove_block_entity(&mut self, pos: Pos) -> bool {
        let (x, y, z) = pos;
        let Some(chunk) = self.chunks.get_mut(&(x >> 4, z >> 4)) else {
            return false;
        };
        let before = chunk.block_entities.len();
        chunk.block_entities.retain(|be| !(be.x == x && be.y == y && be.z == z));
        let removed = chunk.block_entities.len() != before;
        if removed {
            // S6 (E60): a destroyed container leaves the runtime too.
            self.block_entities.remove(pos);
        }
        removed
    }

    /// Take and increment the next item-entity id.
    pub fn take_entity_id(&mut self) -> u32 {
        let id = self.next_entity_id;
        self.next_entity_id += 1;
        id
    }
}

// ---------------------------------------------------------------------------
// Block properties: requires-tool + loot (verified subset)
// ---------------------------------------------------------------------------

/// E83: 受重力影响的方块（`FallingBlock` 家族的简化子集）。
pub fn is_gravity_block(name: &str) -> bool {
    matches!(
        name,
        "sand"
            | "red_sand"
            | "gravel"
            | "suspicious_sand"
            | "suspicious_gravel"
            | "concrete_powder"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
    ) || name.ends_with("_concrete_powder")
}

/// Blocks whose loot only releases with the correct tool class
/// (`Properties.requiresCorrectToolForDrops()`), grep-verified subset.
fn requires_correct_tool(block_name: &str) -> bool {
    matches!(block_name, "stone" | "cobblestone" | "deepslate" | "cobbled_deepslate")
}

/// One dropped stack (vanilla loot `minecraft:item` entries).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockDrop {
    pub item: &'static str,
    pub count: u32,
}

/// Resolve the block loot table for a bare-hand (or handed-in) dig. `silk`
    /// is the `minecraft:tool/can_silk_touch` branch (false without an
/// enchanted tool). Returns None when nothing drops (unbreakable / noLootTable
/// / tool-gated).
pub fn block_drops(block_name: &'static str, silk: bool, can_harvest: bool) -> Option<Vec<BlockDrop>> {
    // Fluids never drop; bedrock is noLootTable; air is air.
    if matches!(block_name, "air" | "water" | "lava" | "bedrock") {
        return None;
    }
    if !can_harvest {
        return None;
    }
    let drop = match block_name {
        "stone" => {
            if silk {
                "stone"
            } else {
                "cobblestone"
            }
        }
        "grass_block" => {
            if silk {
                "grass_block"
            } else {
                "dirt"
            }
        }
        "deepslate" => {
            if silk {
                "deepslate"
            } else {
                "cobbled_deepslate"
            }
        }
        "dirt" | "sand" | "oak_log" => block_name,
        // Outside the verified subset: no drop (documented boundary).
        _ => return None,
    };
    Some(vec![BlockDrop { item: drop, count: 1 }])
}

// ---------------------------------------------------------------------------
// The interaction runtime (per player)
// ---------------------------------------------------------------------------

/// One server effect to translate into wire packets by the connection layer.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// CB 9.
    BlockUpdate { pos: Pos, block_id: u32 },
    /// CB 5.
    Ack { sequence: u32 },
    /// CB 6.
    Destruction { breaker_id: u32, pos: Pos, progress: u8 },
    /// CB 2 + CB 90 pair (item entity spawn with its DATA_ITEM stack).
    SpawnItem { entity_id: u32, pos: (f64, f64, f64), item: &'static str, count: u32 },
}

/// Player id used for block_destruction broadcasts (the login packet's
/// playerId, E45).
pub const PLAYER_ENTITY_ID: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Destroying {
    pos: Pos,
    direction: u8,
    start_tick: u32,
}

/// Per-player dig/place runtime mirroring `ServerPlayerGameMode`.
pub struct PlayerInteraction {
    /// Mirrors `gameTicks` (incremented at the start of every mode tick).
    pub game_ticks: u32,
    destroying: Option<Destroying>,
    delayed: Option<(Pos, u32)>,
    last_sent_state: i32,
    /// Coalesced ack counter (vanilla `ackBlockChangesUpTo`, -1 = nothing).
    ack_up_to: i32,
    /// `Attributes.MINING_EFFICIENCY` — 0 without a beacon/Conduit Power
    /// (`Player.java:587-589` adds it only when the item speed exceeds 1.0).
    pub mining_efficiency: f32,
    /// True when the player is in creative (insta-mine) mode.
    pub creative: bool,
    /// Tool overrides; None = derive from the held stack (E70).
    pub can_harvest_override: Option<bool>,
    pub silk_touch: bool,
    /// E70: the selected hotbar stack, pinned by tests. `None` means "read it
    /// from `world.inventories[player_key]`".
    pub held_override: Option<&'static str>,
    /// E70: the `ServerPlayer` this runtime belongs to (inventory lookup).
    pub player_key: Option<u64>,
}

impl PlayerInteraction {
    pub fn new() -> Self {
        PlayerInteraction {
            game_ticks: 0,
            destroying: None,
            delayed: None,
            last_sent_state: -1,
            ack_up_to: -1,
            mining_efficiency: 0.0,
            creative: false,
            can_harvest_override: None,
            silk_touch: false,
            held_override: None,
            player_key: None,
        }
    }

    /// E70: the selected hotbar stack's item name (`Inventory#getSelectedItem`).
    /// Tests pin it with `held_override`; live connections resolve it from the
    /// world's per-player inventory.
    pub fn held_item(&self, world: &BlockWorld) -> Option<&'static str> {
        if let Some(pinned) = self.held_override {
            return Some(pinned);
        }
        world.selected_item_name(self.player_key?)
    }

    /// `Player#hasCorrectToolForDrops` (E70 replaced the hard-coded
    /// `!requiresCorrectTool` table with the real `Tool` component rules).
    fn can_harvest(&self, held: Option<&'static str>, block_name: &str) -> bool {
        self.can_harvest_override
            .unwrap_or_else(|| crate::tools::has_correct_tool_for_drops(held, block_name))
    }

    fn ack(&mut self, sequence: u32) {
        self.ack_up_to = self.ack_up_to.max(sequence as i32);
    }

    /// `BlockBehaviour#getDestroyProgress` for the block at pos with this
    /// player's knobs.
    ///
    /// `Player#getDestroySpeed` (E70): the item's `Tool` speed, plus
    /// `MINING_EFFICIENCY` **only when the item speed is above 1.0**.
    fn destroy_progress(
        &self,
        held: Option<&'static str>,
        block_name: &str,
        destroy_time: f32,
    ) -> f32 {
        if destroy_time == -1.0 {
            return 0.0;
        }
        let base = crate::tools::mining_speed(held, block_name);
        let speed = if base > 1.0 { base + self.mining_efficiency } else { base };
        let modifier: f32 = if self.can_harvest(held, block_name) { 30.0 } else { 100.0 };
        speed / destroy_time / modifier
    }

    /// Serverbound `player_action` (SB 36). Mirrors
    /// `ServerGamePacketListenerImpl.handlePlayerAction` +
    /// `ServerPlayerGameMode.handleBlockBreakAction`.
    pub fn handle_player_action(&mut self, world: &mut BlockWorld, packet: PlayerAction) -> Vec<Effect> {
        let mut effects = Vec::new();
        match packet.action {
            Action::StartDestroyBlock
            | Action::ChangeDestroyDirection
            | Action::AbortDestroyBlock
            | Action::StopDestroyBlock => {
                effects.extend(self.handle_block_break(world, packet));
                self.ack(packet.sequence);
            }
            // Inventory-backed actions (drop / swap / release) need the
            // inventory runtime; documented boundary.
            Action::DropAllItems | Action::DropItem | Action::ReleaseUseItem | Action::SwapItemWithOffhand | Action::Stab => {}
        }
        effects
    }

    fn handle_block_break(&mut self, world: &mut BlockWorld, packet: PlayerAction) -> Vec<Effect> {
        let mut effects = Vec::new();
        // E70: `Inventory#getSelectedItem()` for this action.
        let held = self.held_item(world);
        let pos = packet.pos;
        // vanilla: pos.getY() > maxY -> echo the current state (L168-171).
        if pos.1 >= MIN_Y + HEIGHT {
            if let Some(b) = world.block(pos) {
                effects.push(Effect::BlockUpdate { pos, block_id: b });
            }
            return effects;
        }
        match packet.action {
            Action::ChangeDestroyDirection => {
                if let Some(d) = &mut self.destroying {
                    d.direction = packet.direction;
                }
            }
            Action::StopDestroyBlock => {
                if self.destroying.map(|d| d.pos) == Some(pos) {
                    let d = self.destroying.unwrap();
                    let ticks_spent = self.game_ticks - d.start_tick;
                    let block_id = world.block(pos).unwrap_or(crate::worldgen::AIR);
                    let name = block_name_of(block_id);
                    let per_tick = self.destroy_progress(held, name, destroy_time_of(block_id));
                    let total = per_tick * (ticks_spent as f32 + 1.0);
                    if total >= 0.7 {
                        self.destroying = None;
                        self.last_sent_state = -1;
                        effects.push(Effect::Destruction {
                            breaker_id: PLAYER_ENTITY_ID,
                            pos,
                            progress: 255,
                        });
                        effects.extend(self.destroy_block(world, pos));
                    } else if self.delayed.is_none() {
                        self.destroying = None;
                        self.delayed = Some((pos, d.start_tick));
                    }
                }
            }
            Action::AbortDestroyBlock => {
                self.destroying = None;
                self.last_sent_state = -1;
                effects.push(Effect::Destruction { breaker_id: PLAYER_ENTITY_ID, pos, progress: 255 });
            }
            Action::StartDestroyBlock => {
                let block_id = world.block(pos).unwrap_or(crate::worldgen::AIR);
                let name = block_name_of(block_id);
                if self.creative {
                    effects.extend(self.destroy_block(world, pos));
                    return effects;
                }
                let per_tick = self.destroy_progress(held, name, destroy_time_of(block_id));
                if name != "air" && per_tick >= 1.0 {
                    effects.extend(self.destroy_block(world, pos));
                    return effects;
                }
                if let Some(old) = &self.destroying {
                    // vanilla L239-241: restoring broadcast for the aborted one.
                    let old_pos = old.pos;
                    let old_id = world.block(old_pos).unwrap_or(crate::worldgen::AIR);
                    effects.push(Effect::BlockUpdate { pos: old_pos, block_id: old_id });
                }
                self.destroying = Some(Destroying { pos, direction: packet.direction, start_tick: self.game_ticks });
                let state = (per_tick * 10.0) as i32;
                self.last_sent_state = state;
                effects.push(Effect::Destruction {
                    breaker_id: PLAYER_ENTITY_ID,
                    pos,
                    progress: state.clamp(0, 10) as u8,
                });
            }
            _ => {}
        }
        effects
    }

    /// Serverbound `use_item_on` (SB 59). Mirrors
    /// `ServerGamePacketListenerImpl.handleUseItemOn`: the ack is recorded
    /// first and sent by the next tick; with an empty hand this is a PASS.
    pub fn handle_use_item_on(&mut self, world: &mut BlockWorld, hit: BlockHit) -> Vec<Effect> {
        self.ack(hit.sequence);
        // E70: `ServerGamePacketListenerImpl.handleUseItemOn` reads the held
        // stack from the player's inventory; an empty stack (or an item that is
        // not a `BlockItem`) is a PASS.
        let Some(held) = self.held_item(world) else {
            return Vec::new();
        };
        let Some(block_name) = crate::items::item_registry()
            .get(held)
            .and_then(|item| item.block_name)
        else {
            return Vec::new();
        };
        let Some(held_id) = block_registry().id_of(block_name) else {
            return Vec::new();
        };
        // BlockItem.place target: clicked pos when replaceable, else the face
        // neighbour (BlockPlaceContext.getClickedPos).
        let clicked = world.block(hit.pos);
        let target = match clicked {
            Some(id) if replaceable(id) => hit.pos,
            _ => add(hit.pos, dir_normal(hit.direction)),
        };
        if world.block(target).map(replaceable) != Some(true) {
            return Vec::new();
        }
        // E99/E100: `getStateForPlacement`.
        //  * a `StandingAndWallBlockItem` (torch & friends) clicked on a **side**
        //    face of a solid block becomes the wall variant with `facing`;
        //  * a block that only exists in wall form takes `facing` from the face.
        let mut place_id = held_id as u32;
        let mut props: Vec<(&str, &str)> = Vec::new();
        let horizontal = matches!(
            hit.direction,
            DIR_NORTH | DIR_SOUTH | DIR_WEST | DIR_EAST
        );
        if let Some(wall_id) = wall_variant_id(block_name) {
            // Only when it lands beside the clicked (solid) block.
            if horizontal && target != hit.pos {
                if let Some(facing) = dir_name(hit.direction) {
                    place_id = wall_id;
                    props.push(("facing", facing));
                }
            }
        } else {
            props = placement_props(block_name, hit.direction);
        }
        // Only blocks that need properties take the state-aware path; ordinary
        // placement keeps the immediate `Effect::BlockUpdate` (no extra tick).
        if !props.is_empty() {
            props = complete_props(place_id, props);
        }
        let placed = if props.is_empty() {
            world.set_block(target, place_id)
        } else {
            world.set_block_with_props(target, place_id, &props)
        };
        if !placed {
            return Vec::new();
        }
        // `BlockItem.updatePlacementContext` → `ItemStack.shrink(1)`; the
        // inventory sync (CB 19) carries the decremented hotbar slot.
        if let Some(key) = self.player_key {
            world.consume_selected_item(key);
        }
        if props.is_empty() {
            vec![Effect::BlockUpdate { pos: target, block_id: place_id }]
        } else {
            // E98: `prop_broadcast` carries the resolved state next tick, so
            // sending the default state here would be a wrong intermediate.
            Vec::new()
        }
    }

    /// `ServerPlayerGameMode.destroyBlock` (bounded): remove the block, drop
    /// loot, remove the block entity.
    fn destroy_block(&mut self, world: &mut BlockWorld, pos: Pos) -> Vec<Effect> {
        let mut effects = Vec::new();
        let Some(block_id) = world.block(pos) else {
            return effects;
        };
        let name = block_name_of(block_id);
        if name == "air" {
            // vanilla destroyAndAck failure path echoes the current state.
            effects.push(Effect::BlockUpdate { pos, block_id });
            return effects;
        }
        world.set_block(pos, crate::worldgen::AIR);
        effects.push(Effect::BlockUpdate { pos, block_id: crate::worldgen::AIR });
        world.remove_block_entity(pos);
        // `Block#playerDestroy`（`Block.java:465`）：破坏方块加 0.005 疲劳。
        if let Some(key) = self.player_key {
            world.cause_exhaustion(key, crate::food::EXHAUSTION_MINE);
        }
        let held = self.held_item(world);
        // `Item#mineBlock` (`Item.java:555-568`): a tool loses `damagePerBlock`
        // durability for every block whose destroy time is non-zero, whether or
        // not it was the correct tool.
        if let (Some(item), Some(key)) = (held, self.player_key) {
            let per_block = crate::tools::damage_per_block(item);
            if per_block > 0 && destroy_time_of(block_id) != 0.0 {
                world.hurt_held_tool(key, per_block);
            }
        }
        if let Some(drops) = block_drops(name, self.silk_touch, self.can_harvest(held, name)) {
            let (bx, by, bz) = pos;
            for d in drops {
                let entity_id = world.take_entity_id();
                let stack_pos = (bx as f64 + 0.5, by as f64 + 0.5, bz as f64 + 0.5);
                // E66: remember the entity so `tick_pickup` can hand it to a
                // player whose box comes within one block.
                if let Some(item_id) = item_id_of(d.item) {
                    world.dropped_items.insert(
                        entity_id,
                        crate::inventory::DroppedItem::new(
                            entity_id,
                            stack_pos,
                            item_id as u32,
                            d.count,
                        ),
                    );
                }
                effects.push(Effect::SpawnItem {
                    entity_id,
                    pos: stack_pos,
                    item: d.item,
                    count: d.count,
                });
            }
        }
        effects
    }

    /// One 20 TPS mode tick (vanilla `ServerPlayerGameMode.tick` +
    /// the connection-tick ack flush).
    pub fn tick(&mut self, world: &mut BlockWorld) -> Vec<Effect> {
        let mut effects = Vec::new();
        // vanilla ServerGamePacketListenerImpl.tick L309-311: one coalesced
        // ack per connection tick.
        if self.ack_up_to >= 0 {
            effects.push(Effect::Ack { sequence: self.ack_up_to as u32 });
            self.ack_up_to = -1;
        }
        self.game_ticks += 1;
        // E70: one lookup per tick feeds every `destroy_progress` below.
        let held = self.held_item(world);
        if let Some((pos, start)) = self.delayed {
            let block_id = world.block(pos).unwrap_or(crate::worldgen::AIR);
            let name = block_name_of(block_id);
            if name == "air" {
                self.delayed = None;
                return effects;
            }
            let per_tick = self.destroy_progress(held, name, destroy_time_of(block_id));
            let total = per_tick * (self.game_ticks - start + 1) as f32;
            if total >= 1.0 {
                self.delayed = None;
                effects.extend(self.destroy_block(world, pos));
            }
            return effects;
        }
        if let Some(d) = self.destroying {
            let pos = d.pos;
            let block_id = world.block(pos).unwrap_or(crate::worldgen::AIR);
            let name = block_name_of(block_id);
            if name == "air" {
                self.destroying = None;
                self.last_sent_state = -1;
                effects.push(Effect::Destruction { breaker_id: PLAYER_ENTITY_ID, pos, progress: 255 });
                return effects;
            }
            let per_tick = self.destroy_progress(held, name, destroy_time_of(block_id));
            let total = per_tick * (self.game_ticks - d.start_tick + 1) as f32;
            let state = (total * 10.0) as i32;
            if state != self.last_sent_state {
                effects.push(Effect::Destruction {
                    breaker_id: PLAYER_ENTITY_ID,
                    pos,
                    progress: state.clamp(0, 10) as u8,
                });
                self.last_sent_state = state;
            }
        }
        effects
    }
}

fn add((x, y, z): Pos, (dx, dy, dz): Pos) -> Pos {
    (x + dx, y + dy, z + dz)
}

/// The implemented subset of vanilla's replaceable set: air + fluids.
fn replaceable(block_id: u32) -> bool {
    block_id == crate::worldgen::AIR || is_fluid(block_id)
}

fn block_name_of(block_id: u32) -> &'static str {
    block_registry().name_of(block_id as usize).unwrap_or("air")
}

fn destroy_time_of(block_id: u32) -> f32 {
    block_registry().by_id(block_id as usize).map(|b| b.destroy_time).unwrap_or(0.0)
}

/// The L2 block registry is static built-in data; build it once.
pub fn block_registry() -> &'static crate::blocks::BlockRegistry {
    static REG: OnceLock<crate::blocks::BlockRegistry> = OnceLock::new();
    REG.get_or_init(crate::blocks::BlockRegistry::builtin)
}

// ---------------------------------------------------------------------------
// Tests (pinned vanilla values)
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{AIR, DIRT, GRASS_BLOCK, SAND, STONE};

    fn action(a: Action, pos: Pos, dir: u8, seq: u32) -> PlayerAction {
        PlayerAction { action: a, pos, direction: dir, sequence: seq }
    }

    #[test]
    fn player_action_wire_round_trip() {
        // [varint action][pos: 8-byte BE long][u8 dir][varint seq]
        let mut buf = Vec::new();
        write_varint(&mut buf, 0); // START_DESTROY_BLOCK
        write_block_pos(&mut buf, (1, 64, 2));
        buf.push(1);
        write_varint(&mut buf, 5);
        assert_eq!(buf.len(), 1 + 8 + 1 + 1, "pos is a raw long, not a varint");
        let decoded = decode_player_action(&buf).expect("decodes");
        assert_eq!(decoded.action, Action::StartDestroyBlock);
        assert_eq!(decoded.pos, (1, 64, 2));
        assert_eq!(decoded.direction, 1);
        assert_eq!(decoded.sequence, 5);
        // Negative coordinates survive sign extension.
        let mut buf2 = Vec::new();
        write_varint(&mut buf2, 3);
        write_block_pos(&mut buf2, (-1, -60, -2));
        buf2.push(0);
        write_varint(&mut buf2, 9);
        let d2 = decode_player_action(&buf2).unwrap();
        assert_eq!(d2.pos, (-1, -60, -2));
        assert_eq!(d2.action, Action::StopDestroyBlock);
    }

    #[test]
    fn use_item_on_wire_round_trip() {
        let mut buf = Vec::new();
        write_varint(&mut buf, 0); // main hand
        write_block_pos(&mut buf, (5, 63, 7));
        write_varint(&mut buf, DIR_UP as u32);
        buf.extend_from_slice(&0.5f32.to_be_bytes());
        buf.extend_from_slice(&1.0f32.to_be_bytes());
        buf.extend_from_slice(&0.25f32.to_be_bytes());
        buf.push(1); // inside
        buf.push(0); // world border
        write_varint(&mut buf, 42);
        let hit = decode_use_item_on(&buf).expect("decodes");
        assert_eq!(hit.hand, 0);
        assert_eq!(hit.pos, (5, 63, 7));
        assert_eq!(hit.direction, DIR_UP);
        assert_eq!(hit.click, (0.5, 1.0, 0.25));
        assert!(hit.inside);
        assert!(!hit.world_border_hit);
        assert_eq!(hit.sequence, 42);
    }

    #[test]
    fn block_update_wire_shape() {
        // pos (0,63,0): packed = 63 (y lowest field), raw 8-byte BE long.
        let out = encode_block_update((0, 63, 0), 9);
        let mut off = 0;
        let packed = u64::from_be_bytes(out[0..8].try_into().unwrap());
        off = 8;
        assert_eq!(unpack_block_pos(packed), (0, 63, 0));
        // E87 (M4-1): 线上是 block **state** id —— block 9 (grass_block) 的默认
        // 状态是 9（它本身有两个状态，紧接着的方块就偏移了）。
        let expected = crate::block_states::state_of(9);
        assert_eq!(read_varint(&out, &mut off), expected);
        assert_eq!(off, out.len());
    }

    #[test]
    fn block_pos_26_3_packing_sign_extension() {
        // 26.3 layout (E63): Y 12 bits @0 (±2048), Z 26 @12, X 26 @38.
        let mut buf = Vec::new();
        write_block_pos(&mut buf, (-1, -60, -2));
        let mut off = 0;
        assert_eq!(unpack_block_pos_from_bytes(&buf, &mut off), Some((-1, -60, -2)));
        assert_eq!(off, 8);
    }

    /// E63: the bit widths are derived from the vanilla formula, not guessed.
    /// Level.MAX_LEVEL_SIZE = 30000000 → smallestEncompassingPowerOfTwo = 2^25
    /// → Mth.log2 = 25 → horizontal = 26, y = 64 - 2*26 = 12.
    #[test]
    fn block_pos_widths_match_vanilla_formula() {
        const MAX_LEVEL_SIZE: i32 = 30_000_000;
        let mut sep = 1i64;
        while sep < MAX_LEVEL_SIZE as i64 {
            sep <<= 1;
        }
        let log2 = sep.trailing_zeros() as u32; // sep is a power of two
        assert_eq!(sep, 1 << 25);
        assert_eq!(BP_HORIZONTAL_BITS, 1 + log2);
        assert_eq!(BP_Y_BITS, 64 - 2 * BP_HORIZONTAL_BITS);
        // asLong(x,y,z) = x<<38 | y<<0 | z<<12, 8-byte BE long on the wire.
        assert_eq!(pack_block_pos((1, 64, 2)), (1u64 << 38) | (2u64 << 12) | 64);
        let mut out = Vec::new();
        write_block_pos(&mut out, (1, 64, 2));
        assert_eq!(out.len(), 8);
        assert_eq!(out, ((1u64 << 38) | (2u64 << 12) | 64).to_be_bytes().to_vec());
        assert_eq!(unpack_block_pos(pack_block_pos((300, -60, -300))), (300, -60, -300));
    }

    #[test]
    fn block_destruction_wire_shape() {
        let out = encode_block_destruction(1, (3, 64, 4), 10);
        let mut off = 0;
        assert_eq!(read_varint(&out, &mut off), 1);
        assert_eq!(unpack_block_pos_from_bytes(&out, &mut off), Some((3, 64, 4)));
        assert_eq!(out[off], 10);
        assert_eq!(off + 1, out.len());
        // reset progress is the vanilla -1 → 255 byte
        let reset = encode_block_destruction(1, (3, 64, 4), 255);
        assert_eq!(reset.last(), Some(&255));
    }

    #[test]
    fn item_entity_data_wire_shape() {
        // dirt item id 55 (E16 registry) -> holder writes 56.
        let dirt = item_id_of("dirt").expect("dirt item");
        let out = encode_item_entity_data(1001, dirt as u32, 1);
        let mut off = 0;
        assert_eq!(read_varint(&out, &mut off), 1001);
        assert_eq!(out[off], 8); // DATA_ITEM index
        off += 1;
        assert_eq!(read_varint(&out, &mut off), 7); // ITEM_STACK serializer
        assert_eq!(read_varint(&out, &mut off), 1); // count
        assert_eq!(read_varint(&out, &mut off), dirt as u32 + 1); // holder id+1
        assert_eq!(read_varint(&out, &mut off), 0);
        assert_eq!(read_varint(&out, &mut off), 0);
        assert_eq!(out[off], 0xFF);
        assert_eq!(off + 1, out.len());
        // add_entity references the `item` entity type (L2 registry).
        let add = encode_item_entity_add(1001, 0.5, 64.5, 0.5);
        let mut off = 0;
        assert_eq!(read_varint(&add, &mut off), 1001);
        off += 16; // uuid
        let item_type = read_varint(&add, &mut off);
        assert_eq!(EntityRegistry::builtin().id_of("item"), Some(item_type as usize));
    }

    #[test]
    fn vanilla_bare_hand_dig_durations() {
        // stone hasCorrectToolForDrops=false -> /100: 1/1.5/100 per tick
        // -> 150 ticks, exactly `ServerPlayerGameMode.destroyBlockProgress`.
        let it = PlayerInteraction::new();
        let per_stone = it.destroy_progress(None, "stone", 1.5);
        assert!((per_stone - 1.0 / 1.5 / 100.0).abs() < 1e-7);
        assert_eq!((1.0 / per_stone).round() as u32, 150, "stone bare hand = 7.5s");
        // dirt hasCorrectToolForDrops=true -> /30: 15 ticks (0.75s).
        let per_dirt = it.destroy_progress(None, "dirt", 0.5);
        assert_eq!((1.0 / per_dirt).round() as u32, 15);
        // grass_block 18 ticks (0.9s), oak_log 60 ticks (3s), sand 15.
        assert_eq!((1.0 / it.destroy_progress(None, "grass_block", 0.6)).round() as u32, 18);
        assert_eq!((1.0 / it.destroy_progress(None, "oak_log", 2.0)).round() as u32, 60);
        assert_eq!((1.0 / it.destroy_progress(None, "sand", 0.5)).round() as u32, 15);
        // bedrock is unbreakable.
        assert_eq!(it.destroy_progress(None, "bedrock", -1.0), 0.0);
    }

    #[test]
    fn a_pickaxe_shortens_the_dig_and_enables_stone_drops() {
        // E70: `Player#getDestroySpeed` = `ToolMaterial.speed` for the block's
        // `mineable_with_*` tag. Stone 1.5s, wooden pickaxe 2.0 and the
        // `hasCorrectToolForDrops` divisor drops 100 -> 30:
        //   bare hand  1/1.5/100 = 1/150 -> 150 ticks
        //   wood pick  2/1.5/30        -> 23 ticks (ceil)
        //   iron pick  6/1.5/30        -> 8 ticks
        let it = PlayerInteraction::new();
        let ticks = |held: &'static str| {
            (1.0 / it.destroy_progress(Some(held), "stone", 1.5)).ceil() as u32
        };
        assert_eq!((1.0 / it.destroy_progress(None, "stone", 1.5)).ceil() as u32, 150);
        assert_eq!(ticks("wooden_pickaxe"), 23);
        assert_eq!(ticks("stone_pickaxe"), 12); // 4/1.5/30 = 1/11.25
        assert_eq!(ticks("iron_pickaxe"), 8); // 6/1.5/30 = 1/7.5
        assert_eq!(ticks("golden_pickaxe"), 4); // 12/1.5/30 = 1/3.75
        assert_eq!(ticks("diamond_pickaxe"), 6); // 8/1.5/30
        // A tool that does not match the block is not faster than a hand.
        assert_eq!((1.0 / it.destroy_progress(Some("iron_shovel"), "stone", 1.5)).ceil() as u32, 150);
        // `MINING_EFFICIENCY` only applies when the item speed is above 1.0
        // (`Player.java:587-589`).
        let mut buffed = PlayerInteraction::new();
        buffed.mining_efficiency = 5.0;
        // (6 + 5) / 1.5 / 30 = 0.2444 -> 1/0.2444 = 4.09 -> 5 ticks.
        assert_eq!((1.0 / buffed.destroy_progress(Some("iron_pickaxe"), "stone", 1.5)).ceil() as u32, 5);
        assert_eq!((1.0 / buffed.destroy_progress(None, "stone", 1.5)).ceil() as u32, 150);
    }

    #[test]
    fn loot_verified_subset() {
        assert_eq!(block_drops("dirt", false, true), Some(vec![BlockDrop { item: "dirt", count: 1 }]));
        assert_eq!(block_drops("grass_block", false, true), Some(vec![BlockDrop { item: "dirt", count: 1 }]));
        assert_eq!(block_drops("sand", false, true), Some(vec![BlockDrop { item: "sand", count: 1 }]));
        assert_eq!(block_drops("oak_log", false, true), Some(vec![BlockDrop { item: "oak_log", count: 1 }]));
        // stone: bare hand cannot harvest (no drop); with the tool it drops
        // cobblestone unless silk touch.
        assert_eq!(block_drops("stone", false, false), None);
        assert_eq!(block_drops("stone", false, true), Some(vec![BlockDrop { item: "cobblestone", count: 1 }]));
        assert_eq!(block_drops("stone", true, true), Some(vec![BlockDrop { item: "stone", count: 1 }]));
        assert_eq!(block_drops("deepslate", false, true), Some(vec![BlockDrop { item: "cobbled_deepslate", count: 1 }]));
        // fluids and bedrock never drop.
        assert_eq!(block_drops("water", false, true), None);
        assert_eq!(block_drops("bedrock", false, true), None);
    }

    fn world_with_surface_block(pos: Pos, id: u32) -> BlockWorld {
        let mut w = BlockWorld::new(42);
        // Build the chunk from the pinned worldgen, then force the block.
        let (x, y, z) = pos;
        w.get_or_generate(x >> 4, z >> 4);
        w.set_block(pos, id);
        w
    }

    #[test]
    fn dig_dirt_full_cycle_pinned_15_ticks() {
        let pos = (5, 70, 5);
        let mut w = world_with_surface_block(pos, DIRT);
        let mut it = PlayerInteraction::new();
        // START at game_ticks 0.
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { pos: p, .. } if *p == pos)));
        assert_eq!(it.game_ticks, 0);
        // Ticks 1..=14: no destroy yet (total reaches 1.0 at tick 15).
        let mut saw_ack = false;
        for _ in 0..14 {
            for e in it.tick(&mut w) {
                if let Effect::Ack { .. } = e {
                    saw_ack = true;
                }
            }
        }
        assert!(saw_ack, "the coalesced ack flushes on tick");
        assert!(w.block(pos).unwrap() != AIR, "still intact after 14 ticks");
        // STOP at ticks_spent = 14 -> total = per*(14+1) = 1.0 >= 0.7.
        let fx = it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 2));
        assert!(fx.iter().any(|e| matches!(e, Effect::BlockUpdate { block_id: AIR, .. })));
        assert_eq!(w.block(pos).unwrap(), AIR);
        // The dirt item entity spawned at the block centre.
        let spawn = fx
            .iter()
            .find_map(|e| match e {
                Effect::SpawnItem { pos: sp, item, count, .. } => Some((*sp, *item, *count)),
                _ => None,
            })
            .expect("dirt drops itself");
        assert_eq!(spawn.0, (5.5, 70.5, 5.5));
        assert_eq!(spawn.1, "dirt");
        assert_eq!(spawn.2, 1);
        // A later tick flushes the STOP ack.
        let fx = it.tick(&mut w);
        assert!(fx.iter().any(|e| matches!(e, Effect::Ack { sequence: 2 })));
    }

    #[test]
    fn dig_stone_bare_hand_needs_150_ticks_and_drops_nothing() {
        let pos = (3, 20, 3);
        let mut w = world_with_surface_block(pos, STONE);
        let mut it = PlayerInteraction::new();
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        for _ in 0..149 {
            it.tick(&mut w);
        }
        // STOP after 149 elapsed ticks: total = per*150 = 1.0 >= 0.7 -> destroy.
        let fx = it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 2));
        assert_eq!(w.block(pos).unwrap(), AIR);
        assert!(!fx.iter().any(|e| matches!(e, Effect::SpawnItem { .. })), "bare hand stone drops nothing");
    }

    #[test]
    fn dig_stop_early_enters_delayed_destroy() {
        let pos = (5, 70, 5);
        let mut w = world_with_surface_block(pos, DIRT);
        let mut it = PlayerInteraction::new();
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        it.tick(&mut w); // game_ticks 1
        // STOP after 1 elapsed tick: total = 0.0667*2 = 0.13 < 0.7 -> delayed.
        let fx = it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 2));
        assert!(!fx.iter().any(|e| matches!(e, Effect::BlockUpdate { .. })));
        assert!(w.block(pos).unwrap() != AIR);
        // Delayed destroy completes once the total reaches 1.0 (14 more ticks).
        let mut destroyed = false;
        for _ in 0..20 {
            for e in it.tick(&mut w) {
                if matches!(e, Effect::BlockUpdate { block_id: AIR, .. }) {
                    destroyed = true;
                }
            }
        }
        assert!(destroyed, "delayed destroy finishes the dig");
        assert_eq!(w.block(pos).unwrap(), AIR);
    }

    #[test]
    fn abort_resets_and_second_start_restores() {
        let pos = (5, 70, 5);
        let mut w = world_with_surface_block(pos, DIRT);
        let mut it = PlayerInteraction::new();
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        let fx = it.handle_player_action(&mut w, action(Action::AbortDestroyBlock, pos, DIR_UP, 2));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { progress: 255, .. })));
        assert!(it.destroying.is_none());
        // START elsewhere while destroying: vanilla sends the restore update.
        let other = (6, 70, 5);
        w.set_block(other, GRASS_BLOCK);
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 3));
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, other, DIR_UP, 4));
        assert!(fx.iter().any(|e| matches!(e, Effect::BlockUpdate { pos: p, .. } if *p == pos)),
            "the old dig target is restored via block_update");
    }

    #[test]
    fn destroy_removes_block_entity() {
        let pos = (5, 70, 5);
        let mut w = world_with_surface_block(pos, DIRT);
        // Simulate an E43 structure block entity at the dig position.
        w.get_or_generate(0, 0).block_entities.push(crate::feature_placement::BlockEntity {
            x: 5,
            y: 70,
            z: 5,
            id: "minecraft:chest".into(),
            data: crate::nbt::Compound::new(),
        });
        let mut it = PlayerInteraction::new();
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        for _ in 0..14 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 2));
        let chunk = w.chunks.get(&(0, 0)).unwrap();
        assert!(!chunk.block_entities.iter().any(|be| (be.x, be.y, be.z) == pos));
    }

    #[test]
    fn placement_held_block_replaces_and_offsets() {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        // Pin a solid clicked block and a solid east neighbour so the test
        // does not depend on where the seeded surface happens to be.
        w.set_block((5, 70, 5), DIRT);
        w.set_block((6, 71, 5), GRASS_BLOCK);
        w.set_block((8, 80, 8), AIR);
        let mut it = PlayerInteraction::new();
        let hit = BlockHit {
            hand: 0,
            pos: (5, 70, 5),
            direction: DIR_UP,
            click: (0.5, 1.0, 0.5),
            inside: false,
            world_border_hit: false,
            sequence: 7,
        };
        // Empty hand: PASS — only the coalesced ack is recorded.
        let fx = it.handle_use_item_on(&mut w, hit);
        assert!(fx.is_empty());
        assert!(it.ack_up_to == 7);
        // Held dirt: places on top of the clicked block (clicked is not
        // replaceable -> face neighbour).
        it.held_override = Some("dirt");
        let fx = it.handle_use_item_on(&mut w, hit);
        assert_eq!(w.block((5, 71, 5)).unwrap(), DIRT);
        assert_eq!(fx, vec![Effect::BlockUpdate { pos: (5, 71, 5), block_id: crate::worldgen::DIRT }]);
        // Placing into a replaceable target (air) directly: the air cell at
        // (5,71,5) IS replaceable, so a hit on it places in place.
        let hit_air = BlockHit { pos: (8, 80, 8), ..hit };
        let fx = it.handle_use_item_on(&mut w, hit_air);
        assert_eq!(w.block((8, 80, 8)).unwrap(), DIRT);
        assert_eq!(fx, vec![Effect::BlockUpdate { pos: (8, 80, 8), block_id: crate::worldgen::DIRT }]);
        // Non-replaceable neighbour -> no placement, but the ack still records.
        let hit_solid = BlockHit { pos: (5, 71, 5), direction: DIR_EAST, sequence: 9, ..hit };
        let fx = it.handle_use_item_on(&mut w, hit_solid);
        assert!(fx.is_empty());
        assert!(it.ack_up_to == 9);
    }

    #[test]
    fn ack_coalesces_to_the_max_sequence_per_tick() {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        let mut it = PlayerInteraction::new();
        it.handle_use_item_on(&mut w, BlockHit { hand: 0, pos: (5, 70, 5), direction: DIR_UP, click: (0.0, 0.0, 0.0), inside: false, world_border_hit: false, sequence: 3 });
        it.handle_use_item_on(&mut w, BlockHit { hand: 0, pos: (5, 70, 5), direction: DIR_UP, click: (0.0, 0.0, 0.0), inside: false, world_border_hit: false, sequence: 11 });
        let fx = it.tick(&mut w);
        assert_eq!(fx.iter().filter(|e| matches!(e, Effect::Ack { .. })).count(), 1);
        assert!(fx.iter().any(|e| matches!(e, Effect::Ack { sequence: 11 })));
        // After the flush nothing is pending.
        assert!(it.tick(&mut w).iter().all(|e| !matches!(e, Effect::Ack { .. })));
    }

    #[test]
    fn world_get_or_generate_is_seeded_and_set_block_updates_heightmaps() {
        let mut w = BlockWorld::new(42);
        let before = w.get_or_generate(0, 0).heightmaps.clone();
        // Setting a tall block must refresh the heightmap data.
        assert!(w.set_block((8, 200, 8), SAND));
        let after = w.chunks.get(&(0, 0)).unwrap().heightmaps.clone();
        assert_ne!(before, after, "heightmaps are recomputed on set_block");
        assert_eq!(w.block((8, 200, 8)).unwrap(), SAND);
        // Out-of-world y is rejected.
        assert!(!w.set_block((8, 400, 8), SAND));
        assert!(w.block((8, 400, 8)).is_none());
    }

    #[test]
    fn unbreakable_and_unloaded_positions() {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        let mut it = PlayerInteraction::new();
        // Bedrock START: destroy_time -1 -> progress 0 -> normal dig session,
        // never completes (progress 0 broadcast).
        let bedrock_pos = (8, -60, 8);
        w.set_block(bedrock_pos, crate::worldgen::BEDROCK);
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, bedrock_pos, DIR_UP, 1));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { progress: 0, .. })));
        // Abort so the next START does not restore-broadcast this session.
        let fx = it.handle_player_action(&mut w, action(Action::AbortDestroyBlock, bedrock_pos, DIR_UP, 3));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { progress: 255, .. })));
        // Chunk not loaded: block() is None — the dig session starts on the
        // effective air state (vanilla reads air for out-of-range positions)
        // but nothing can be updated or spawned.
        let far = (1000, 64, 1000);
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, far, DIR_UP, 2));
        assert!(!fx.iter().any(|e| matches!(e, Effect::BlockUpdate { .. } | Effect::SpawnItem { .. })));
    }
}

/// E66: inventory + pickup invariants (see ledger E66).
#[cfg(test)]
mod e66_tests {
    use super::*;
    use crate::inventory::{DroppedItem, PlayerInventory, PICKUP_DELAY_TICKS, SLOT_COUNT};

    fn world_with_player(at: (f64, f64, f64)) -> (BlockWorld, u64) {
        let mut world = BlockWorld::new(42);
        let key = 7;
        world.set_player_pos(key, at);
        world.join_inventory(key).dirty = false;
        (world, key)
    }

    fn drop_at(world: &mut BlockWorld, id: u32, pos: (f64, f64, f64), item: u32, count: u32) {
        world.dropped_items.insert(id, DroppedItem::new(id, pos, item, count));
    }

    #[test]
    fn pickup_waits_for_the_item_entity_delay() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        drop_at(&mut world, 500, (8.5, 62.5, 8.5), 3, 2);
        for _ in 0..PICKUP_DELAY_TICKS - 1 {
            let out = world.tick_pickup();
            assert!(out.removed.is_empty(), "must not be collectable yet");
        }
        assert_eq!(world.inventories[&key].total_items(), 0);
        let out = world.tick_pickup();
        assert_eq!(out.removed, vec![500]);
        assert_eq!(world.inventories[&key].slot(0).item, Some(3));
        assert_eq!(world.inventories[&key].slot(0).count, 2);
        assert!(world.dropped_items.is_empty());
    }

    #[test]
    fn pickup_needs_the_inflated_player_box() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        // 3 blocks away horizontally: outside `inflate(1.0, 0.5, 1.0)`.
        drop_at(&mut world, 501, (11.5, 62.5, 8.5), 3, 1);
        for _ in 0..(PICKUP_DELAY_TICKS + 5) {
            world.tick_pickup();
        }
        assert_eq!(world.inventories[&key].total_items(), 0, "out of range");
        assert!(world.dropped_items.contains_key(&501), "entity stays");

        // Just next to the feet: inside the box.
        drop_at(&mut world, 502, (9.2, 62.5, 8.0), 3, 1);
        for _ in 0..(PICKUP_DELAY_TICKS + 1) {
            world.tick_pickup();
        }
        assert_eq!(world.inventories[&key].total_items(), 1);
        assert!(!world.dropped_items.contains_key(&502));
    }

    #[test]
    fn pickup_merges_into_an_existing_stack_and_leaves_the_remainder() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        world.inventories.get_mut(&key).unwrap().add(9, 60);
        drop_at(&mut world, 600, (8.5, 62.5, 8.5), 9, 10);
        for _ in 0..(PICKUP_DELAY_TICKS + 1) {
            world.tick_pickup();
        }
        let inv = &world.inventories[&key];
        assert_eq!(inv.slot(0).count, 64, "stack tops out at 64");
        assert_eq!(inv.slot(1).count, 6, "the rest goes to the next slot");
        // The entity is removed because its whole count was absorbed.
        assert!(!world.dropped_items.contains_key(&600));

        // An inventory with no room keeps the entity alive with the remainder.
        let mut full = PlayerInventory::new();
        for slot in 0..SLOT_COUNT {
            full.add(9, 64);
            let _ = slot;
        }
        world.inventories.insert(key, full);
        drop_at(&mut world, 601, (8.5, 62.5, 8.5), 9, 5);
        for _ in 0..(PICKUP_DELAY_TICKS + 1) {
            world.tick_pickup();
        }
        assert_eq!(world.dropped_items.get(&601).map(|d| d.count), Some(5));
    }

    #[test]
    fn a_broken_block_is_remembered_as_a_pickable_entity() {
        // The S1 destroy path must register the drop in `dropped_items`, or
        // nothing can ever be picked up.
        let pos = (5, 70, 5);
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        w.set_block(pos, crate::worldgen::DIRT);
        let mut it = PlayerInteraction::new();
        let action = |a: Action, p: Pos, d: u8, seq: u32| PlayerAction {
            action: a,
            pos: p,
            direction: d,
            sequence: seq,
        };
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        // dirt needs 15 ticks of a bare hand (`dig_dirt_full_cycle_pinned_15_ticks`).
        for _ in 0..14 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 2));
        assert_eq!(w.block(pos), Some(crate::worldgen::AIR), "block broke");
        assert_eq!(w.dropped_items.len(), 1, "one dirt stack on the ground");
        let (id, dropped) = w.dropped_items.iter().next().unwrap();
        assert_eq!(dropped.item, crate::block_interaction::item_id_of("dirt").unwrap() as u32);
        assert_eq!(dropped.count, 1);
        assert_eq!(dropped.entity_id, *id);
    }
}

/// E70: `held_item` semantics — placement consumption and tool-driven digging.
#[cfg(test)]
mod e70_tests {
    use super::*;
    use crate::inventory::Stack;

    fn item_id(name: &str) -> u32 {
        crate::items::item_registry().id_of(name).unwrap_or_else(|| panic!("{name}")) as u32
    }

    fn hit(pos: Pos, direction: u8, sequence: u32) -> BlockHit {
        BlockHit {
            hand: 0,
            pos,
            direction,
            click: (0.5, 1.0, 0.5),
            inside: false,
            world_border_hit: false,
            sequence,
        }
    }

    fn world_with(key: u64, stack: Stack) -> BlockWorld {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        w.set_player_pos(key, (8.0, 62.0, 8.0));
        let inv = w.join_inventory(key);
        inv.set_slot(0, stack);
        inv.dirty = false;
        w
    }

    #[test]
    fn placing_a_block_consumes_one_item_from_the_selected_slot() {
        let key = 11;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 3));
        w.set_block((5, 70, 5), crate::worldgen::STONE);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);

        // The runtime resolves the held stack from the inventory, not a pin.
        assert_eq!(it.held_item(&w), Some("dirt"));

        for expected_left in [2, 1, 0] {
            let fx = it.handle_use_item_on(&mut w, hit((5, 70, 5), DIR_UP, 1));
            assert_eq!(
                fx,
                vec![Effect::BlockUpdate { pos: (5, 71, 5), block_id: crate::worldgen::DIRT }],
                "placement leaves {expected_left}"
            );
            assert_eq!(w.inventories[&key].slot(0).count, expected_left);
            // Clear the placed block so the next placement has a target and the
            // final assertion sees an untouched cell.
            w.set_block((5, 71, 5), crate::worldgen::AIR);
        }
        // An empty selected slot is a PASS: no block, no consumption.
        assert!(w.inventories[&key].slot(0).is_empty());
        let fx = it.handle_use_item_on(&mut w, hit((5, 70, 5), DIR_UP, 9));
        assert!(fx.is_empty(), "an empty hotbar slot cannot place");
        assert_eq!(w.block((5, 71, 5)), Some(crate::worldgen::AIR));
    }

    #[test]
    fn a_non_block_item_is_a_place_pass() {
        let key = 12;
        let mut w = world_with(key, Stack::of(item_id("stick"), 5));
        w.set_block((5, 70, 5), crate::worldgen::STONE);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        let fx = it.handle_use_item_on(&mut w, hit((5, 70, 5), DIR_UP, 1));
        assert!(fx.is_empty());
        assert_eq!(w.inventories[&key].slot(0).count, 5, "nothing consumed");
    }

    #[test]
    fn the_held_stack_follows_the_selected_hotbar_slot() {
        let key = 13;
        let mut w = world_with(key, Stack::of(item_id("iron_pickaxe"), 1));
        w.inventories
            .get_mut(&key)
            .unwrap()
            .set_slot(1, Stack::of(item_id("dirt"), 4));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        assert_eq!(it.held_item(&w), Some("iron_pickaxe"));
        assert!(w.inventories.get_mut(&key).unwrap().set_selected(1));
        assert_eq!(it.held_item(&w), Some("dirt"));
        // An unmapped key has no inventory, so the runtime falls back to a
        // bare hand instead of panicking.
        it.player_key = Some(999);
        assert_eq!(it.held_item(&w), None);
    }

    #[test]
    fn a_pickaxe_in_hand_breaks_stone_within_the_server_tick_loop() {
        // Bare hand on stone needs 150 ticks, an iron pickaxe needs 8. The
        // server auto-completes once the accumulated progress reaches 1.0, so a
        // 20-tick window separates the two unambiguously.
        let key = 21;
        let mut w = world_with(key, Stack::EMPTY);
        w.set_block((5, 70, 5), crate::worldgen::STONE);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);

        let action = |a: Action, seq: u32| PlayerAction {
            action: a,
            pos: (5, 70, 5),
            direction: DIR_UP,
            sequence: seq,
        };
        // ServerPlayerGameMode.tick only *broadcasts* progress; the break
        // happens in handleBlockBreakAction(STOP_DESTROY_BLOCK) once the
        // accumulated progress clears 0.7, so the probe must send STOP.
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, 1));
        for _ in 0..20 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, 2));
        assert_eq!(
            w.block((5, 70, 5)),
            Some(crate::worldgen::STONE),
            "bare hand: 20 of 150 ticks is below the 0.7 hand-off"
        );

        // Switch to an iron pickaxe and retry (8 ticks needed).
        w.inventories
            .get_mut(&key)
            .unwrap()
            .set_slot(0, Stack::of(item_id("iron_pickaxe"), 1));
        it.handle_player_action(&mut w, action(Action::AbortDestroyBlock, 3));
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, 4));
        for _ in 0..20 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, 5));
        assert_eq!(
            w.block((5, 70, 5)),
            Some(crate::worldgen::AIR),
            "iron pickaxe: 20 ticks is far past 8"
        );
        // Stone drops cobblestone once the tool is correct.
        let dropped = w.dropped_items.values().next().expect("one drop");
        assert_eq!(dropped.item, item_id("cobblestone"));
    }

    #[test]
    fn a_wooden_pickaxe_is_never_correct_for_iron_ore() {
        // `#incorrect_for_wooden_tool` contains iron ore, so the `deniesDrops`
        // rule wins over `minesAndDrops` even though the block is pickaxe-tagged.
        let key = 22;
        let mut w = world_with(key, Stack::of(item_id("wooden_pickaxe"), 1));
        w.set_block((5, 70, 5), crate::worldgen::STONE);
        let it = {
            let mut it = PlayerInteraction::new();
            it.player_key = Some(key);
            it
        };
        assert!(!crate::tools::is_correct_for_drops(Some("wooden_pickaxe"), "iron_ore"));
        assert!(!it.can_harvest(Some("wooden_pickaxe"), "iron_ore"));
        assert!(it.can_harvest(Some("stone_pickaxe"), "iron_ore"));
        assert_eq!(it.held_item(&w), Some("wooden_pickaxe"));
    }
}

/// E71: tool durability — `Tool.damagePerBlock` → `ItemStack.hurtAndBreak`.
#[cfg(test)]
mod e71_tests {
    use super::*;
    use crate::inventory::Stack;

    fn item_id(name: &str) -> u32 {
        crate::items::item_registry().id_of(name).unwrap_or_else(|| panic!("{name}")) as u32
    }

    fn max_damage(name: &str) -> u32 {
        crate::items::item_registry()
            .get(name)
            .map_or(0, |i| i.max_damage as u32)
    }

    fn hit(pos: Pos, direction: u8, sequence: u32) -> BlockHit {
        BlockHit {
            hand: 0,
            pos,
            direction,
            click: (0.5, 1.0, 0.5),
            inside: false,
            world_border_hit: false,
            sequence,
        }
    }

    fn world_with(key: u64, stack: Stack) -> BlockWorld {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        let inv = w.join_inventory(key);
        inv.set_slot(0, stack);
        inv.dirty = false;
        w
    }

    /// Break one block with `it` at `pos` and return the held stack afterwards.
    fn break_block(it: &mut PlayerInteraction, w: &mut BlockWorld, key: u64, pos: Pos) -> Stack {
        w.set_block(pos, crate::worldgen::STONE);
        let action = |a: Action, seq: u32| PlayerAction {
            action: a,
            pos,
            direction: DIR_UP,
            sequence: seq,
        };
        it.handle_player_action(w, action(Action::StartDestroyBlock, 1));
        // 160 ticks covers even a bare hand on stone (150), and `tick` never
        // auto-breaks, so the STOP below is what removes the block.
        for _ in 0..160 {
            it.tick(w);
        }
        it.handle_player_action(w, action(Action::StopDestroyBlock, 2));
        assert_eq!(w.block(pos), Some(crate::worldgen::AIR), "stone broke");
        w.inventories[&key].slot(0)
    }

    #[test]
    fn every_broken_block_costs_one_durability() {
        let key = 31;
        let mut w = world_with(key, Stack::of(item_id("iron_pickaxe"), 1));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        for expected in [1u32, 2, 3] {
            let stack = break_block(&mut it, &mut w, key, (5, 70, 5));
            assert_eq!(stack.item, Some(item_id("iron_pickaxe")));
            assert_eq!(stack.count, 1);
            assert_eq!(stack.damage, expected, "one point per block");
        }
    }

    #[test]
    fn a_tool_disappears_when_the_last_point_is_spent() {
        let key = 32;
        let max = max_damage("wooden_pickaxe");
        assert_eq!(max, 59, "ToolMaterial.WOOD durability");
        let mut w = world_with(key, Stack::damaged(item_id("wooden_pickaxe"), 1, max - 1));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        let stack = break_block(&mut it, &mut w, key, (5, 70, 5));
        // `isBroken()` -> `shrink(1)`; tools stack to 1 so the slot is empty.
        assert!(stack.is_empty(), "the pickaxe broke: {stack:?}");
        // A bare hand can still break dirt, it just takes 15 ticks.
        w.set_block((6, 70, 5), crate::worldgen::DIRT);
        let action = |a: Action, seq: u32| PlayerAction {
            action: a,
            pos: (6, 70, 5),
            direction: DIR_UP,
            sequence: seq,
        };
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, 3));
        for _ in 0..15 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, 4));
        assert_eq!(w.block((6, 70, 5)), Some(crate::worldgen::AIR), "bare hand still works");
        assert!(w.inventories[&key].slot(0).is_empty(), "nothing to damage");
    }

    #[test]
    fn swords_are_charged_two_points_per_block() {
        let key = 33;
        let mut w = world_with(key, Stack::of(item_id("iron_sword"), 1));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        // Stone is not `#mineable_with_sword`, so the sword is slow but it still
        // wears — `Item#mineBlock` runs before the `hasCorrectToolForDrops`
        // branch. Give it enough ticks (speed 1.0 / destroy 1.5 / 100).
        w.set_block((5, 70, 5), crate::worldgen::DIRT); // dirt is 0.5s, 15 ticks at 1.0
        let action = |a: Action, seq: u32| PlayerAction {
            action: a,
            pos: (5, 70, 5),
            direction: DIR_UP,
            sequence: seq,
        };
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, 1));
        for _ in 0..20 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, 2));
        assert_eq!(w.block((5, 70, 5)), Some(crate::worldgen::AIR));
        assert_eq!(w.inventories[&key].slot(0).damage, 2, "sword damagePerBlock = 2");
    }

    #[test]
    fn a_non_damageable_stack_never_gains_damage() {
        let key = 34;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 64));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        let stack = break_block(&mut it, &mut w, key, (5, 70, 5));
        assert_eq!(stack.damage, 0);
        // `hurt_held_tool` on a MAX_DAMAGE-less item is a no-op.
        assert_eq!(w.hurt_held_tool(key, 5), None);
        assert_eq!(w.inventories[&key].slot(0).damage, 0);
    }

    #[test]
    fn an_empty_hand_is_never_hurt() {
        let key = 35;
        let mut w = world_with(key, Stack::EMPTY);
        assert_eq!(w.hurt_held_tool(key, 1), None);
        // An unknown player key is a no-op too.
        assert_eq!(w.hurt_held_tool(999, 1), None);
    }

    #[test]
    fn placing_a_block_does_not_wear_the_item() {
        // `Item#mineBlock` is the only durability path in this round; `useOn`
        // (`BlockItem.place`) does not damage the stack.
        let key = 36;
        let mut w = world_with(key, Stack::of(item_id("iron_pickaxe"), 1));
        w.set_block((5, 70, 5), crate::worldgen::STONE);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        // A pickaxe is not a BlockItem, so this is a PASS and nothing changes.
        let fx = it.handle_use_item_on(&mut w, hit((5, 70, 5), DIR_UP, 1));
        assert!(fx.is_empty());
        let stack = w.inventories[&key].slot(0);
        assert_eq!(stack.count, 1);
        assert_eq!(stack.damage, 0);
    }

    // ------------------------------------------------------------------
    // E75: death drops + respawn
    // ------------------------------------------------------------------

    #[test]
    fn death_drops_the_whole_inventory_and_clears_it() {
        let key = 41;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 5));
        w.join_inventory(key).set_slot(9, Stack::of(item_id("stone"), 12));
        w.set_player_pos(key, (8.5, 62.0, 8.5));

        let drops = w.record_death(key);
        assert_eq!(drops.len(), 2, "one entity per non-empty slot");
        assert!(w.inventories[&key].entries().is_empty(), "inventory cleared");
        assert_eq!(w.dropped_items.len(), 2);
        let items: Vec<u32> = w.dropped_items.values().map(|d| d.item).collect();
        assert!(items.contains(&item_id("dirt")) && items.contains(&item_id("stone")));
        // 掉落点围着死亡位置，不会都堆在同一点
        let xs: Vec<f64> = w.dropped_items.values().map(|d| d.pos.0).collect();
        assert!(xs[0] != xs[1], "drops must be spread out: {xs:?}");
        assert!(w.inventories[&key].dirty, "clearing must queue a CB 19");
    }

    #[test]
    fn death_records_the_block_position_for_last_death_location() {
        let key = 42;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 1));
        assert_eq!(w.death_position(key), None);
        w.set_player_pos(key, (-3.5, 71.0, 14.5));
        w.record_death(key);
        assert_eq!(w.death_position(key), Some((-4, 71, 14)), "floor of the death position");
    }

    #[test]
    fn a_death_without_items_still_records_the_position() {
        let key = 43;
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        w.set_player_pos(key, (1.0, 64.0, 1.0));
        assert!(w.record_death(key).is_empty());
        assert_eq!(w.death_position(key), Some((1, 64, 1)));
    }

    #[test]
    fn the_world_clock_advances_on_the_20hz_gate() {
        let mut w = BlockWorld::new(42);
        let t0 = std::time::Instant::now();
        assert_eq!(w.tick_world_at(t0), 0, "first call only seeds the baseline");
        // 100 ms → 两 tick
        assert_eq!(w.tick_world_at(t0 + std::time::Duration::from_millis(100)), 2);
        assert_eq!(w.clock.game_time, 2);
        assert_eq!(w.clock.phase(), 2);
        // 追上限制：一次 1 s 最多补 4 tick
        assert_eq!(w.tick_world_at(t0 + std::time::Duration::from_millis(1100)), 4);
        assert_eq!(w.clock.game_time, 6);
        // 不足 50 ms 不动
        assert_eq!(w.tick_world_at(t0 + std::time::Duration::from_millis(1120)), 0);
    }

    #[test]
    fn set_time_and_weather_queue_the_right_events() {
        let mut w = BlockWorld::new(42);
        w.set_time(crate::worldclock::TIME_NIGHT);
        assert_eq!(w.clock.phase(), crate::worldclock::TIME_NIGHT);
        assert!(w.clock.is_night());

        // 晴 → 雷雨：START_RAINING(1) + RAIN_LEVEL_CHANGE(7,1.0) + THUNDER(8,1.0)
        w.set_weather(true, true, 500);
        let events = w.take_game_events();
        assert_eq!(events, vec![(1, 0.0), (7, 1.0), (8, 1.0)]);
        assert!(w.take_game_events().is_empty(), "the queue is drained");

        // 转晴：STOP_RAINING(2) + 两个 level 归零
        w.set_weather(false, false, 500);
        assert_eq!(w.take_game_events(), vec![(2, 0.0), (7, 0.0), (8, 0.0)]);
    }

    #[test]
    fn a_dead_player_cannot_pick_up_their_own_drops() {
        let key = 45;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 5));
        w.set_player_pos(key, (8.5, 62.0, 8.5));
        w.record_death(key);
        assert_eq!(w.dropped_items.len(), 1);
        {
            let vitals = w.join_vitals(key);
            vitals.health = 0.0;
        }
        // 20 tick 足够越过 PICKUP_DELAY_TICKS(10)
        for _ in 0..20 {
            w.tick_pickup();
        }
        assert_eq!(w.dropped_items.len(), 1, "dead players must not vacuum the drops");
        assert!(w.inventories[&key].entries().is_empty());

        // 复活之后就能捡回来
        w.respawn_player(key);
        w.set_player_pos(key, (8.5, 62.0, 8.5));
        for _ in 0..20 {
            w.tick_pickup();
        }
        let stacks = w.inventories[&key].entries();
        assert_eq!(stacks.len(), 1, "alive players pick the drop back up");
        assert_eq!(stacks[0].1.count, 5);
    }

    #[test]
    fn respawn_resets_vitals_and_moves_the_player_to_spawn() {
        let key = 44;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 1));
        w.set_player_pos(key, (8.0, 62.0, 8.0));
        {
            let vitals = w.join_vitals(key);
            vitals.health = 0.0;
            vitals.food = 3;
            vitals.xp_total = 25;
            vitals.xp_level = 2;
            vitals.absorption = 4.0;
            vitals.hurt_time = 7;
        }
        assert!(w.respawn_player(key));
        let vitals = w.player_vitals(key).expect("vitals exist");
        assert_eq!(vitals.health, crate::vitals::MAX_HEALTH);
        assert_eq!(vitals.food, crate::vitals::MAX_FOOD);
        assert_eq!(vitals.absorption, 0.0);
        assert_eq!(vitals.hurt_time, 0);
        // 经验在重生时保留（vanilla 只在死亡时按规则处理）
        assert_eq!(vitals.xp_total, 25);
        assert_eq!(vitals.xp_level, 2);
        // 回到世界出生点
        assert_eq!(w.players[&key], crate::death::WORLD_SPAWN);
        assert_eq!(w.player_rot[&key], (0.0, 0.0));
    }

    // ---- E99: `getStateForPlacement` for side-mounted blocks ----------------

    #[test]
    fn wall_torch_placement_takes_facing_from_the_clicked_face() {
        assert_eq!(placement_props("wall_torch", DIR_EAST), vec![("facing", "east")]);
        assert_eq!(placement_props("wall_torch", DIR_WEST), vec![("facing", "west")]);
        assert_eq!(placement_props("wall_torch", DIR_NORTH), vec![("facing", "north")]);
        assert_eq!(placement_props("wall_torch", DIR_SOUTH), vec![("facing", "south")]);
        // A wall torch cannot hang from a floor or ceiling face.
        assert!(placement_props("wall_torch", DIR_UP).is_empty());
        assert!(placement_props("wall_torch", DIR_DOWN).is_empty());
    }

    // ---- E100: `StandingAndWallBlockItem` -----------------------------------

    fn block_name_of_id(id: u32) -> String {
        crate::worldgen::block_name(id)
    }

    #[test]
    fn torches_map_to_their_wall_variant() {
        for (held, wall) in [
            ("torch", "wall_torch"),
            ("soul_torch", "soul_wall_torch"),
            ("redstone_torch", "redstone_wall_torch"),
        ] {
            let id = wall_variant_id(held).unwrap_or_else(|| panic!("{held}"));
            assert_eq!(block_name_of_id(id), format!("minecraft:{wall}"));
        }
        // Not a standing/wall item.
        assert_eq!(wall_variant_id("wheel"), None);
        assert_eq!(wall_variant_id("stone"), None);
    }

    #[test]
    fn signs_and_banners_map_to_their_wall_variant() {
        for (held, wall) in [
            ("oak_sign", "oak_wall_sign"),
            ("oak_hanging_sign", "oak_wall_hanging_sign"),
            ("white_banner", "white_wall_banner"),
        ] {
            let id = wall_variant_id(held).unwrap_or_else(|| panic!("{held}"));
            assert_eq!(block_name_of_id(id), format!("minecraft:{wall}"));
        }
        // Already the wall form -> no further derivation.
        assert_eq!(wall_variant_id("oak_wall_sign"), None);
        assert_eq!(wall_variant_id("white_wall_banner"), None);
    }

    #[test]
    fn wall_variants_exist_in_the_block_registry() {
        // The dump proved `wall_torch` has **no item**; it must still be a block.
        for name in ["wall_torch", "soul_wall_torch", "redstone_wall_torch"] {
            assert!(block_registry().id_of(name).is_some(), "{name}");
        }
        // And it really is absent from the *item* registry (1658 items).
        assert!(
            crate::items::item_registry().id_of("wall_torch").is_none(),
            "wall_torch must not be an item"
        );
    }

    // E105: the state overlay survives a restart through its sidecar file.
    #[test]
    fn state_overrides_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("mc_states_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stairs = block_registry().id_of("oak_stairs").expect("oak_stairs") as u32;
        let pos = (8, 70, 8);
        let props = [
            ("facing", "east"),
            ("half", "top"),
            ("shape", "straight"),
            ("waterlogged", "false"),
        ];
        {
            let mut w = BlockWorld::with_storage(42, &dir);
            w.get_or_generate(0, 0);
            assert!(w.set_block_with_props(pos, stairs, &props));
            assert_eq!(
                crate::state_props::state_value(w.state_at(pos), "facing"),
                Some("east")
            );
            w.save_world().expect("save");
        }
        let mut w2 = BlockWorld::with_storage(42, &dir);
        w2.get_or_generate(0, 0);
        assert_eq!(w2.block(pos), Some(stairs), "block id restored");
        assert_eq!(
            crate::state_props::state_value(w2.state_at(pos), "facing"),
            Some("east"),
            "facing must survive the restart"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wall_forms_drop_their_standing_counterpart() {
        assert_eq!(bare_block_form("wall_torch"), "torch");
        assert_eq!(bare_block_form("soul_wall_torch"), "soul_torch");
        assert_eq!(bare_block_form("redstone_wall_torch"), "redstone_torch");
        assert_eq!(bare_block_form("oak_wall_sign"), "oak_sign");
        assert_eq!(bare_block_form("oak_wall_hanging_sign"), "oak_hanging_sign");
        assert_eq!(bare_block_form("white_wall_banner"), "white_banner");
        // Blocks that are not a wall form are returned untouched.
        assert_eq!(bare_block_form("torch"), "torch");
        assert_eq!(bare_block_form("short_grass"), "short_grass");
    }

    #[test]
    fn complete_props_fills_the_waterlogged_default() {
        let sign = block_registry().id_of("oak_wall_sign").expect("oak_wall_sign") as u32;
        let filled = complete_props(sign, vec![("facing", "east")]);
        // `oak_wall_sign` = facing + waterlogged; the default is `false`.
        assert_eq!(filled.len(), 2, "{filled:?}");
        assert!(filled.contains(&("facing", "east")), "{filled:?}");
        assert!(filled.contains(&("waterlogged", "false")), "{filled:?}");
        // And that combination resolves to a real, non-default state.
        let state = crate::state_props::state_id(sign, &filled).expect("state id");
        assert_eq!(crate::state_props::state_value(state, "facing"), Some("east"));
    }

    #[test]
    fn ordinary_blocks_have_no_placement_props() {
        for dir in [DIR_UP, DIR_DOWN, DIR_NORTH, DIR_SOUTH, DIR_WEST, DIR_EAST] {
            assert!(placement_props("stone", dir).is_empty(), "dir={dir}");
            assert!(placement_props("dirt", dir).is_empty(), "dir={dir}");
        }
    }

    #[test]
    fn the_placed_state_matches_the_dumped_ids() {
        // facing=east must resolve to the state the E98 probe asserts (4930).
        let id = block_registry().id_of("wall_torch").expect("wall_torch");
        let props = placement_props("wall_torch", DIR_EAST);
        assert_eq!(
            crate::state_props::state_id_or_default(id as u32, &props),
            4930
        );
    }
}
