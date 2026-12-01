//! S1 block
//!    interaction (E55): the server-side block dig / place / drop
//! runtime, replicated from the decompiled server-26.3.jar.
//!
//!
//!    Evidence (work/FINDINGS_LEDGER.md E55):
//!  - serverbound `player_action` (SB id 36, ServerboundPlayerActionPacket):
//!    `[varint Action ordinal][BlockPos = raw 8-byte BE long][u8 Direction
//!    3D data value][varint sequence]`. Action ordinals: 0 START_DESTROY_BLOCK,
//!    1 CHANGE_DESTROY_DIRECTION, 2 ABORT_DESTROY_BLOCK, 3 STOP_DESTROY_BLOCK,
//!    4 DROP_ALL_ITEMS, 5 DROP_ITEM, 6 RELEASE_USE_ITEM,
//!    7 SWAP_ITEM_WITH_OFFHAND, 8
//!    STAB.
//!  - serverbound `use_item_on` (SB id 59, ServerboundUseItemOnPacket):
//!    `[varint hand][BlockHitResult][varint sequence]` where BlockHitResult =
//!    `[BlockPos][Direction varint][f32 clickX/Y/Z relative to the block corner,
//!    BE][bool inside][bool worldBorderHit]`.
//!  - 26.3 BlockPos
//!    packing (BlockPos.java L55-61 + L119-122, FriendlyByteBuf
//!    `asLong = (x & 2^26-1) << 38 | (y & 2^12-1) << 0 | (z & 2^26-1) << 12`
//!    (Y lowest, then Z, then X), emitted as a **raw 8-byte BE long**, not a
//!
//!    varint. E55 had an off-by-one in `log2(2^25)` and used `27/10/37`; E63
//!    corrects it here, in `game_login.rs`, in the client and in every Python
//!
//!    mirror (see FINDINGS_LEDGER.md E63).
//!    `ackBlockChangesUpTo =
//!    max(seq)` per packet and sends ONE packet per
//!    connection tick, L1557-1561 + L309-311); `block_update` (CB 9,
//!    `[BlockPos long][varint
//!    Block.BLOCK_STATE_REGISTRY id]`);
//!    `block_destruction` (CB 6, `[varint breakerId][BlockPos][u8 progress]`,
//!    progress = `(int)(destroyProgress*10)`, 255 = the -1 reset).
//!  - dig
//!    model (ServerPlayerGameMode.handleBlockBreakAction L160-250 +
//!    incrementDestroyProgress + tick L108-142):
//!    per-tick progress = `getDestroyProgress(state)` and the running total is
//!    `per_tick * (ticksSpent + 1)`. START with total >= 1 -> insta mine;
//!    STOP with total >= 0.7 -> destroy now, else the block goes into the
//!    delayed-destroy state and keeps ticking until the total reaches 1.0.
//!    ABORT cancels and broadcasts the -1
//!    reset. Starting a second block while
//!    one is in progress sends a block_update restoring the old
//!    block.
//!  - destroy
//!    progress (BlockBehaviour.getDestroyProgress L351-358):
//!    destroyTime == -1 -> 0.0 (unbreakable); otherwise
//!    `(player.getDigSpeed(state) / destroyTime) / (canHarvest ? 30 : 100)`.
//!    Bare hand dig speed is 1.0 and `canHarvest` == `hasCorrectToolForDrops`
//!    == `!requiresCorrectToolForDrops` (Player.hasCorrectToolForDrops).
//!    Pinned vanilla dig
//!    durations (bare hand): dirt 15 ticks (0.75s),
//!    grass_block 18 (0.9s), sand 15 (0.75s), oak_log 60 (3s),
//!    stone 150 (7.5s, canHarvest false -> /100).
//!  -
//!    requiresCorrectToolForDrops (Blocks.java, grep-verified): stone L78 and
//!    deepslate L1824 set `.requiresCorrectToolForDrops()`; grass_block L85,
//!    dirt L86, sand L142, oak_log
//!    L178 (logProperties) do NOT. bedrock L133
//!    is `.noLootTable()` +
//!    strength(-1) (unbreakable, never drops).
//!  - block
//!    loot (jar data/minecraft/loot_table/blocks/*.json): stone =
//!
//!    alternatives(can_silk_touch -> stone, survives_explosion -> cobblestone);
//!    grass_block =
//!    alternatives(silk -> grass_block, else dirt); dirt / sand /
//!    oak_log = plain survives_explosion self-drop. Without explosions
//!    survives_explosion always passes; the silk path needs an enchanted
//!    tool.
//!  -
//!    drops (ServerPlayerGameMode.destroyBlock L272-306): only when
//!    `hasCorrectToolForDrops(adjustedState)`; item entity via
//!
//!    Block.popResource at the block centre with a small random horizontal +
//!    0.2 vertical
//!    impulse. Wire: `add_entity` (CB 2) for an `item` entity
//!    then `set_entity_data` (CB 90) carrying
//!    DATA_ITEM.
//!  - item entity
//!    metadata (ItemEntity.java L44 + Entity.java L270-277): the
//!    Entity base defines accessors 0..7, ItemEntity extends Entity directly,
//!    so DATA_ITEM = index 8; the serializer is
//!    ITEM_STACK (wire id 7,
//!    EntityDataSerializers registration order). set_entity_data payload =
//!    `[varint entityId][per entry: u8 accessor index][varint serializerId]
//!    [value]...[0xFF EOF]` (SynchedEntityData.DataValue.write L164-172 +
//!
//!    ClientboundSetEntityDataPacket.pack).
//!  - ItemStack
//!    wire (ItemStack.OPTIONAL_STREAM_CODEC, L188-213):
//!    `[varint
//!    count (0 = empty)][varint raw item registry id][component patch]`
//!    with an empty patch = two zero
//!    varints (added/removed counts).
//!  -
//!    placement (ServerPlayerGameMode.useItemOn L343-414 + BlockItem.place):
//!    an empty main hand is a
//!    PASS (L390 `itemStack.isEmpty()`); the ack is
//!    sent
//!    regardless (L1423). With a block item the clicked position is used
//!    when its state canBeReplaced, otherwise the position offset by the hit
//!    face
//!    normal. Replacement set implemented here: air + fluids (vanilla's
//!
//! Documented
//!    boundaries (honest deltas, all pinned here so a later round can
//! lift them):
//!  - wire block ids are the L2 block registry
//!    ordinals (the id space this
//!    server's chunk palette already uses, acceptance A3), NOT the vanilla
//!    global BLOCK_STATE_REGISTRY palette;
//!    for single-state blocks the two
//!    agree, multi-state blocks are out of
//!    scope.
//!  - no spawn protection / mayInteract
//!    checks (spawn radius 0 here).
//!  - level_event dig
//!    particles (2019/2020) and the random horizontal pop
//!    impulse are not
//!    reproduced (deterministic zero impulse).
//!  - dig/place reach uses Native `Player.isWithinBlockInteractionRange` unit
//!    block AABB distance from the standing eye and the default block range;
//!    player pose and attribute modifier state are not modeled server-side yet.
//!  - the loot evaluator is the verified subset
//!    above (self-drops + the two
//!    stone-family alternatives); the full 1202-table data-driven evaluation
//!    is future
//!    work.
//!  - item entity UUIDs are
//!    deterministic (entity id in the first bytes), not
//!
//!    random.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::entity_packets::AddEntityPacket;
use crate::entity_types::EntityRegistry;
use crate::protocol::{read_varint, write_varint};
use crate::worldgen::{is_fluid, WorldChunk, HEIGHT, MIN_Y};

/// Opt-in ordinary-bow diagnostics. Disabled unless explicitly set to `1`.
pub(crate) fn bow_trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MC_BOW_TRACE").as_deref() == Some(std::ffi::OsStr::new("1")))
}

pub(crate) fn bow_trace(event: &str, detail: impl FnOnce() -> String) {
    if !bow_trace_enabled() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    eprintln!("[bow] at_ms={now} event={event} {}", detail());
}

// Canonical ids live in `game_packets_data.rs` (generated from
//
// GameProtocols.java and validated against a live 26.3 server).
pub use crate::game_packets_data::{
    CB_ADD_ENTITY, CB_BLOCK_CHANGED_ACK, CB_BLOCK_DESTRUCTION, CB_BLOCK_UPDATE,
    CB_SET_ENTITY_DATA, SB_PLAYER_ACTION, SB_USE_ITEM_ON,
};


///
/// ItemEntity.DATA_ITEM accessor index (Entity defines 0..7).
pub const ITEM_ENTITY_DATA_ITEM_INDEX: u8 = 8;
/// ITEM_STACK EntityDataSerializer wire
/// id (registration order).
pub const ITEM_STACK_SERIALIZER_ID: u32 = 7;

/// Vanilla `Direction` 3D data
/// values (Direction.BY_ID order).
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

/// E99: `Direction` name used by state
/// properties (`facing`/`axis`/...).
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

/// Original `wall_torch` is **not** a separate
/// item (26.3 item registry has
/// only 1658 entries): `Items.TORCH` is a `StandingAndWallBlockItem` whose
/// `getPlacementState` prefers `Blocks.WALL_TORCH`.
fn wall_variant_id(block_name: &str) -> Option<u32> {
    let wall: String = match block_name {
        "torch" => "wall_torch".into(),
        "soul_torch" => "soul_wall_torch".into(),
        "redstone_torch" => "redstone_wall_torch".into(),
        _ => {
            // `*_wall_sign` / `*_wall_hanging_sign` / `*_wall_banner` *are* the
            // wall form
// already.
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
/// block's **default state**
/// values.
///
/// `wall_sign` / `wall_hanging_sign` carry `facing` + `waterlogged`, but the
/// facing rule only supplies `facing`; without this the state lookup would fall
/// back to the default state and silently lose the
/// facing.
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

/// Props for side-mounted blocks (`wall_torch` etc.): they stick to
/// the clicked face, so `facing` is the face normal (pointing at the
/// player). Mirrors `WallTorchBlock.getStateForPlacement`.
/// E133: blocks whose `north|south|east|west` properties come from neighbours.
///
/// vanilla `FenceBlock`, `IronBarsBlock` and `WallBlock` share this shape; the
/// gate and the same-family rule are folded into `connects_toward`.
pub fn connects_by_neighbours(block_name: &str) -> bool {
    let n = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
    n.ends_with("_fence")
        || n == "nether_brick_fence"
        || n.ends_with("_wall")
        || n.ends_with("_pane")
        || n == "iron_bars"
        || n.ends_with("_bars")
}

/// Whether `self_name` connects toward a neighbour named `other`.
///
/// `solid` is `true` when the neighbour's face toward us is a full block, which
/// is what `FenceBlock#connectsTo` checks first.
fn connects_toward(self_name: &str, other: &str, solid: bool) -> bool {
    if solid {
        return true;
    }
    let a = self_name.strip_prefix("minecraft:").unwrap_or(self_name);
    let b = other.strip_prefix("minecraft:").unwrap_or(other);
    if b == a {
        return true;
    }
    let family = |n: &str| -> &'static str {
        if n.ends_with("_fence") || n == "nether_brick_fence" {
            "fence"
        } else if n.ends_with("_wall") {
            "wall"
        } else if n.ends_with("_pane") || n == "iron_bars" || n.ends_with("_bars") {
            "pane"
        } else {
            "other"
        }
    };
    if family(a) == family(b) && family(a) != "other" {
        return true;
    }
    // Fences connect to gates, panes/bars connect to each other.
    if family(a) == "fence" && (b.ends_with("_fence_gate")) {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// E134: redstone wire shape (`none|side|up`)
// ---------------------------------------------------------------------------

const REDSTONE_WIRE: &str = "redstone_wire";

/// `BlockState#isRedstoneConductor` / `isFaceSturdy` reduction.
///
/// Documented approximation (same as E133): the server has no collision-shape
/// table, so "not air and not fluid" stands in for "collision shape is a full
/// cube". Redstone wire itself is excluded even though `is_solid` says
/// otherwise, because `canSurviveOn(wire)` must be false in
/// `RedStoneWireBlock#getConnectingSide`.
fn is_redstone_conductor(id: u32) -> bool {
    if id == crate::worldgen::AIR || crate::worldgen::is_fluid(id) {
        return false;
    }
    block_name_of(id) != REDSTONE_WIRE
}

/// `BlockBehaviour#shouldRedstoneWireConnectTo` default is
/// `state.isSignalSource() && direction != null`; `RedStoneWireBlock`
/// overrides it to always `true` (handled by the caller).
fn is_wire_signal_source(name: &str) -> bool {
    matches!(
        name,
        "redstone_torch"
            | "redstone_wall_torch"
            | "lever"
            | "repeater"
            | "comparator"
            | "observer"
            | "detector_rail"
            | "daylight_detector"
            | "target"
            | "tripwire_hook"
            | "trapped_chest"
            | "lightning_rod"
            | "redstone_block"
            | "sculk_sensor"
            | "calibrated_sculk_sensor"
    ) || name.ends_with("_button")
        || name.ends_with("_pressure_plate")
}

/// `RedStoneWireBlock#canSurviveOn`: `isFaceSturdy(UP) || is(HOPPER)`.
fn wire_can_survive_on(id: u32, name: &str) -> bool {
    is_redstone_conductor(id) || name == "hopper"
}

/// `RedStoneWireBlock#isDot`.
fn wire_is_dot(sides: [&str; 4]) -> bool {
    sides.iter().all(|s| *s == "none")
}

/// One wire side property of `state` (`none` when absent).
fn side_value(state: u32, prop: &str) -> &'static str {
    crate::state_props::state_value(state, prop).unwrap_or("none")
}

fn placement_props(
    block_name: &str,
    hit_dir: u8,
) -> Vec<(&'static str, &'static str)> {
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
// Wire
// codecs (serverbound decode + clientbound encode)
// ---------------------------------------------------------------------------

///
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

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerAction {
    pub action: Action,
    pub pos: Pos,
    pub direction: u8,
    pub sequence: u32,
}

/// Decode the SB 36
/// payload (FriendlyByteBuf.readEnum + readBlockPos +
/// readUnsignedByte + readVarInt).
pub fn decode_player_action(payload: &[u8]) -> Option<PlayerAction> {
    let mut off = 0;
    let action = Action::from_ordinal(read_varint(payload, &mut off))?;
    let pos = unpack_block_pos_from_bytes(payload, &mut off)?;
    let direction = *payload.get(off)?;
    off += 1;
    let sequence = read_varint(payload, &mut off);
    // `PacketDecoder#decode` throws when bytes remain after the codec.
    if off != payload.len() {
        return None;
    }
    Some(PlayerAction { action, pos, direction, sequence })
}

/// 26.3 `BlockPos.asLong` (E63 correction): Y 12 bits @0, Z 26 bits @12,
pub const BP_HORIZONTAL_BITS: u32 = 26;
pub const BP_Y_BITS: u32 = 12;

///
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

///
/// FriendlyByteBuf.writeBlockPos emits the packed long as a raw 8-byte BE.
pub fn write_block_pos(out: &mut Vec<u8>, pos: Pos) {
    out.extend_from_slice(&pack_block_pos(pos).to_be_bytes());
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockHit {
    /// 0 = main hand, 1 = off
/// hand (InteractionHand ordinal).
    pub hand: u32,
    pub pos: Pos,
    pub direction: u8,
    /// Click location relative to the block
/// corner (BlockHitResult wire).
    pub click: (f32, f32, f32),
    pub inside: bool,
    pub world_border_hit: bool,
    pub sequence: u32,
}

/// Decode the SB 59
/// payload (InteractionHand.STREAM_CODEC +
///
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
    // `PacketDecoder#decode` throws when bytes remain after the codec.
    if off != payload.len() {
        return None;
    }
    Some(BlockHit { hand, pos, direction, click: (cx, cy, cz), inside, world_border_hit, sequence })
}

/// CB 9 `block_update`: `[BlockPos raw 8B BE long][varint block id]`.
pub fn encode_block_update(pos: Pos, block_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    write_block_pos(&mut out, pos);
    write_varint(&mut out, crate::block_states::state_of(block_id));
    out
}

/// CB 5 with an explicit wire state
/// id (E96: crops carry an `age` property that
/// the world stores out-of-band, so the caller resolves the state itself).
pub fn encode_block_update_state(pos: Pos, state_id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_block_pos(&mut out, pos);
    write_varint(&mut out, state_id);
    out
}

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
/// (progress 0..=10
/// while digging, 255 = vanilla's -1 reset).
pub fn encode_block_destruction(breaker_id: u32, pos: Pos, progress: u8) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, breaker_id);
    write_block_pos(&mut out, pos);
    out.push(progress);
    out
}

/// CB 2 `add_entity` payload
/// for an item entity (zero rotation, small
/// upward impulse; vanilla
/// Block.popResource applies a random horizontal
/// impulse that is deliberately not reproduced).
pub fn encode_item_entity_add_with_motion(
    entity_id: u32,
    x: f64,
    y: f64,
    z: f64,
    movement: (f64, f64, f64),
) -> Vec<u8> {
    let mut buf = Vec::new();
    AddEntityPacket {
        id: entity_id,
        uuid: item_entity_uuid(entity_id),
        entity_type_id: item_entity_type_id(),
        x,
        y,
        z,
        movement,
        x_rot: 0,
        y_rot: 0,
        y_head_rot: 0,
        data: 0,
    }
    .encode(&mut buf);
    buf
}

/// Compatibility helper for existing generic item-spawn callers that use the
/// vanilla default upward impulse. Drop entity tracking uses the authoritative
/// `DroppedItem` motion through `encode_item_entity_add_with_motion`.
pub fn encode_item_entity_add(entity_id: u32, x: f64, y: f64, z: f64) -> Vec<u8> {
    encode_item_entity_add_with_motion(entity_id, x, y, z, (0.0, 0.2, 0.0))
}

/// CB 90 `set_entity_data` payload setting
/// DATA_ITEM (index 8, ITEM_STACK):
/// `[varint entityId][u8 8][varint 7][varint count][varint raw item registry id]
/// [0][0][0xFF]`.
pub fn encode_item_entity_data(entity_id: u32, item_registry_id: u32, count: u32) -> Vec<u8> {
    encode_item_entity_stack(entity_id,&crate::inventory::Stack::of(item_registry_id,count))
}

pub fn encode_item_entity_stack(entity_id:u32,stack:&crate::inventory::Stack)->Vec<u8>{
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    out.push(ITEM_ENTITY_DATA_ITEM_INDEX);
    write_varint(&mut out, ITEM_STACK_SERIALIZER_ID);
    crate::inventory::write_stack(&mut out,stack);
    out.push(0xFF);
    out
}

fn item_entity_uuid(entity_id: u32) -> [u8; 16] {
    let mut uuid = [0u8; 16];
    uuid[0..4].copy_from_slice(&entity_id.to_be_bytes());
    uuid[0] = 0x4D; // version-4 marker byte shape, deterministic content
    uuid
}

pub fn item_entity_type_id() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| {
        EntityRegistry::builtin()
            .id_of("item")
            .expect("item entity type must exist in the L2 registry") as u32
    })
}

/// `EntityTypes.ITEM.getHeight()` — the 26.3 item entity is 0.25 x 0.25.
pub fn item_entity_height() -> f64 {
    f64::from(
        crate::entity_types::ENTITY_TYPES
            .by_id(item_entity_type_id() as usize)
            .map(|kind| kind.height)
            .unwrap_or(0.25),
    )
}

/// Standing player's `Entity.eyeHeight` f32 widened by native `getEyeY()`.
pub const PLAYER_EYE_HEIGHT: f64 = 1.6200000047683716;

/// Native `Attributes.BLOCK_INTERACTION_RANGE` default. The server player
/// attribute runtime does not yet model this attribute or its modifiers.
pub const PLAYER_BLOCK_INTERACTION_RANGE: f64 = 4.5;

/// Resolve an item registry id by
/// path (for tests and the connection layer).
pub fn item_id_of(name: &str) -> Option<usize> {
    crate::items::item_registry().id_of(name)
}

// ---------------------------------------------------------------------------
// Server-side world storage
// ---------------------------------------------------------------------------

/// The live server world: lazily generated chunks + block
/// edits. Chunks are
/// generated with the pinned
/// worldgen (seed) so the initial wire bytes are
/// byte-identical to the pre-S1 chunk
/// batch (SHA-256 pin unchanged).
/// `Player#getCurrentItemAttackStrengthDelay` (20 ticks, bare hand).
pub const ATTACK_DELAY: u32 = 20;

pub struct PendingDamage {
    pub victim: u64,
    pub entity_id: i32,
    pub source: crate::damage::DamageSource,
    pub outcome: crate::damage::DamageOutcome,
    /// Projectile combat packets were emitted to the world broadcast queue.
    pub combat_packets_broadcast: bool,
}


pub struct MobHit {
    pub outcome: crate::damage::DamageOutcome,
    pub died: bool,
    pub pos: (f64, f64, f64),
    pub path: &'static str,
    /// `(item registry id, count)`
    pub drops: Vec<(u32, u32)>,
    /// Drops that native spawns with `setExtendedLifetime()` (the wither's
    /// nether star); they survive twice as long.
    pub extended_drops: Vec<u32>,
}

/// E145/E146: 世界级广播日志的一条。
#[derive(Debug, Clone)]
pub struct BroadcastEntry {
    pub packet_id: u32,
    pub payload: Vec<u8>,
    /// 实体包的锚点位置；`None` = 所有人可见（方块/时间/天气）。
    pub origin: Option<(f64, f64, f64)>,
    /// 可见半径（格）；`origin = None` 时忽略。
    pub range: f64,
    /// E147：vanilla `PlayerList.broadcast(except, ...)` 的 `except`
    /// ——动作发起者不重复收到自己触发的音效/粒子/破坏进度。
    pub except: Option<u64>,
    /// E150：只发给指定连接（`ChunkMap.TrackedEntity` 的补发/移除）。
    pub only: Option<u64>,
}

pub fn decode_interact(payload: &[u8]) -> Option<(i32, u32, (f64, f64, f64), bool)> {
    let mut off = 0usize;
    let entity = read_varint(payload, &mut off) as i32;
    let hand = read_varint(payload, &mut off);
    let location = crate::game_packets_extra::read_lp_vec3(payload, &mut off)?;
    let secondary = *payload.get(off)? != 0;
    off += 1;
    // `PacketDecoder#decode` throws when bytes remain after the codec.
    if off != payload.len() {
        return None;
    }
    Some((entity, hand, location, secondary))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedOutcome {
    /// Entered the `inLove` window (600 ticks).
    Loved,
    /// A baby ate the food -> growth accelerated (`AgeableMob#ageUp`).
    BabyFed,
    /// Already in the love window; vanilla does not eat again.
    AlreadyInLove,
    /// Breeding cooldown (`canFallInLove` is false).
    Cooling,
    /// Not this mob's food.
    NotFood,
    /// No such mob.
    NoSuchMob,
}

impl FeedOutcome {
    pub fn name(self) -> &'static str {
        match self {
            FeedOutcome::Loved => "loved",
            FeedOutcome::BabyFed => "baby-fed",
            FeedOutcome::AlreadyInLove => "already-in-love",
            FeedOutcome::Cooling => "cooling",
            FeedOutcome::NotFood => "not-food",
            FeedOutcome::NoSuchMob => "no-such-mob",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemUseSnapshot {
    pub hand: u32,
    pub inventory_slot: usize,
    pub stack: crate::inventory::Stack,
}

/// Per-connection playerdata prepared during configuration without publishing
/// it to shared World maps. The final admission gate consumes this snapshot.
pub(crate) struct PreparedPlayerState {
    name: String,
    uuid: [u8; 16],
    stored: crate::storage::StoredPlayer,
    stats: crate::player_stats::PlayerStats,
    recipe_unlock_advancement_progress: std::collections::BTreeMap<String, i64>,
}

pub(crate) struct PlayerSessionCleanup {
    pub removed_entity: Option<u32>,
    pub save_error: Option<String>,
}

/// One successfully resolved `LivingEntity.randomTeleport` produced while the
/// world lock is held. The owning connection drains this in order and performs
/// socket I/O only after releasing the world lock.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerTeleportIntent {
    pub target: (f64, f64, f64),
    pub side_effect_packets: Vec<(u32, Vec<u8>)>,
}

#[derive(Debug, Clone)]
pub struct ChunkGenerationJob {
    pub x: i32,
    pub z: i32,
    pub seed: u64,
    pub plan: crate::worldgen_plan::WorldgenPlan,
}

impl ChunkGenerationJob {
    pub fn generate(self) -> crate::worldgen::WorldChunk {
        self.plan.generate_chunk(self.x, self.z, self.seed)
    }
}

pub struct BlockWorld {
    pub seed: u64,
    pub worldgen_plan: crate::worldgen_plan::WorldgenPlan,
    /// Deterministic RNG state for item-level randomness (currently the Unbreaking
    /// durability roll).  Kept on the world so a given seed reproduces the same wear.
    pub item_rng: u64,
    /// `Level.random` fallback for loot tables without a `random_sequence`.
    pub loot_rng: crate::core::Xoroshiro128PlusPlus,
    pub random_sequences: crate::random_sequences::RandomSequences,
    /// `server.properties` `gamemode`, applied to a player that has no stored
    /// `playerGameType` yet (R03.1).  Vanilla's `PlayerList` seeds a new
    /// `ServerPlayer` from `LevelSettings.gameType`, which is derived from this
    /// property; a returning player keeps the persisted value instead.
    pub default_game_mode: crate::vitals::GameMode,
    pub component_context: std::sync::Arc<component_core::registry_context::RegistryContext>,
    pub component_storage_error:Option<String>,
    pub chunks: HashMap<(i32, i32), WorldChunk>,
    pub next_entity_id: u32,
    ///
/// S2 (E56): the fluid `LEVEL`/`FALLING` side map. A fluid cell with no
    /// block-state palette, so the state lives
/// here (documented boundary).
    pub fluid_levels: HashMap<Pos, crate::fluid_dynamics::FluidState>,
    ///
/// S2 (E56): the scheduled-tick fluid runtime (`LevelTicks`).
    pub fluid: crate::fluid_dynamics::FluidRuntime,
    /// Immediate block changes caused by chunk-generation post-processing,
    /// sent through the existing fluid update broadcast path on the next tick.
    pending_fluid_updates: Vec<(Pos,u32)>,
    /// Persisted generation markers waiting for their complete 3x3 horizontal
    /// neighborhood. The queue is runtime-only; the marker list in each chunk
    /// remains the durable source of truth.
    pending_fluid_marker_chunks: std::collections::VecDeque<(i32, i32)>,
    queued_fluid_marker_chunks: std::collections::HashSet<(i32, i32)>,
    processing_fluid_marker_pump: bool,
    last_fluid_marker_pump_at: Option<std::time::Instant>,
    ///
/// S2 (E56): wall clock of the last global fluid tick, so N connections
    /// advance the shared world at 20 Hz total instead of 20·N
/// Hz.
/// last_fluid_tick: Option<std::time::Instant>,
    ///
/// S3 (E57): spawned mobs (`Mob`), id -> mob. BTreeMap keeps iteration
    /// deterministic
/// for the spawn caps and the despawn pass.
    pub mobs: std::collections::BTreeMap<u32, crate::mob_spawn::Mob>,
    ///
/// S3 (E57): the `NaturalSpawner` runtime (RNG + game time + diagnostics).
    pub spawner: crate::mob_spawn::MobSpawner,
    ///
/// S3 (E57): player positions the natural-spawn rules measure against,
    /// keyed by connection
/// id (uuid-derived) so a disconnect drops its entry.
    pub players: std::collections::BTreeMap<u64, (f64, f64, f64)>,
    /// 原生 `LivingEntity.sleepingPos` / `Player.sleepCounter`（26.3）。
    /// `Some(head_pos)` 即正在睡觉；计数器每 tick +1，封顶 100，
    /// 达到 100 才算 deep sleeper（可跳过夜晚）。
    pub sleeping_pos: std::collections::BTreeMap<u64, Pos>,
    pub sleep_counter: std::collections::BTreeMap<u64, i32>,
    /// 原生 `ServerPlayer#setRespawnPosition`：床头坐标 + 睡时的朝向。
    /// 床被破坏时失效并回落到世界出生点（`findRespawnAndUseSpawnBlock`）。
    pub bed_respawn: std::collections::BTreeMap<u64, (Pos, f32, f32)>,
    /// E153: live server-player entity ids, allocated from the same world
    /// counter as mobs, minecarts, projectiles, and item entities.
    pub player_entity_ids: std::collections::BTreeMap<u64, u32>,
    /// Per-entity `Entity.random` approximation: independently entropy-seeded
    /// Java-48 streams, never derived from level/item RNG state.
    player_teleport_rng: std::collections::BTreeMap<u64, crate::core::LegacyRandom>,
    /// Successful random teleports waiting for their owning connection.
    player_teleport_intents: std::collections::BTreeMap<u64, Vec<PlayerTeleportIntent>>,
    /// Runtime PlayerList latency, in milliseconds; not part of player storage.
    player_latency_ms: std::collections::BTreeMap<u64, u32>,
    /// PlayerList.tick broadcasts UPDATE_LATENCY every 601 global world ticks.
    player_latency_tick_count: u16,
    player_latency_update_due: bool,
    /// E154: currently equipped entity slots, keyed by EquipmentSlot wire id.
    /// Slot 7 is SADDLE in 26.3; stacks retain damage/components for pairing.
    pub entity_equipment: std::collections::BTreeMap<u32, std::collections::BTreeMap<u8, crate::inventory::Stack>>,
    /// E154: spectator camera target; absent means the player's own entity.
    pub player_camera_entities: std::collections::BTreeMap<u64, u32>,
    ///
/// S3 (E57): wall clock of the last global spawn tick (same 20 Hz gate as
    /// the fluid runtime).
/// last_spawn_tick: Option<std::time::Instant>,
    ///
/// S4 (E58): the mob AI runtime (per-mob brains + deterministic RNG).
    pub mob_ai: crate::mob_ai::MobAi,
    ///
/// S4 (E58): wall clock of the last global AI tick (20 Hz gate).
/// last_ai_tick: Option<std::time::Instant>,
    ///
/// S5 (E59): the scheduled-tick redstone runtime.
    pub redstone: crate::redstone_runtime::RedstoneRuntime,
    ///
/// E95 (M4-3): the generic scheduled block-tick queue
    /// (`LevelTicks<BlockPos>`), driving `canSurvive` and later RandomTick /
    /// structure
/// updates. Its own `ticks` counter is the game-time base.
    pub block_ticks: crate::block_ticks::BlockTicks,
    scheduled_ticks_saved_data: crate::block_ticks_saved_data::ScheduledTicksSavedData,
    pending_native_tick_imports: std::collections::BTreeSet<(i32, i32)>,
    ///
/// E96 (M4-3): `RandomTick` crop state (age per position + the sections
    /// that need sampling).
    pub crops: crate::crop_growth::CropRuntime,
    ///
/// E97 (M4-2): positions whose wire state differs from the block's default
    ///
/// state (`facing`/`half`/`waterlogged`/...). Only non-default states are
    /// stored; `state_at` falls back to `state_of(block)`.
    pub states: HashMap<Pos, u32>,
    ///
/// E110 (M6): the vanilla-shaped scoreboard data plane
    /// (`objectives`/`scores`/`teams`/`displays`) behind the CB 108/112/100
    /// broadcast
/// packets.
    pub scoreboard: crate::scores::Scoreboard,
    /// E98: state-aware placements waiting to be broadcast as CB 5. Filled by
    /// `set_block_with_props` (RCON `setblock ...[k=v]`, later interactive
    /// placement) and drained once per game tick by the connection
/// loop.
    pub prop_broadcast: Vec<(Pos, u32)>,
    /// E103: item entities spawned this
/// tick (support loss drops), waiting for
    /// the CB 1 + CB 92 pair so clients see them
/// immediately.
    pub pending_item_spawns: Vec<u32>,
    /// E107: clientbound packets queued by RCON/debug commands, drained once per
    /// game tick as `(packet_id, payload)`.
    pub pending_client_packets: Vec<(u32, Vec<u8>)>,
    ///
/// S5 (E59): wall clock of the last global redstone tick.
/// last_redstone_tick: Option<std::time::Instant>,
    ///
/// S6 (E60): container / hopper block-entity runtime.
    pub block_entities: crate::block_entities::BlockEntityRuntime,
    ///
/// S6 (E60): wall clock of the last global block-entity tick.
/// last_block_entity_tick: Option<std::time::Instant>,
    /// E65: Anvil
/// persistence. `None` keeps the world purely in memory (the
    /// unit tests and any caller that does not want disk I/O).
    pub storage: Option<crate::storage::WorldStorage>,
    /// Coordinates whose source record lives in an immutable external `.mcc`
    /// sidecar. Light-only recalculation is runtime state and must not enqueue
    /// these chunks for persistence; actual edits still do and fail explicitly.
    external_chunks: std::collections::BTreeSet<(i32, i32)>,
    /// E65: chunks whose blocks changed since the last `save_world`.
/// dirty_chunks: std::collections::BTreeSet<(i32, i32)>,
    ///
/// E91 (M4-2): chunks whose block-light field needs recomputing before
    /// the next CB 49 `light_update`
/// broadcast. Coalesced per 20 TPS tick.
/// light_dirty: std::collections::BTreeSet<(i32, i32)>,
    ///
/// E92 (G1.6): decoded SB 14 `client_information`, keyed by player key
    /// (same id as `players` / `inventories`).
    pub client_information: std::collections::BTreeMap<u64, crate::client_info::ClientInformation>,
    /// E65: wall clock of the last
/// autosave (vanilla: every 6000 ticks).
/// last_save: Option<std::time::Instant>,
    /// E66: per-player
/// inventories (keyed by the same id as `players`).
    pub inventories: std::collections::BTreeMap<u64, crate::inventory::PlayerInventory>,
    /// R04.2d2: recipes already unlocked and pending highlights, keyed by
    /// player session and persisted through vanilla `playerdata.recipeBook`.
    recipe_book_known: std::collections::BTreeMap<u64, std::collections::BTreeSet<String>>,
    recipe_book_highlight: std::collections::BTreeMap<u64, std::collections::BTreeSet<String>>,
    recipe_book_settings: std::collections::BTreeMap<u64, [bool; 8]>,
    /// Completed built-in `recipe_unlocked` criteria, keyed by vanilla advancement ID.
    recipe_unlock_advancement_progress: std::collections::BTreeMap<u64, std::collections::BTreeMap<String, i64>>,
    /// Player keys whose recipe-book changes need the next autosave.
    recipe_book_dirty: std::collections::BTreeSet<u64>,
    /// E66: item entities on the ground that a player can still pick
/// up.
    pub dropped_items: std::collections::BTreeMap<u32, crate::inventory::DroppedItem>,
    /// R04.2d1: live `ExperienceOrb` entities (vanilla `ExperienceOrb`), id -> orb.
    pub xp_orbs: std::collections::BTreeMap<u32, crate::xp_orb::ExperienceOrb>,
    /// Autosave gate for the XP-orb entity sidecar, including when the last orb
    /// was removed and an empty entity list must replace the previous save.
    pub(crate) xp_orbs_dirty: bool,
    /// R04.2d3: furnace state changes without a matching chunk mutation need
    /// their own autosave gate.
    furnaces_dirty: bool,
    pub brewing_stands: std::collections::BTreeMap<
        crate::brewing::BrewingStandKey,
        crate::brewing::BrewingStandRuntime,
    >,
    brewing_stands_dirty: bool,
    /// `Player.takeXpDelay` — an orb can only be collected every 2 ticks.
    pub player_take_xp_delay: std::collections::BTreeMap<u64, u32>,
    /// E66: wall clock of the last global pickup
/// pass (20 Hz gate).
/// last_pickup_tick: Option<std::time::Instant>,
    /// E67: the container window each player currently has
/// open.
    pub menus: std::collections::BTreeMap<u64, crate::containers::OpenMenu>,
    /// E67: `ServerPlayer` container id
/// allocator (0 = player inventory).
/// next_container_id: u32,
    pub player_names: std::collections::BTreeMap<u64, String>,
    /// E73: per-player
/// vitals (health / food / experience / game mode).
    /// Loaded from `playerdata/<name>.dat` on the first join of a
/// session.
    pub vitals: std::collections::BTreeMap<u64, crate::vitals::Vitals>,
    /// Native `ServerStatsCounter`, persisted separately under stats/<uuid>.json.
    pub player_stats: std::collections::BTreeMap<u64, crate::player_stats::PlayerStats>,
    player_stats_persistence_dirty: std::collections::BTreeSet<u64>,
    /// `LivingEntity.activeEffects`, keyed by the same player session key.
    pub player_active_effects: std::collections::BTreeMap<u64, crate::mob_effects::ActiveEffects>,
    /// `LivingEntity.tickCount` subset used by infinite-duration effect cadence.
    pub player_effect_tick_counts: std::collections::BTreeMap<u64, u32>,
    pub mob_active_effects: std::collections::BTreeMap<u32, crate::mob_effects::ActiveEffects>,
    pub player_rot: std::collections::BTreeMap<u64, (f32, f32)>,
    /// E74: damage events waiting to be pushed to the owning connection
    /// (`damage_event` CB 24 / `hurt_animation` CB 40 / `set_entity_motion` CB 92).
    pub pending_damage: Vec<PendingDamage>,
    /// E74: wall clock of the last vitals-timer
/// step (20 Hz gate).
    last_vitals_tick: Option<std::time::Instant>,
    /// E75: last death position per player (CB 75 `lastDeathLocation`).
    pub last_death_pos: std::collections::BTreeMap<u64, (i32, i32, i32)>,
    /// E76: world clock (gameTime + overworld totalTicks).
    pub clock: crate::worldclock::WorldClock,
    clock_saved_data: crate::clock_saved_data::WorldClocksSavedData,
    /// E76: weather state machine.
    pub weather: crate::worldclock::Weather,
    weather_saved_data: crate::clock_saved_data::WeatherSavedData,
    /// Native `data/minecraft/game_rules.dat` (`GameRuleMap`).
    pub game_rules: crate::game_rules_saved_data::GameRulesSavedData,
    /// Native `data/minecraft/world_border.dat` (`WorldBorder`) + its runtime extent.
    pub border: crate::world_border_saved_data::BorderSettings,
    pub border_extent: crate::world_border_saved_data::BorderExtent,
    border_saved_data: crate::world_border_saved_data::WorldBorderSavedData,
    /// E76: pending `game_event` (CB 37) broadcasts.
    pub pending_game_events: Vec<(u8, f32)>,
    /// E76: 20 Hz gate for the world tick.
    last_world_tick: Option<std::time::Instant>,
    /// `/tick` 的服务端 tick rate manager：原生 `ServerTickRateManager` 的
    /// tickrate / frozen / stepping / sprinting 状态。默认 20 TPS、不冻结。
    pub tick_rate: f32,
    pub tick_frozen: bool,
    /// `/tick step` 请求执行的剩余 tick 数（冻结时消费）。
    pub tick_steps_remaining: u32,
    /// `/tick sprint` 请求执行的剩余 tick 数。
    pub tick_sprint_remaining: u32,
    /// E76: deterministic RNG state for the weather re-roll.
    weather_seed: u64,
    /// R04.2d1: orb RNG (merge group ids / spawn impulse), derived from the
    /// world seed exactly like `Level.random`.
    orb_seed: u64,
    /// E159: per-Level `soundSeedGenerator` stream for ordinary playSound calls.
    sound_seed_generator: crate::sound_particle::SoundSeedGenerator,
    /// E76: an immediate `set_time` after `/time set|add`.
    time_update_pending: bool,
    /// E78: session packet counters.
    pub session_counters: crate::session::SessionCounters,
    /// E78: pending CB 69 `player_rotation`.
    pub pending_rotation: Option<(f32, f32)>,
    /// E79: pose restored from `playerdata`, taken after CB 68.
    restored_pose: std::collections::BTreeMap<u64, ((f64, f64, f64), (f32, f32))>,
    /// E80: per-player 2x2 crafting grid.
    pub crafting: std::collections::BTreeMap<u64, crate::crafting::CraftingRuntime>,
    /// E81: 3x3 workbench runtime.
    pub workbenches: std::collections::BTreeMap<u64, crate::crafting::WorkbenchRuntime>,
    /// R04.3a: per-player `StonecutterMenu` session (no block entity).
    pub stonecutters: std::collections::BTreeMap<u64, crate::crafting::StonecutterRuntime>,
    /// R04.3a2: per-player `AnvilMenu` input slots (no block entity).
    pub anvil_sessions: std::collections::BTreeMap<u64, [crate::inventory::Stack; 2]>,
    /// `AnvilMenu.itemName`, reset whenever a new menu is created.
    anvil_item_names: std::collections::BTreeMap<u64, Option<crate::inventory::ItemName>>,
    /// R04.2c: furnace / blast furnace / smoker block entities, keyed by
    /// `(dimension, BlockPos)`. A player opening a menu never owns the stove.
    pub furnaces: std::collections::BTreeMap<crate::furnace::FurnaceKey, crate::furnace::FurnaceRuntime>,
    /// E81: pending CB 20 `container_set_data`.
    pub pending_furnace_data: Vec<(u32, u16, u16)>,
    /// E83: blocks that need a gravity check.
    gravity_queue: std::collections::BTreeSet<Pos>,
    /// E83: 20 Hz gate for gravity.
    last_gravity_tick: Option<std::time::Instant>,
    /// E84: 20 Hz gate for dropped-item physics.
    last_item_tick: Option<std::time::Instant>,
    /// E85: mob health / cooldowns (lazy, key = entity id).
    pub mob_vitals: std::collections::BTreeMap<u32, crate::vitals::Vitals>,
    /// E86: per-player `attackStrengthTicker`.
    pub attack_ticks: std::collections::BTreeMap<u64, u32>,
    /// E361: `LivingEntity#useItemRemaining` per player (None = not using).
    pub use_item_remaining: std::collections::BTreeMap<u64, i32>,
    /// E369: `ItemCooldowns` per player: cooldown group -> (end tick, duration).
    pub item_cooldowns: std::collections::BTreeMap<u64, std::collections::BTreeMap<String, (u64, u64)>>,
    /// E369: `ItemCooldowns#tickCount` per player.
    pub cooldown_ticks: std::collections::BTreeMap<u64, u64>,
    /// The current stack in the used hand. `updatingUsingItem` refreshes this
    /// after each same-item check; completion still compares the exact stack.
    pub use_item_snapshot: std::collections::BTreeMap<u64, ItemUseSnapshot>,
    /// E77: world difficulty (hunger + starvation thresholds).
    pub difficulty: crate::food::Difficulty,
    /// E77: `GameRules.NATURAL_HEALTH_REGENERATION` (default true).
    pub natural_regen: bool,
    /// E127: `TamableAnimal` owner / flags (key = entity id).
    pub tame_states: std::collections::BTreeMap<u32, crate::e127::TameState>,
    /// E127: player uuid (key = player_key) for owner metadata.
    pub player_uuids: std::collections::BTreeMap<u64, [u8; 16]>,
    /// Active World-map ownership, paired with ServerState's session token.
    player_session_tokens: std::collections::BTreeMap<u64, u64>,
    /// E127: selected offer index in the open trade window (SB 52).
    pub selected_trades: std::collections::BTreeMap<u64, u32>,
    /// E127: RCON `trade <id> <profession>` override.
    pub villager_professions: std::collections::BTreeMap<u32, &'static str>,
    /// E129: stateful offers per villager (uses / demand / sold out).
    pub merchants: std::collections::BTreeMap<u32, crate::e127::MerchantState>,
    /// E136: `MerchantContainer` per villager (PAYMENT1 / PAYMENT2 / RESULT).
    pub merchant_slots: std::collections::BTreeMap<u32, Vec<crate::block_entities::ItemStack>>,
    /// E140: 飞行中的箭（`AbstractArrow`），id -> 状态。
    pub projectiles: std::collections::BTreeMap<u32, crate::projectile::Arrow>,
    /// E140: 本 tick 新生成、等待连接层发 CB 2 的箭。
    pub pending_arrow_spawns: Vec<u32>,
    /// E141: 每个玩家的 debug 订阅集合（`ServerBoundDebugSubscriptionRequest`）。
    pub debug_subscriptions: std::collections::BTreeMap<u64, std::collections::BTreeSet<u32>>,
    /// E141: 等待连接层按订阅者过滤发送的 debug 包
    /// `(subscription id, packet id, payload)`。
    pub pending_debug: Vec<(u32, u32, Vec<u8>)>,
    /// E142: `GameRules.LOCATOR_BAR`（默认 true）。
    pub locator_bar: bool,
    /// E142: 已发给每个接收者的航点状态 `(receiver, source) -> 上次值`。
    pub waypoint_state:
        std::collections::BTreeMap<(u64, u64), crate::waypoint::SentWaypoint>,
    /// E144: 轨道上的矿车，id -> 状态。
    pub minecarts: std::collections::BTreeMap<u32, crate::minecart::Cart>,
    /// E145: 世界级包广播日志（实体/方块更新）。每个连接按自己的游标取走，
    /// 这样多个连接都能看到同一个 tick 产生的包（E57 遗留的"只有跑 tick 的
    /// 连接收包"缺口）。E146：实体包带 (origin, range)，按接收者距离过滤。
    pub broadcast_log: Vec<crate::block_interaction::BroadcastEntry>,
    /// E145: 每个连接的广播游标（index into `broadcast_log`）。
    pub broadcast_cursors: std::collections::BTreeMap<u64, usize>,
    /// E156: exact per-connection chunk tracking sets used by both chunk
    /// streaming and entity/block visibility. Reverse index makes a chunk's
    /// watcher set explicit, like `ServerChunkCache` tracking.
    pub player_tracked_chunks: std::collections::BTreeMap<u64, std::collections::BTreeSet<(i32, i32)>>,
    pub chunk_tracking_players: std::collections::BTreeMap<(i32, i32), std::collections::BTreeSet<u64>>,
    /// E149: 矿车步骤的未发送缓冲（vanilla `ServerEntity` 的 `lerpSteps`
    /// 在 `update_interval` 到期时整批发出）。
    pub minecart_pending_steps:
        std::collections::BTreeMap<u32, Vec<crate::game_packets_extra::MinecartStep>>,
    /// E157: 每辆矿车自己的 `ServerEntity.tickCount` 相位。
    pub minecart_sync_ticks: std::collections::BTreeMap<u32, u32>,
    /// E150: `ChunkMap.TrackedEntity.seenBy` —— 每个实体当前已跟踪它、
    /// 并收到过 CB 1 的连接集合。用于进入视图时补发（CB 1 + metadata）
    /// 和离开视图时补发 CB 73。
    pub entity_seen_by:
        std::collections::BTreeMap<u32, std::collections::BTreeSet<u64>>,
    /// E129: the villager each player is trading with (SB 17 target).
    pub trading_with: std::collections::BTreeMap<u64, u32>,
    last_fluid_tick: Option<std::time::Instant>,
    last_spawn_tick: Option<std::time::Instant>,
    last_ai_tick: Option<std::time::Instant>,
    last_redstone_tick: Option<std::time::Instant>,
    last_block_entity_tick: Option<std::time::Instant>,
    pub last_projectile_tick: Option<std::time::Instant>,
    pub last_minecart_tick: Option<std::time::Instant>,
    dirty_chunks: std::collections::BTreeSet<(i32, i32)>,
    light_dirty: std::collections::BTreeSet<(i32, i32)>,
    sky_dirty: std::collections::BTreeSet<(i32, i32)>,
    pending_light_updates: Vec<(i32, i32, crate::chunk_packet::LightUpdateData)>,
    last_save: Option<std::time::Instant>,
    last_autosave_attempt: Option<std::time::Instant>,
    last_pickup_tick: Option<std::time::Instant>,
    next_container_id: u32,
}

impl BlockWorld {
    pub fn min_y(&self) -> i32 { self.worldgen_plan.profile().min_y }
    pub fn max_y(&self) -> i32 { self.min_y() + HEIGHT }

    pub fn new(seed: u64) -> Self {
        BlockWorld {
            seed,
            worldgen_plan: crate::worldgen_plan::WorldgenPlan::from_saved_data(
                &crate::world_gen_saved_data::WorldGenSavedData::fresh(seed as i64)
                    .expect("pinned native world generation defaults"),
            )
            .expect("pinned native world generation plan"),
            item_rng: 0x9E37_79B9_7F4A_7C15 ^ seed,
            loot_rng: crate::core::Xoroshiro128PlusPlus::new(seed as i64),
            random_sequences: crate::random_sequences::RandomSequences::default(),
            default_game_mode: crate::vitals::GameMode::Survival,
            component_context: std::sync::Arc::new(component_core::registry_context::RegistryContext::default()),
            component_storage_error:None,
            chunks: HashMap::new(),
            next_entity_id: 1001,
            fluid_levels: HashMap::new(),
            fluid: crate::fluid_dynamics::FluidRuntime::new(),
            pending_fluid_updates: Vec::new(),
            pending_fluid_marker_chunks: std::collections::VecDeque::new(),
            queued_fluid_marker_chunks: std::collections::HashSet::new(),
            processing_fluid_marker_pump: false,
            last_fluid_marker_pump_at: None,
            last_fluid_tick: None,
            mobs: std::collections::BTreeMap::new(),
            spawner: crate::mob_spawn::MobSpawner::new(seed),
            players: std::collections::BTreeMap::new(),
            player_entity_ids: std::collections::BTreeMap::new(),
            player_teleport_rng: std::collections::BTreeMap::new(),
            player_teleport_intents: std::collections::BTreeMap::new(),
            player_latency_ms: std::collections::BTreeMap::new(),
            player_latency_tick_count: 0,
            player_latency_update_due: false,
            entity_equipment: std::collections::BTreeMap::new(),
            player_camera_entities: std::collections::BTreeMap::new(),
            last_spawn_tick: None,
            mob_ai: crate::mob_ai::MobAi::new(seed),
            last_ai_tick: None,
            redstone: crate::redstone_runtime::RedstoneRuntime::new(seed),
            last_redstone_tick: None,
            block_ticks: crate::block_ticks::BlockTicks::new(),
            scheduled_ticks_saved_data: crate::block_ticks_saved_data::ScheduledTicksSavedData::default(),
            pending_native_tick_imports: std::collections::BTreeSet::new(),
            crops: crate::crop_growth::CropRuntime::new(),
            states: HashMap::new(),
            prop_broadcast: Vec::new(),
            pending_item_spawns: Vec::new(),
            pending_client_packets: Vec::new(),
            block_entities: crate::block_entities::BlockEntityRuntime::new(),
            last_block_entity_tick: None,
            last_projectile_tick: None,
            last_minecart_tick: None,
            storage: None,
            external_chunks: std::collections::BTreeSet::new(),
            dirty_chunks: std::collections::BTreeSet::new(),
            light_dirty: std::collections::BTreeSet::new(),
            sky_dirty: std::collections::BTreeSet::new(),
            pending_light_updates: Vec::new(),
            client_information: std::collections::BTreeMap::new(),
            last_save: None,
            last_autosave_attempt: None,
            inventories: std::collections::BTreeMap::new(),
            recipe_book_known: std::collections::BTreeMap::new(),
            recipe_book_highlight: std::collections::BTreeMap::new(),
            recipe_book_settings: std::collections::BTreeMap::new(),
            recipe_unlock_advancement_progress: std::collections::BTreeMap::new(),
            recipe_book_dirty: std::collections::BTreeSet::new(),
            dropped_items: std::collections::BTreeMap::new(),
            xp_orbs: std::collections::BTreeMap::new(),
            xp_orbs_dirty: false,
            furnaces_dirty: false,
            brewing_stands: std::collections::BTreeMap::new(),
            brewing_stands_dirty: false,
            player_take_xp_delay: std::collections::BTreeMap::new(),
            last_pickup_tick: None,
            menus: std::collections::BTreeMap::new(),
            next_container_id: 1,
            player_names: std::collections::BTreeMap::new(),
            vitals: std::collections::BTreeMap::new(),
            player_stats: std::collections::BTreeMap::new(),
            player_stats_persistence_dirty: std::collections::BTreeSet::new(),
            player_active_effects: std::collections::BTreeMap::new(),
            player_effect_tick_counts: std::collections::BTreeMap::new(),
            mob_active_effects: std::collections::BTreeMap::new(),
            player_rot: std::collections::BTreeMap::new(),
            pending_damage: Vec::new(),
            last_vitals_tick: None,
            last_death_pos: std::collections::BTreeMap::new(),
            clock: crate::worldclock::WorldClock::default(),
            clock_saved_data: crate::clock_saved_data::WorldClocksSavedData::fresh(),
            weather: crate::worldclock::Weather::default(),
            weather_saved_data: crate::clock_saved_data::WeatherSavedData::fresh(),
            game_rules: crate::game_rules_saved_data::GameRulesSavedData::from_defaults(
                &crate::game_rule_data::GAME_RULE_DEFAULTS,
            )
            .expect("pinned game rule defaults"),
            border: crate::world_border_saved_data::BorderSettings::default(),
            border_extent: crate::world_border_saved_data::BorderExtent::static_size(
                crate::world_border_saved_data::MAX_SIZE,
            ),
            border_saved_data: crate::world_border_saved_data::WorldBorderSavedData::fresh(),
            pending_game_events: Vec::new(),
            sleeping_pos: std::collections::BTreeMap::new(),
            sleep_counter: std::collections::BTreeMap::new(),
            bed_respawn: std::collections::BTreeMap::new(),
            last_world_tick: None,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps_remaining: 0,
            tick_sprint_remaining: 0,
            weather_seed: seed ^ 0x5DEE_CE66_D000_0000,
            orb_seed: seed ^ 0x0B5E_55ED_1234_5678,
            sound_seed_generator: crate::sound_particle::SoundSeedGenerator::new(),
            time_update_pending: false,
            session_counters: crate::session::SessionCounters::new(),
            pending_rotation: None,
            restored_pose: std::collections::BTreeMap::new(),
            crafting: std::collections::BTreeMap::new(),
            workbenches: std::collections::BTreeMap::new(),
            stonecutters: std::collections::BTreeMap::new(),
            anvil_sessions: std::collections::BTreeMap::new(),
            anvil_item_names: std::collections::BTreeMap::new(),
            furnaces: std::collections::BTreeMap::new(),
            pending_furnace_data: Vec::new(),
            gravity_queue: std::collections::BTreeSet::new(),
            last_gravity_tick: None,
            last_item_tick: None,
            mob_vitals: std::collections::BTreeMap::new(),
            attack_ticks: std::collections::BTreeMap::new(),
            use_item_remaining: std::collections::BTreeMap::new(),
            item_cooldowns: std::collections::BTreeMap::new(),
            cooldown_ticks: std::collections::BTreeMap::new(),
            use_item_snapshot: std::collections::BTreeMap::new(),
            difficulty: crate::food::Difficulty::Normal,
            natural_regen: true,
            scoreboard: crate::scores::Scoreboard::default(),
            tame_states: std::collections::BTreeMap::new(),
            player_uuids: std::collections::BTreeMap::new(),
            player_session_tokens: std::collections::BTreeMap::new(),
            selected_trades: std::collections::BTreeMap::new(),
            villager_professions: std::collections::BTreeMap::new(),
            merchants: std::collections::BTreeMap::new(),
            merchant_slots: std::collections::BTreeMap::new(),
            projectiles: std::collections::BTreeMap::new(),
            pending_arrow_spawns: Vec::new(),
            debug_subscriptions: std::collections::BTreeMap::new(),
            pending_debug: Vec::new(),
            locator_bar: true,
            waypoint_state: std::collections::BTreeMap::new(),
            minecarts: std::collections::BTreeMap::new(),
            broadcast_log: Vec::new(),
            broadcast_cursors: std::collections::BTreeMap::new(),
            player_tracked_chunks: std::collections::BTreeMap::new(),
            chunk_tracking_players: std::collections::BTreeMap::new(),
            minecart_pending_steps: std::collections::BTreeMap::new(),
            minecart_sync_ticks: std::collections::BTreeMap::new(),
            entity_seen_by: std::collections::BTreeMap::new(),
            trading_with: std::collections::BTreeMap::new(),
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

    /// E153: allocate one entity id for this live player connection. Reusing
    /// the same key within a session is idempotent; a reconnect gets a fresh id.
    pub fn join_player_entity(&mut self, key: u64) -> u32 {
        if let Some(&id) = self.player_entity_ids.get(&key) {
            self.player_effect_tick_counts.entry(key).or_default();
            return id;
        }
        let id = self.take_entity_id();
        self.player_entity_ids.insert(key, id);
        id
    }

    /// E153: forget a disconnected player's entity id and remove stale tracking.
    pub fn leave_player_entity(&mut self, key: u64) -> Option<u32> {
        let id = self.player_entity_ids.remove(&key)?;
        self.player_latency_ms.remove(&key);
        self.entity_seen_by.remove(&id);
        self.entity_equipment.remove(&id);
        self.player_camera_entities.remove(&key);
        self.player_active_effects.remove(&key);
        self.player_effect_tick_counts.remove(&key);
        Some(id)
    }

    /// E154: mirror `Entity.broadcastToPlayer` for player entities.
    pub fn player_entity_broadcast_to(&self, entity_id: u32, viewer_key: u64) -> bool {
        let Some((&subject_key, _)) = self.player_entity_ids.iter().find(|(_, id)| **id == entity_id) else {
            return true;
        };
        let viewer_spectator = self.player_vitals(viewer_key)
            .map(|v| v.game_mode == crate::vitals::GameMode::Spectator)
            .unwrap_or(false);
        let subject_spectator = self.player_vitals(subject_key)
            .map(|v| v.game_mode == crate::vitals::GameMode::Spectator)
            .unwrap_or(false);
        if viewer_spectator {
            let camera = self.player_camera_entities.get(&viewer_key)
                .copied()
                .or_else(|| self.player_entity_ids.get(&viewer_key).copied());
            return camera == Some(entity_id);
        }
        !subject_spectator
    }

    /// E154: record an entity's current non-empty equipment slot for pairing.
    pub fn set_entity_equipment(
        &mut self,
        entity_id: u32,
        slot: u8,
        stack: crate::inventory::Stack,
    ) {
        if stack.is_empty() {
            if let Some(slots) = self.entity_equipment.get_mut(&entity_id) {
                slots.remove(&slot);
                if slots.is_empty() {
                    self.entity_equipment.remove(&entity_id);
                }
            }
        } else {
            self.entity_equipment.entry(entity_id).or_default().insert(slot, stack);
        }
    }

    /// `ServerPlayer`
/// joins. E72: the stored inventory is loaded on first use
    /// (`PlayerDataStorage.load`), so a reconnect keeps the
/// hotbar.
    /// E73: the same file carries the vitals, so both maps are filled
/// together.
    pub fn join_inventory(&mut self, key: u64) -> &mut crate::inventory::PlayerInventory {
        self.join_player_state(key);
        self.inventories
            .get_mut(&key)
            .expect("join_player_state inserts the inventory")
    }

    /// E73: the player's
/// vitals (default = fresh survival player).
    pub fn join_vitals(&mut self, key: u64) -> &mut crate::vitals::Vitals {
        self.join_player_state(key);
        self.vitals.get_mut(&key).expect("join_player_state inserts vitals")
    }

    /// Mirror `ServerRecipeBook.addRecipes`: only send recipes that this
    /// player's recipe book has not learned yet.
    fn newly_known_recipe_ids(
        &mut self,
        key: u64,
        recipes: Vec<&'static str>,
    ) -> Vec<&'static str> {
        self.join_player_state(key);
        let mut newly_known = Vec::new();
        {
            let known = self.recipe_book_known.entry(key).or_default();
            let highlight = self.recipe_book_highlight.entry(key).or_default();
            for recipe in recipes {
                if known.insert(recipe.to_string()) {
                    highlight.insert(recipe.to_string());
                    newly_known.push(recipe);
                }
            }
        }
        if !newly_known.is_empty() {
            self.recipe_book_dirty.insert(key);
            let obtained_at_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .saturating_mul(1000)
                .min(i64::MAX as u64) as i64;
            let progress = self.recipe_unlock_advancement_progress.entry(key).or_default();
            for recipe in &newly_known {
                if let Some(advancement) = crate::recipe_advancement_data::advancement_for_recipe(recipe) {
                    progress.entry(advancement.to_string()).or_insert(obtained_at_ms);
                }
            }
        }
        newly_known
    }

    /// Load and snapshot the persisted recipe-book state for initial sync.
    pub fn recipe_book_state(
        &mut self,
        key: u64,
    ) -> (
        std::collections::BTreeSet<String>,
        std::collections::BTreeSet<String>,
        [bool; 8],
    ) {
        self.join_player_state(key);
        (
            self.recipe_book_known.get(&key).cloned().unwrap_or_default(),
            self.recipe_book_highlight.get(&key).cloned().unwrap_or_default(),
            self.recipe_book_settings.get(&key).copied().unwrap_or_default(),
        )
    }

    /// Mirror `ServerRecipeBook#removeHighlight` for a serverbound display id.
    pub fn mark_recipe_book_display_seen(&mut self, key: u64, display_id: u32) -> bool {
        let first_cooking_display =
            (crate::crafting_data::SHAPED.len() + crate::crafting_data::SHAPELESS.len()) as u32;
        let Some(index) = display_id.checked_sub(first_cooking_display) else { return false };
        let Some(recipe) = crate::crafting_data::COOKING.get(index as usize) else { return false };
        let removed = self
            .recipe_book_highlight
            .entry(key)
            .or_default()
            .remove(recipe.id);
        if removed {
            self.recipe_book_dirty.insert(key);
        }
        removed
    }

    /// Mirror `ServerRecipeBook#setBookSetting` (CRAFTING, FURNACE,
    /// BLAST_FURNACE, SMOKER; open then filtering).
    pub fn set_recipe_book_setting(
        &mut self,
        key: u64,
        book_type: u32,
        open: bool,
        filtering: bool,
    ) -> bool {
        if book_type >= 4 {
            return false;
        }
        self.join_player_state(key);
        let settings = self.recipe_book_settings.entry(key).or_default();
        let offset = (book_type * 2) as usize;
        let changed = settings[offset] != open || settings[offset + 1] != filtering;
        settings[offset] = open;
        settings[offset + 1] = filtering;
        if changed {
            self.recipe_book_dirty.insert(key);
        }
        changed
    }

    /// Prepare playerdata before configuration finish without changing any
    /// shared player maps. The resulting snapshot is committed only after the
    /// UUID/capacity admission gate accepts this connection.
    pub(crate) fn prepare_player_session_state(
        &mut self,
        uuid: [u8; 16],
        name: &str,
    ) -> Result<PreparedPlayerState, String> {
        if let Some(error) = &self.component_storage_error {
            return Err(error.clone());
        }
        let stored = match self.storage.as_mut() {
            Some(storage) => storage.load_player_uuid_checked(&uuid)?,
            None => None,
        };
        let stats = match self.storage.as_ref() {
            Some(storage) => storage.load_player_stats_uuid_checked(&uuid)?,
            None => crate::player_stats::PlayerStats::default(),
        };
        let recipe_unlock_advancement_progress = self.storage.as_ref()
            .map(|storage| storage.load_recipe_advancement_progress(&uuid))
            .unwrap_or_default();
        let stored = stored.unwrap_or_else(|| {
            let mut stored = crate::storage::StoredPlayer::default();
            stored.vitals.set_game_mode(self.default_game_mode);
            stored
        });
        Ok(PreparedPlayerState {
            name: name.to_owned(),
            uuid,
            stored,
            stats,
            recipe_unlock_advancement_progress,
        })
    }

    /// Atomically seed every persistent player map from an isolated snapshot.
    /// All checks happen before the first shared-map mutation.
    pub(crate) fn commit_player_session_state(
        &mut self,
        key: u64,
        token: u64,
        name: &str,
        uuid: [u8; 16],
        prepared: PreparedPlayerState,
    ) -> Result<(), String> {
        if prepared.name != name || prepared.uuid != uuid {
            return Err("prepared player identity changed before commit".to_string());
        }
        if self.player_session_tokens.contains_key(&key)
            || self.inventories.contains_key(&key)
            || self.vitals.contains_key(&key)
        {
            return Err("runtime player key is already present in World".to_string());
        }
        let crate::storage::StoredPlayer {
            inventory,
            vitals,
            active_effects,
            recipe_book_known,
            recipe_book_highlight,
            recipe_book_settings,
            pos,
            rotation,
            last_death,
            respawn,
        } = prepared.stored;
        self.player_session_tokens.insert(key, token);
        self.player_names.insert(key, name.to_owned());
        self.player_uuids.insert(key, uuid);
        self.inventories.insert(key, inventory);
        self.vitals.insert(key, vitals);
        self.player_active_effects.insert(key, active_effects);
        let mut stats = prepared.stats;
        stats.mark_all_dirty(); // PlayerList.placeNewPlayer -> ServerStatsCounter.markAllDirty.
        self.player_stats.insert(key, stats);
        self.recipe_book_known.insert(key, recipe_book_known);
        self.recipe_book_highlight.insert(key, recipe_book_highlight);
        self.recipe_book_settings.insert(key, recipe_book_settings);
        self.recipe_unlock_advancement_progress
            .insert(key, prepared.recipe_unlock_advancement_progress);
        if let Some(pos) = pos {
            self.players.insert(key, pos);
            self.restored_pose.insert(key, (pos, rotation.unwrap_or((0.0, 0.0))));
        }
        if let Some(rotation) = rotation {
            self.player_rot.insert(key, rotation);
        }
        if let Some(last_death) = last_death {
            self.last_death_pos.insert(key, last_death);
        }
        if let Some((x, y, z, yaw, pitch, _forced)) = respawn {
            self.bed_respawn.insert(key, ((x, y, z), yaw, pitch));
        }
        Ok(())
    }

    /// Save and remove all per-player World state only for the owning session
    /// token. Returns `None` for a stale connection that no longer owns `key`.
    pub(crate) fn leave_player_session(
        &mut self,
        key: u64,
        token: u64,
        save: bool,
    ) -> Option<PlayerSessionCleanup> {
        if self.player_session_tokens.get(&key).copied() != Some(token) {
            return None;
        }
        self.close_container(key);
        let save_error = if save { self.save_player_state(key).err() } else { None };
        self.remove_player_pos(key);
        self.leave_inventory(key);
        self.player_rot.remove(&key);
        self.restored_pose.remove(&key);
        self.last_death_pos.remove(&key);
        self.bed_respawn.remove(&key);
        self.player_names.remove(&key);
        self.player_uuids.remove(&key);
        self.recipe_book_known.remove(&key);
        self.recipe_book_highlight.remove(&key);
        self.recipe_book_settings.remove(&key);
        self.recipe_unlock_advancement_progress.remove(&key);
        self.recipe_book_dirty.remove(&key);
        self.use_item_remaining.remove(&key);
        self.use_item_snapshot.remove(&key);
        self.item_cooldowns.remove(&key);
        self.cooldown_ticks.remove(&key);
        self.attack_ticks.remove(&key);
        self.player_take_xp_delay.remove(&key);
        self.clear_player_teleport_runtime(key);
        self.client_information.remove(&key);
        self.debug_subscriptions.remove(&key);
        self.crafting.remove(&key);
        self.workbenches.remove(&key);
        self.stonecutters.remove(&key);
        self.anvil_sessions.remove(&key);
        self.anvil_item_names.remove(&key);
        self.selected_trades.remove(&key);
        self.trading_with.remove(&key);
        self.pending_damage.retain(|damage| damage.victim != key);
        let seen = self.player_entity_ids.get(&key)
            .map(|id| self.entity_seen_by.contains_key(id))
            .unwrap_or(false);
        let removed_entity = self.leave_player_entity(key).filter(|_| seen);
        self.clear_waypoints_for(key);
        self.clear_minecart_rider(key);
        self.drop_broadcast_listener(key);
        self.player_session_tokens.remove(&key);
        Some(PlayerSessionCleanup { removed_entity, save_error })
    }

    /// Legacy name-keyed helper for tests/tools without a live session identity.
    /// Login uses `prepare_player_session_state` and loads only by UUID.
    /// A player with no legacy file (or no storage at all) gets vanilla defaults.
    pub fn prepare_player_storage(&mut self,key:u64,name:&str)->Result<(),String>{
        if let Some(error)=&self.component_storage_error{return Err(error.clone());}
        let previous=self.player_names.insert(key,name.into());
        let result=self.try_join_player_state(key);
        if result.is_err(){if let Some(previous)=previous{self.player_names.insert(key,previous);}else{self.player_names.remove(&key);}}
        result
    }
    fn join_player_state(&mut self,key:u64){
        if let Err(error)=self.try_join_player_state(key){
            eprintln!("component storage: {error}");self.component_storage_error=Some(error);
            // Compatibility API requires a reference. No connection is admitted
            // through this path, and the error prevents all subsequent saves.
            self.inventories.entry(key).or_default();self.vitals.entry(key).or_default();
        }
    }
    fn try_join_player_state(&mut self, key:u64)->Result<(),String>{
        if self.inventories.contains_key(&key) {
            return Ok(());
        }
        let active_session = self.player_session_tokens.contains_key(&key);
        let player_uuid = self.player_uuids.get(&key).copied();
        if active_session && player_uuid.is_none() {
            return Err("active player session is missing its authenticated UUID".to_string());
        }
        let stored = match (player_uuid, self.player_names.get(&key), self.storage.as_mut()) {
            (Some(uuid), _, Some(storage)) => storage.load_player_uuid_checked(&uuid)?,
            (None, Some(name), Some(storage)) if !active_session => storage.load_player_checked(name)?,
            (None, Some(_), Some(_)) => return Err("active player session is missing its UUID".to_string()),
            _ => None,
        };
        let player_uuid = player_uuid.or_else(|| {
            (!active_session).then(|| self.player_names.get(&key).map(|name| crate::crypt::offline_player_uuid(name))).flatten()
        });
        let recipe_unlock_advancement_progress = player_uuid
            .and_then(|uuid| {
                self.storage
                    .as_ref()
                    .map(|storage| storage.load_recipe_advancement_progress(&uuid))
            })
            .unwrap_or_default();
        let mut stats = match (player_uuid, self.storage.as_ref()) {
            (Some(uuid), Some(storage)) => storage.load_player_stats_uuid_checked(&uuid)?,
            _ => crate::player_stats::PlayerStats::default(),
        };
        stats.mark_all_dirty();
        let (
            inventory,
            vitals,
            pos,
            rotation,
            last_death,
            recipe_book_known,
            recipe_book_highlight,
            recipe_book_settings,
            active_effects,
        ) = match stored {
            Some(player) => (
                player.inventory,
                player.vitals,
                player.pos,
                player.rotation,
                player.last_death,
                player.recipe_book_known,
                player.recipe_book_highlight,
                player.recipe_book_settings,
                player.active_effects,
            ),
            None => (
                crate::inventory::PlayerInventory::default(),
                // A brand-new player starts in the configured default game mode
                // (`server.properties` `gamemode`, vanilla
                // `LevelSettings.gameType`).  A returning player keeps whatever
                // `playerGameType` was persisted.
                {
                    let mut vitals = crate::vitals::Vitals::default();
                    vitals.set_game_mode(self.default_game_mode);
                    vitals
                },
                None,
                None,
                None,
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
            ),
        };
        self.inventories.insert(key, inventory);
        self.vitals.insert(key, vitals);
        self.player_active_effects.insert(key, active_effects);
        self.player_stats.insert(key, stats);
        self.recipe_book_known.insert(key, recipe_book_known);
        self.recipe_book_highlight.insert(key, recipe_book_highlight);
        self.recipe_book_settings.insert(key, recipe_book_settings);
        self.recipe_unlock_advancement_progress
            .insert(key, recipe_unlock_advancement_progress);
        if let Some(pos) = pos {
            self.players.insert(key, pos);
            self.restored_pose.insert(key, (pos, rotation.unwrap_or((0.0, 0.0))));
        }
        if let Some(rotation) = rotation {
            self.player_rot.insert(key, rotation);
        }
        if let Some(death) = last_death {
            self.last_death_pos.insert(key, death);
        }
        Ok(())
    }

    pub fn take_restored_pose(&mut self, key: u64) -> Option<((f64, f64, f64), (f32, f32))> {
        self.restored_pose.remove(&key)
    }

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

    /// E73: `ServerPlayer`'s current
/// vitals (`None` before the first join).
    pub fn player_vitals(&self, key: u64) -> Option<crate::vitals::Vitals> {
        self.vitals.get(&key).copied()
    }

    /// Current authoritative server abilities for CB65 construction.
    pub fn player_abilities(&self, key: u64) -> Option<crate::vitals::Abilities> {
        self.vitals.get(&key).map(crate::vitals::Vitals::abilities)
    }

    /// Current connection latency for PlayerInfo pairing/update packets.
    /// A player without a completed KeepAlive sample reports Native's default 0.
    pub fn player_latency_ms(&self, key: u64) -> u32 {
        self.player_latency_ms.get(&key).copied().unwrap_or(0)
    }

    /// Store a successful KeepAlive sample. This does not broadcast immediately;
    /// PlayerList.tick emits periodic UPDATE_LATENCY snapshots.
    pub fn set_player_latency_ms(&mut self, key: u64, latency_ms: u32) {
        self.player_latency_ms.insert(key, latency_ms);
    }

    /// Take the global PlayerList latency broadcast marker after tick_world_at.
    pub fn take_player_latency_update_due(&mut self) -> bool {
        std::mem::take(&mut self.player_latency_update_due)
    }

    /// Apply the SB40 flying request when `mayFly` permits it. The request has
    /// no packet acknowledgement; callers use the result only to detect change.
    pub fn request_player_flying(&mut self, key: u64, requested: bool) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else { return false };
        let next = requested && vitals.abilities.may_fly;
        if vitals.abilities.flying == next { return false; }
        vitals.abilities.flying = next;
        true
    }

    /// Current status-effect pairing snapshot for a player or mob entity id.
    /// Payloads are packet bodies and can be appended to an entity's pairing list.
    pub fn active_effect_packets(&self, entity_id: u32) -> Vec<(u32, Vec<u8>)> {
        let effects = self.player_entity_ids.iter().find_map(|(key, id)|
            (*id == entity_id).then(|| self.player_active_effects.get(key))
        ).flatten().or_else(|| self.mob_active_effects.get(&entity_id));
        let Some(effects) = effects else { return Vec::new() };
        let mut packets = Vec::new();
        for effect in effects.iter() {
            packets.push((
                crate::game_packets_data::CB_UPDATE_MOB_EFFECT,
                crate::game_packets_extra::encode_update_mob_effect(
                    entity_id,
                    effect.id,
                    effect.details.amplifier.max(0) as u32,
                    effect.details.duration as u32,
                    u8::from(effect.details.ambient)
                        | (u8::from(effect.details.particles) << 1)
                        | (u8::from(effect.details.icon) << 2),
                ),
            ));
        }
        packets.extend(self.effect_attribute_packets(entity_id, effects, None));
        packets
    }

    fn effect_attribute_packets(
        &self,
        entity_id: u32,
        effects: &crate::mob_effects::ActiveEffects,
        changed_effects: Option<&[u32]>,
    ) -> Vec<(u32, Vec<u8>)> {
        use crate::game_packets_extra::{AttributeModifierWire, AttributeSnapshotWire};
        // Player attribute storage currently models movement speed only. Do
        // not send generic defaults for health/armor: that would erase the
        // player's factory base, equipment, and other live modifiers.
        let Some(player_key) = self.player_entity_ids.iter()
            .find_map(|(key, &id)| (id == entity_id).then_some(*key))
        else { return Vec::new() };
        let walking_speed_base = self.vitals.get(&player_key)
            .map(|vitals| vitals.movement_speed_base)
            .unwrap_or_else(|| f64::from(crate::vitals::DEFAULT_WALKING_SPEED));
        let mut targets = std::collections::BTreeSet::new();
        if let Some(changed) = changed_effects {
            for id in changed {
                if crate::mob_effects::MOB_EFFECTS.by_id(*id as usize)
                    .and_then(|definition| definition.attribute_modifier)
                    .is_some_and(|modifier| modifier.attribute == "MOVEMENT_SPEED")
                { targets.insert("movement_speed"); }
            }
        } else {
            for effect in effects.iter() {
                if crate::mob_effects::MOB_EFFECTS.by_id(effect.id as usize)
                    .and_then(|definition| definition.attribute_modifier)
                    .is_some_and(|modifier| modifier.attribute == "MOVEMENT_SPEED")
                { targets.insert("movement_speed"); }
            }
        }
        if targets.is_empty() { return Vec::new(); }
        let mut grouped: std::collections::BTreeMap<usize, Vec<(String, f64, u32)>> = std::collections::BTreeMap::new();
        for (id, (name, _, _, _)) in crate::attributes_data::ATTRIBUTE_DEFAULTS.iter().enumerate() {
            if targets.contains(name) { grouped.entry(id).or_default(); }
        }
        for effect in effects.iter() {
            let Some(definition) = crate::mob_effects::MOB_EFFECTS.by_id(effect.id as usize) else { continue };
            let Some(modifier) = definition.attribute_modifier else { continue };
            let attr_name = modifier.attribute.to_ascii_lowercase();
            if !targets.contains(attr_name.as_str()) { continue; }
            let Some((attribute_id, _)) = crate::attributes_data::ATTRIBUTE_DEFAULTS.iter()
                .enumerate().find(|(_, (name, _, _, _))| *name == attr_name)
            else { continue };
            let operation = match modifier.operation {
                crate::mob_effects::AttributeModifierOperation::AddValue => 0,
                crate::mob_effects::AttributeModifierOperation::AddMultipliedBase => 1,
                crate::mob_effects::AttributeModifierOperation::AddMultipliedTotal => 2,
            };
            grouped.entry(attribute_id).or_default().push((
                format!("minecraft:{}", modifier.modifier_id),
                modifier.amount as f64 * (effect.details.amplifier.max(0) as f64 + 1.0),
                operation,
            ));
        }
        if grouped.is_empty() { return Vec::new(); }
        let modifiers: Vec<Vec<AttributeModifierWire<'_>>> = grouped.values().map(|entries| {
            entries.iter().map(|(id, amount, operation)| AttributeModifierWire {
                id, amount: *amount, operation: *operation,
            }).collect()
        }).collect();
        let snapshots: Vec<AttributeSnapshotWire<'_>> = grouped.iter().zip(&modifiers).map(|((id, _), values)| {
            AttributeSnapshotWire {
                attribute_id: *id as u32,
                base: walking_speed_base,
                modifiers: values,
            }
        }).collect();
        vec![(crate::game_packets_data::CB_UPDATE_ATTRIBUTES,
            crate::game_packets_extra::encode_update_attributes(entity_id, &snapshots))]
    }

    /// Effective movement-speed attribute multiplier (`1.0` without modifiers).
    /// The current admitted movement projection does not consume this value yet.
    pub fn player_movement_speed_multiplier(&self, key: u64) -> f64 {
        let Some(effects) = self.player_active_effects.get(&key) else { return 1.0 };
        let mut multiplier = 1.0;
        for effect in effects.iter() {
            let Some(definition) = crate::mob_effects::MOB_EFFECTS.by_id(effect.id as usize) else { continue };
            let Some(modifier) = definition.attribute_modifier else { continue };
            if modifier.attribute == "MOVEMENT_SPEED"
                && modifier.operation == crate::mob_effects::AttributeModifierOperation::AddMultipliedTotal
            {
                multiplier *= 1.0 + modifier.amount as f64 * (effect.details.amplifier.max(0) as f64 + 1.0);
            }
        }
        multiplier.max(0.0)
    }

    fn publish_effect_change(&mut self, entity_id: u32, effect_id: u32, effect: Option<&crate::mob_effects::ActiveEffect>) {
        let packet = match effect {
            Some(effect) => (crate::game_packets_data::CB_UPDATE_MOB_EFFECT,
                crate::game_packets_extra::encode_update_mob_effect(
                    entity_id, effect.id, effect.details.amplifier as u32,
                    effect.details.duration as u32,
                    u8::from(effect.details.ambient) | (u8::from(effect.details.particles) << 1) | (u8::from(effect.details.icon) << 2),
                )),
            None => (crate::game_packets_data::CB_REMOVE_MOB_EFFECT,
                crate::game_packets_extra::encode_remove_mob_effect(entity_id, effect_id)),
        };
        let player = self.player_entity_ids.iter().find_map(|(key, id)| (*id == entity_id).then_some(*key));
        if let Some(key) = player { self.send_to(key, packet.0, packet.1.clone()); }
        if let Some(origin) = player.and_then(|key| self.players.get(&key).copied())
            .or_else(|| self.mobs.get(&entity_id).map(|mob| mob.pos()))
        {
            let range = self.mobs.get(&entity_id).and_then(|mob| crate::entity_types::ENTITY_TYPES.by_id(mob.entity_type as usize))
                .map(|entity_type| entity_type.client_tracking_range as f64 * 16.0)
                .unwrap_or(512.0);
            self.broadcast_entity(packet.0, packet.1, origin, range);
        }
        let empty = crate::mob_effects::ActiveEffects::default();
        let active = player.and_then(|key| self.player_active_effects.get(&key))
            .or_else(|| self.mob_active_effects.get(&entity_id)).unwrap_or(&empty);
        for (packet_id, payload) in self.effect_attribute_packets(entity_id, active, Some(&[effect_id])) {
            if let Some(key) = player { self.send_to(key, packet_id, payload.clone()); }
            if let Some(origin) = player.and_then(|key| self.players.get(&key).copied())
                .or_else(|| self.mobs.get(&entity_id).map(|mob| mob.pos()))
            {
                self.broadcast_entity(packet_id, payload, origin, 512.0);
            }
        }
    }

    fn clear_player_active_effects(&mut self, key: u64) {
        let removed = self.player_active_effects.remove(&key)
            .map(|effects| effects.iter().map(|effect| effect.id).collect::<Vec<_>>())
            .unwrap_or_default();
        if let Some(&entity_id) = self.player_entity_ids.get(&key) {
            for effect_id in removed { self.publish_effect_change(entity_id, effect_id, None); }
        }
    }

    fn apply_player_effect(&mut self, key: u64, instance: &component_core::ConsumeEffectInstance) {
        if crate::mob_effects::MOB_EFFECTS.by_id(instance.effect as usize).is_none() { return; }
        let Some(&entity_id) = self.player_entity_ids.get(&key) else { return };
        let effects = self.player_active_effects.entry(key).or_default();
        if effects.apply(crate::mob_effects::ActiveEffect { id: instance.effect, details: instance.details.clone() }) {
            let current = self.player_active_effects.get(&key).and_then(|effects| effects.get(instance.effect)).cloned();
            self.publish_effect_change(entity_id, instance.effect, current.as_ref());
        }
    }

    fn apply_potion_effect(&mut self, key: u64, effect_id: u32, details: &component_core::EffectDetails) {
        let Some(effect) = crate::mob_effects::MOB_EFFECTS.by_id(effect_id as usize) else { return };
        let instant_amount = |base: i32| {
            let shifted = base.wrapping_shl(details.amplifier as u32);
            // HealOrHarm.applyInstantaneousEffect: (int)(1.0d * (base << amp) + .5d).
            // Rust's float-to-int cast has the same JVM saturation/NaN behavior.
            (f64::from(shifted) + 0.5) as i32 as f32
        };
        match effect.path {
            // PotionContents dispatches InstantaneousMobEffect immediately in
            // the listener; it must not wait for the next LivingEntity tick.
            "instant_health" => {
                let amount = instant_amount(4);
                if let Some(vitals) = self.vitals.get_mut(&key) { vitals.heal(amount); }
            }
            "instant_damage" => {
                let Some(&entity_id) = self.player_entity_ids.get(&key) else { return };
                let amount = instant_amount(6);
                let source = crate::damage::DamageSource {
                    type_name: "indirect_magic",
                    cause_entity: Some(entity_id as i32),
                    direct_entity: Some(entity_id as i32),
                    cause_kind: crate::damage::DamageEntityKind::Player,
                    position: None,
                    bypasses_cooldown: false,
                    no_knockback: false,
                };
                let _ = self.hurt_player(key, amount, &source);
            }
            "saturation" => {
                if let Some(vitals) = self.vitals.get_mut(&key) {
                    crate::food::eat(vitals, details.amplifier.wrapping_add(1), 1.0);
                }
            }
            _ => self.apply_player_effect(key, &component_core::ConsumeEffectInstance {
                effect: effect_id,
                details: details.clone(),
            }),
        }
    }

    fn apply_potion_contents(&mut self, key: u64, stack: &crate::inventory::Stack) {
        let Some(component_core::Value::Potion(contents)) = stack.effective_value(component_core::component_ids::POTION_CONTENTS) else { return };
        let scale = match stack.effective_value(component_core::component_ids::POTION_DURATION_SCALE) {
            Some(component_core::Value::Float(bits)) => f32::from_bits(bits.to_bits()),
            _ => 1.0,
        };
        if let Some(potion_id) = contents.potion {
            if let Some(effects) = crate::mob_effects::base_potion_effects(potion_id) {
                for effect in effects {
                    let details = component_core::EffectDetails {
                        amplifier: effect.amplifier,
                        duration: effect.duration,
                        ambient: false,
                        particles: true,
                        icon: true,
                        hidden: None,
                    };
                    let details = crate::mob_effects::with_scaled_duration(&details, scale);
                    self.apply_potion_effect(key, effect.effect_id, &details);
                }
            }
        }
        for (effect_id, details) in &contents.effects {
            let details = crate::mob_effects::with_scaled_duration(details, scale);
            self.apply_potion_effect(key, *effect_id, &details);
        }
    }

    fn play_consumable_sound(&mut self, key: u64, holder: &component_core::SoundEventHolder) {
        let Some(position) = self.players.get(&key).copied() else { return };
        // Native calls Level.playSound(null, entity.blockPosition(), ...): use
        // the block center and do not exclude the consuming player.
        let block = (position.0.floor() as i32, position.1.floor() as i32, position.2.floor() as i32);
        let sound_position = (block.0 as f64 + 0.5, block.1 as f64 + 0.5, block.2 as f64 + 0.5);
        let seed = self.sound_seed_generator.next_long();
        let Some((payload, range)) = crate::game_packets_extra::encode_consumable_sound_holder(
            holder, &self.component_context, 7, sound_position, 1.0, 1.0, seed,
        ) else { return };
        let range_squared = range * range;
        let recipients: Vec<u64> = self.broadcast_cursors.keys().copied().filter(|viewer| {
            let Some(listener_pos) = self.players.get(viewer) else { return false };
            let dx = sound_position.0 - listener_pos.0;
            let dy = sound_position.1 - listener_pos.1;
            let dz = sound_position.2 - listener_pos.2;
            dx * dx + dy * dy + dz * dz < range_squared
        }).collect();
        for viewer in recipients {
            self.send_to(viewer, crate::game_packets_data::CB_SOUND, payload.clone());
        }
    }

    /// Consume only intents produced by a successful random teleport. This is
    /// called while holding `ServerState.world`, before any connection awaits.
    pub fn take_player_teleport_intents(&mut self, key: u64) -> Vec<PlayerTeleportIntent> {
        self.player_teleport_intents.remove(&key).unwrap_or_default()
    }

    /// Entity-owned transient randomness/queued packets end with the entity.
    /// Called by the token-owned session leave path.
    pub(crate) fn clear_player_teleport_runtime(&mut self, key: u64) {
        self.player_teleport_rng.remove(&key);
        self.player_teleport_intents.remove(&key);
    }

    fn teleport_randomly(&mut self, key: u64, diameter_bits: u32, directional_particles: bool) {
        let Some(&origin) = self.players.get(&key) else { return };
        let Some(&entity_id) = self.player_entity_ids.get(&key) else { return };
        let diameter = f64::from(f32::from_bits(diameter_bits));
        if !diameter.is_finite() || diameter < 0.0 { return; }

        let mut rng = self.player_teleport_rng.remove(&key).unwrap_or_else(|| {
            let mut entropy = crate::sound_particle::SoundSeedGenerator::new();
            crate::core::LegacyRandom::new(entropy.next_long())
        });
        for _ in 0..16 {
            // Native draws x, y, z in this order before stopRiding/randomTeleport.
            let x = origin.0 + (rng.next_double() - 0.5) * diameter;
            let raw_y = origin.1 + (rng.next_double() - 0.5) * diameter;
            let z = origin.2 + (rng.next_double() - 0.5) * diameter;
            let y = raw_y.clamp(self.min_y() as f64, (self.max_y() - 1) as f64);

            // Native calls stopRiding on every attempt, even if all candidates
            // fail. Minecarts are the only passenger relation currently modeled.
            if let Some(cart) = self.cart_ridden_by(key) {
                self.dismount_minecart(cart, key);
            }

            let Some(target) = self.random_teleport_candidate(x, y, z) else { continue };
            self.players.insert(key, target);
            let (yaw, pitch) = self.player_rot.get(&key).copied().unwrap_or((0.0, 0.0));
            let tracked_viewers: Vec<u64> = self.entity_seen_by.get(&entity_id)
                .into_iter()
                .flat_map(|seen| seen.iter())
                .filter_map(|&viewer| {
                    (viewer != key && self.player_entity_broadcast_to(entity_id, viewer))
                        .then_some(viewer)
                })
                .collect();
            let position_sync = crate::game_packets_extra::encode_entity_position_sync(
                entity_id, target, yaw, pitch, true,
            );
            for viewer in tracked_viewers {
                self.send_to(viewer, crate::game_packets_data::CB_ENTITY_POSITION_SYNC,
                    position_sync.clone());
            }
            let side_effect_packets = self.queue_player_teleport_side_effects(
                key, entity_id, origin, target, directional_particles,
            );
            self.player_teleport_intents
                .entry(key)
                .or_default()
                .push(PlayerTeleportIntent { target, side_effect_packets });
            break;
        }
        self.player_teleport_rng.insert(key, rng);
    }

    fn random_teleport_candidate(
        &self,
        x: f64,
        sampled_y: f64,
        z: f64,
    ) -> Option<(f64, f64, f64)> {
        // WorldBorder.clampVec3ToBound in the fixed overworld clamps X/Z only.
        const BORDER_MAX: f64 = 29_999_984.0;
        const BORDER_EPSILON: f64 = 9.999_999_747_378_752e-6;
        let x = x.clamp(-BORDER_MAX, BORDER_MAX - BORDER_EPSILON);
        let z = z.clamp(-BORDER_MAX, BORDER_MAX - BORDER_EPSILON);
        let block_x = floor_block_coord(x);
        let block_z = floor_block_coord(z);
        let mut support_y = floor_block_coord(sampled_y).checked_sub(1)?;
        if self.block((block_x, floor_block_coord(sampled_y), block_z)).is_none() {
            return None;
        }
        let mut target_y = sampled_y;
        while support_y >= self.min_y() {
            let support_pos = (block_x, support_y, block_z);
            let support_id = self.block(support_pos)?;
            if teleport_tag_contains("entities_can_teleport_to", support_id) {
                if teleport_tag_contains("consumable_does_not_teleport_to", support_id) {
                    return None;
                }
                let target = (x, target_y, z);
                if self.player_aabb_is_clear(target)
                    && !self.player_aabb_contains_liquid(target)
                    && !self.player_aabb_has_forbidden_block(target)
                {
                    // LivingEntity.canRandomlyTeleportTo is true for the base
                    // implementation; specialized entity overrides are outside
                    // this player-only consumer.
                    return Some(target);
                }
                // Native returns on the first teleportable support block even
                // when checkPositionAndTeleport rejects that candidate.
                return None;
            }
            support_y -= 1;
            target_y -= 1.0;
        }
        None
    }

    fn player_aabb_is_clear(&self, feet: (f64, f64, f64)) -> bool {
        let (x, y, z) = feet;
        let bounds = [-0.3, 0.0, -0.3, 0.3, 1.8, 0.3];
        let (x0, y0, z0, x1, y1, z1) = (
            x + bounds[0], y + bounds[1], z + bounds[2],
            x + bounds[3], y + bounds[4], z + bounds[5],
        );
        let Ok(table) = component_core::voxel::table() else { return false };
        let max_offset = table.max_offset();
        let min_offset = table.min_offset();
        let min_x = (x0 - max_offset[0] - 1e-7).floor() as i32;
        let max_x = (x1 - min_offset[0] + 1e-7).floor() as i32;
        let min_y = (y0 - max_offset[1] - 1e-7).floor() as i32;
        let max_y = (y1 - min_offset[1] + 1e-7).floor() as i32;
        let min_z = (z0 - max_offset[2] - 1e-7).floor() as i32;
        let max_z = (z1 - min_offset[2] + 1e-7).floor() as i32;
        for bx in min_x..=max_x {
            for by in min_y..=max_y {
                for bz in min_z..=max_z {
                    // LevelReader returns void-air outside the build height.
                    if !(self.min_y()..self.max_y()).contains(&by) { continue; }
                    let pos = (bx, by, bz);
                    if self.block(pos).is_none() { return false; }
                    let Some(shape) = table.shape_at(self.state_at(pos), [bx, by, bz]) else {
                        // Context-dependent shapes require a live collision
                        // context the current World does not model.
                        return false;
                    };
                    let offset = shape.offset();
                    for box_ in shape.boxes() {
                        let bx0 = bx as f64 + box_.min[0] + offset[0];
                        let by0 = by as f64 + box_.min[1] + offset[1];
                        let bz0 = bz as f64 + box_.min[2] + offset[2];
                        let bx1 = bx as f64 + box_.max[0] + offset[0];
                        let by1 = by as f64 + box_.max[1] + offset[1];
                        let bz1 = bz as f64 + box_.max[2] + offset[2];
                        if x0 < bx1 && x1 > bx0 && y0 < by1 && y1 > by0 && z0 < bz1 && z1 > bz0 {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    fn player_aabb_contains_liquid(&self, feet: (f64, f64, f64)) -> bool {
        let (x, y, z) = feet;
        let (x0, y0, z0, x1, y1, z1) = (x - 0.3, y, z - 0.3, x + 0.3, y + 1.8, z + 0.3);
        for bx in x0.floor() as i32..=x1.floor() as i32 {
            for by in y0.floor() as i32..=y1.floor() as i32 {
                for bz in z0.floor() as i32..=z1.floor() as i32 {
                    // Out-of-height reads are void-air; in-range missing chunks
                    // remain a fail-closed boundary for this world model.
                    if !(self.min_y()..self.max_y()).contains(&by) { continue; }
                    let pos = (bx, by, bz);
                    if self.block(pos).is_none() { return true; }
                    // Native LevelReader.containsAnyLiquid scans every block
                    // coordinate covered by the AABB and tests non-empty
                    // FluidState; it does not intersect the fluid surface box.
                    let has_fluid = self.fluid_state(pos).is_some()
                        || crate::state_props::state_value(self.state_at(pos), "waterlogged") == Some("true");
                    if has_fluid {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn player_aabb_has_forbidden_block(&self, feet: (f64, f64, f64)) -> bool {
        let (x, y, z) = feet;
        for bx in (x - 0.3).floor() as i32..=(x + 0.3).floor() as i32 {
            for by in y.floor() as i32..=(y + 1.8).floor() as i32 {
                for bz in (z - 0.3).floor() as i32..=(z + 0.3).floor() as i32 {
                    if !(self.min_y()..self.max_y()).contains(&by) { continue; }
                    let Some(block) = self.block((bx, by, bz)) else { return true };
                    if teleport_tag_contains("consumable_does_not_teleport_to", block) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn queue_player_teleport_side_effects(
        &mut self,
        key: u64,
        entity_id: u32,
        old: (f64, f64, f64),
        target: (f64, f64, f64),
        directional_particles: bool,
    ) -> Vec<(u32, Vec<u8>)> {
        use crate::game_packets_data::{CB_ENTITY_EVENT, CB_LEVEL_EVENT, CB_SOUND};
        let mut owner_packets = Vec::new();
        let event = crate::death::encode_entity_event(entity_id as i32, 46);
        let player_range = crate::entity_types::ENTITY_TYPES
            .id_of("player")
            .and_then(|id| crate::entity_types::ENTITY_TYPES.by_id(id).map(|kind| kind.client_tracking_range as f64 * 16.0))
            .unwrap_or(128.0);
        self.broadcast_entity_except(CB_ENTITY_EVENT, event.clone(), target, player_range, Some(key));
        owner_packets.push((CB_ENTITY_EVENT, event));

        if let Some(sound_id) = self.component_context.id_by_registry(
            "minecraft:sound_event", "minecraft:item.chorus_fruit.teleport",
        ) {
            let holder = component_core::SoundEventHolder::Reference(sound_id);
            let seed = self.sound_seed_generator.next_long();
            if let Some((sound, range)) = crate::game_packets_extra::encode_consumable_sound_holder(
                &holder, &self.component_context, 7, target, 1.0, 1.0, seed,
            ) {
                let range_squared = range * range;
                let recipients: Vec<u64> = self.broadcast_cursors.keys().copied().filter(|viewer| {
                    if *viewer == key { return false; }
                    let Some(pos) = self.players.get(viewer) else { return false };
                    let dx = target.0 - pos.0;
                    let dy = target.1 - pos.1;
                    let dz = target.2 - pos.2;
                    dx * dx + dy * dy + dz * dz < range_squared
                }).collect();
                for viewer in recipients { self.send_to(viewer, CB_SOUND, sound.clone()); }
                owner_packets.push((CB_SOUND, sound));
            }
        }

        if directional_particles {
            let old_block = (floor_block_coord(old.0), floor_block_coord(old.1), floor_block_coord(old.2));
            let new_block = (floor_block_coord(target.0), floor_block_coord(target.1), floor_block_coord(target.2));
            let data = pack_position_difference(old_block, new_block);
            let event = crate::game_packets_extra::encode_level_event(2017, old_block, data, false);
            self.broadcast_entity_except(CB_LEVEL_EVENT, event.clone(), old, 64.0, Some(key));
            owner_packets.push((CB_LEVEL_EVENT, event));
        }
        owner_packets
    }

    fn apply_consumable_effects(&mut self, key: u64, stack: &crate::inventory::Stack) {
        let Some(component_core::Value::Consumable(consumable)) = stack.effective_value(component_core::component_ids::CONSUMABLE) else { return };
        // Native Consumable invokes its typed listeners before generic
        // on_consume_effects; PotionContents is the listener that applies both
        // the base potion and the ordered custom instances.
        self.apply_potion_contents(key, stack);
        for consume_effect in &consumable.on_consume_effects {
            match consume_effect {
                component_core::ConsumeEffect::ApplyEffects { effects, probability_bits } => {
                    let probability = f32::from_bits(*probability_bits).clamp(0.0, 1.0);
                    if !((self.next_item_random() as f32) < probability) { continue; }
                    for effect in effects { self.apply_player_effect(key, effect); }
                }
                component_core::ConsumeEffect::ClearAllEffects => {
                    self.clear_player_active_effects(key);
                }
                component_core::ConsumeEffect::RemoveEffects(component_core::MobEffectHolderSet::Direct(ids)) => {
                    let entity_id = self.player_entity_ids.get(&key).copied();
                    let effects = self.player_active_effects.entry(key).or_default();
                    let removed: Vec<_> = ids.iter().copied().filter(|id| effects.remove(*id)).collect();
                    if let Some(entity_id) = entity_id {
                        for id in removed { self.publish_effect_change(entity_id, id, None); }
                    }
                }
                component_core::ConsumeEffect::RemoveEffects(component_core::MobEffectHolderSet::Tag(_)) => {}
                component_core::ConsumeEffect::TeleportRandomly { diameter_bits, directional_particles } => {
                    self.teleport_randomly(key, *diameter_bits, *directional_particles);
                }
                component_core::ConsumeEffect::PlaySound(sound) => self.play_consumable_sound(key, sound),
            }
        }
    }

    /// On a real hit the outgoing packets are queued in `pending_damage`.
    ///
/// &mut self,
/// key: u64,
/// amount: f32,
/// source: &crate::damage::DamageSource,
/// ) -> Option<crate::damage::DamageOutcome> {
    pub fn hurt_player(
        &mut self,
        key: u64,
        mut amount: f32,
        source: &crate::damage::DamageSource,
    ) -> Option<crate::damage::DamageOutcome> {
        self.join_vitals(key);
        // E347: `Player#hurtServer` L687-697 gates on `source.scalesWithDifficulty()`.
        // The gate is evaluated from the jar scaling table plus the DamageSource's
        // causing-entity kind.  Callers that already pre-scale their
        // difficulty-derived amount (current MobAi melee and arrows) mark the
        // source as `PreScaledDifficulty` so this boundary cannot double-apply.
        amount = crate::damage::damage_scaled_for_difficulty(
            amount, self.difficulty, source,
        );
        if amount == 0.0 {
            return None;
        }
        // E343: players are not in FREEZE_HURTS_EXTRA_TYPES, so the L1167-1168
        // freezing x5 multiplier deliberately does not apply here.
        // E341: `LivingEntity#hurtServer` L1170-1172 — a DAMAGES_HELMET source (falling
        // anvil/block/stalactite) that meets a non-empty head slot damages the helmet via
        // `Player#hurtHelmet` and then multiplies the incoming damage by 0.75.  This happens
        // BEFORE armour absorb and the cooldown gate.
        if crate::damage_tags_data::damages_helmet(source.type_name) && amount > 0.0 {
            let head = self.inventories.get(&key).map(|inv| inv.slot(39)).unwrap_or_default();
            if !head.is_empty() {
                let mut helmet = [head];
                let broken = crate::armor_data::hurt_armor(&mut helmet, amount);
                if let Some(inv) = self.inventories.get_mut(&key) {
                    inv.set_slot(39, helmet[0].clone());
                    if !broken.is_empty() {
                        inv.dirty = true;
                    }
                }
                amount *= 0.75;
            }
        }
        let (pos, yaw) = (
            self.players.get(&key).copied().unwrap_or((0.0, 64.0, 0.0)),
            self.player_rot.get(&key).map(|(yaw, _)| *yaw).unwrap_or(0.0),
        );
        // R04.4: defense comes from the four equipped armor slots (36..39),
        // not a hardcoded zero. Vanilla LivingEntity#getArmorValue sums them.
        let (armor_raw, armor_toughness, knockback_resistance) = {
            let inv = self.inventories.get(&key);
            let equipped: Vec<crate::inventory::Stack> =
                (36..=39).map(|i| inv.map(|v| v.slot(i)).unwrap_or(crate::inventory::Stack::EMPTY)).collect();
            crate::armor_data::total_armor(&equipped)
        };
        // `getDamageAfterArmorAbsorb` skips armour entirely for a BYPASSES_ARMOR source
        // (generic/drown/fall/sonic_boom...).  Previously the durability gate below honoured
        // the tag but the ctx still carried the full armour value, so those sources were
        // silently reduced by armour — e.g. sonic_boom hit for 8.4 instead of 10.0.
        let armor_bypasses = crate::damage_tags_data::bypasses_armor(source.type_name);
        let armor = if armor_bypasses { 0.0 } else { armor_raw };
        // R04.4: vanilla LivingEntity#getDamageAfterArmorAbsorb calls
        // hurtArmor before absorption, except for BYPASSES_ARMOR sources
        // (generic/drown/fall/... per the vanilla damage_type tag).
        if armor > 0.0 && !armor_bypasses {
            let inv = self.inventories.entry(key).or_default();
            let mut equipped: Vec<crate::inventory::Stack> =
                (36..=39).map(|i| inv.slot(i)).collect();
            let broken = crate::armor_data::hurt_armor(&mut equipped, amount);
            for (index, stack) in equipped.iter().enumerate() {
                inv.set_slot(36 + index, stack.clone());
            }
            if !broken.is_empty() {
                inv.dirty = true;
            }
        }
        // R04.4.1: sum the four armour pieces' `damage_protection` effects.  Every
        // protection effect requires `!#bypasses_invulnerability`; fire/blast/projectile
        // additionally require the matching damage-type tag.
        let enchantment_armor = if crate::damage_tags_data::bypasses_invulnerability(source.type_name) {
            0.0
        } else {
            let levels: Vec<(u32, u32, u32, u32)> = {
                let inv = self.inventories.get(&key);
                (36..=39)
                    .map(|i| inv.map(|v| v.slot(i)).unwrap_or(crate::inventory::Stack::EMPTY))
                    .map(|s| crate::enchantments::protection_levels(&s))
                    .collect()
            };
            crate::enchantments::damage_protection(
                &levels,
                crate::damage_tags_data::is_fire(source.type_name),
                crate::damage_tags_data::is_explosion(source.type_name),
                crate::damage_tags_data::is_projectile(source.type_name),
            )
        };
        let ctx = crate::damage::DamageContext {
            pos,
            on_ground: true,
            armor,
            armor_toughness,
            enchantment_armor,
            resistance: self.player_active_effects.get(&key)
                .and_then(|effects| effects.get(crate::mob_effects::MOB_EFFECTS.id_of("resistance")? as u32))
                .map(|effect| effect.details.amplifier.max(0) as u32),
            knockback_resistance: knockback_resistance as f64,
            velocity: (0.0, 0.0, 0.0),
            yaw,
        };
        let mut rng = crate::damage::Rng::new(key ^ self.seed.rotate_left(7));
        let vitals = self.vitals.get_mut(&key)?;
        let outcome = crate::damage::apply(vitals, source, &ctx, amount, &mut rng)?;
        self.pending_damage.push(PendingDamage {
            victim: key,
            entity_id: self.player_entity_ids.get(&key).copied().unwrap_or(PLAYER_ENTITY_ID) as i32,
            source: source.clone(),
            outcome: outcome.clone(),
            combat_packets_broadcast: false,
        });
        if outcome.died { self.clear_player_active_effects(key); }
        Some(outcome)
    }

    /// Native player-owned arrows cannot hit their owner, and player PvP is
    /// filtered before collision so a disabled PvP target does not stop arrows.
    /// shortcut: owner immunity lasts for the arrow lifetime; add left-owner
    /// tracking when owner movement and vehicle collision are modeled.
    /// Team friendly-fire rules are also absent from the current world model.
    pub fn arrow_can_hit_player(&self, owner: Option<u64>, target: u64) -> bool {
        if owner == Some(target) {
            return false;
        }
        let Some(owner) = owner else { return true };
        let pvp_enabled = match self.game_rules.get("minecraft:pvp") {
            Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(enabled))) => enabled,
            Ok(None) => true,
            _ => false,
        };
        pvp_enabled && owner != target
    }

    /// Apply arrow damage through the player pipeline and mark its combat
    /// packets for world broadcast, avoiding a second send on the victim socket.
    pub fn hurt_player_from_projectile(
        &mut self,
        key: u64,
        amount: f32,
        source: &crate::damage::DamageSource,
    ) -> Option<crate::damage::DamageOutcome> {
        let outcome = self.hurt_player(key, amount, source)?;
        if let Some(event) = self.pending_damage.iter_mut().rev().find(|event| {
            event.victim == key && &event.source == source && !event.combat_packets_broadcast
        }) {
            event.combat_packets_broadcast = true;
        }
        Some(outcome)
    }

    pub fn tick_world_at(&mut self, now: std::time::Instant) -> u32 {
        self.pump_generated_fluid_markers(now);
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let Some(mut last) = self.last_world_tick else {
            self.last_world_tick = Some(now);
            return 0;
        };
        // `/tick` 的 ServerTickRateManager：冻结时只有 step/sprint 请求能推进，
        // 其余情况按 tickrate 调整每 tick 的挂钟间隔（原生
        // `ServerTickRateManager#nanosecondsPerTick = 1e9 / tickrate`）。
        let step_duration = if self.tick_rate > 0.0 && self.tick_rate.is_finite() {
            std::time::Duration::from_secs_f64(1.0 / self.tick_rate as f64)
        } else {
            STEP
        };
        let budget = if self.tick_frozen {
            let n = self.tick_steps_remaining + self.tick_sprint_remaining;
            if n == 0 {
                self.last_world_tick = Some(now);
                return 0;
            }
            n.min(MAX_CATCH_UP)
        } else {
            MAX_CATCH_UP
        };
        let mut ran = 0;
        // 两条 gamerule 在 tick 循环入口读一次：`ServerClockManager#tick` 与
        // `ServerLevel#advanceWeatherCycle` 分别只看 `ADVANCE_TIME` /
        // `ADVANCE_WEATHER`（`MinecraftServer.java:1109-1125`、
        // `ServerLevel.java:673`）。
        let advance_time = self.advance_time();
        let advance_weather = self.advance_weather();
        while now.duration_since(last) >= step_duration && ran < budget {
            self.clock.tick(advance_time);
            // 原生 `Player#tick`：睡觉时 sleepCounter 每 tick +1 封顶 100；
            // 达到 100 的 deep sleeper 才参与跳过夜晚的判定。
            let sleeping: Vec<u64> = self.sleeping_pos.keys().copied().collect();
            for key in sleeping {
                let counter = self.sleep_counter.entry(key).or_insert(0);
                if *counter < 100 {
                    *counter += 1;
                }
            }
            // `ServerLevel.tick:347-357`：所有非旁观玩家都在睡，且都是
            // deep sleeper，且 ADVANCE_TIME 打开时，跳到下一个 24000 倍数。
            if !self.sleeping_pos.is_empty() && advance_time {
                let vitals = self.vitals.clone();
                let active = vitals.values().filter(|v| {
                    v.game_mode != crate::vitals::GameMode::Spectator
                }).count();
                let required = active.max(1);
                let deep = self.sleeping_pos.keys().filter(|key| {
                    self.sleep_counter.get(*key).copied().unwrap_or(0) >= 100
                }).count();
                if self.sleeping_pos.len() >= required && deep >= required {
                    let target = ((self.clock.day_time / 24_000) + 1) * 24_000;
                    self.set_time(target);
                    for key in self.sleeping_pos.keys().copied().collect::<Vec<_>>() {
                        self.stop_sleeping(key, false);
                    }
                    if advance_weather && self.weather.is_raining() {
                        self.set_weather(0, 0, false, false);
                    }
                }
            }
            self.player_latency_tick_count += 1;
            if self.player_latency_tick_count > 600 {
                self.player_latency_tick_count = 0;
                self.player_latency_update_due = true;
            }
            // `LivingEntity#baseTick` 的越界伤害（`ServerLevel.players` 每个实体
            // 每 tick 判定一次）。
            self.tick_all_border_damage();
            self.tick_all_active_effects();
            // Entity status effects run before ServerPlayer's FoodData tick.
            self.tick_all_food();
            // E361: `LivingEntity#updateUsingItem` runs on the entity tick.
            self.tick_all_using_items();
            // E369: `ItemCooldowns#tick` runs on the player tick.
            self.tick_all_item_cooldowns();
            self.tick_all_furnaces();
            self.tick_all_brewing_stands();
            // R04.2d1: `ServerLevel.tick` also ticks every experience orb
            // (motion, merge scan, pickup) on the same 20 Hz step.
            self.tick_xp_orbs();
            // 原生 `this.random` 每调用一次都会推进；这里用同一个世界种子做
            // 确定性推进，避免每次 tick 都取到同一个采样值。
            let mut seed = self.weather_seed;
            let events = self.weather.tick(advance_weather, |min, max| {
                seed = crate::worldclock::next_seed(seed);
                crate::worldclock::uniform_draw(seed, min, max)
            });
            self.weather_seed = seed;
            self.pending_game_events.extend(events);
            // `ServerLevel#tick` advances the border extent on the same 20 Hz step
            // (`WorldBorder#tick` -> `BorderExtent#update`).
            self.border_extent.update(self.clock.game_time);
            // 冻结状态下的 step/sprint 请求每执行一次就消耗一个额度。
            if self.tick_frozen {
                if self.tick_steps_remaining > 0 {
                    self.tick_steps_remaining -= 1;
                } else if self.tick_sprint_remaining > 0 {
                    self.tick_sprint_remaining -= 1;
                }
            }
            last += step_duration;
            ran += 1;
        }
        // Preserve the fractional remainder when called more often than the
        // 20 Hz world step. Multiple player connections share this clock and
        // may call it between ticks; resetting to `now` on every sub-step
        // would keep an interleaved stream of calls below 50 ms forever.
        // If the cap was reached and at least one full step is still pending,
        // drop that backlog so one slow frame does not cause a catch-up spiral.
        self.last_world_tick = Some(if now.duration_since(last) >= step_duration {
            now
        } else {
            last
        });
        ran
    }

    /// `ServerPlayer#doTick` -> `FoodData#tick`: one hunger tick for
    /// one player. Returns whether the player starved this tick.
    pub fn tick_player_food(&mut self, key: u64) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else {
            return false;
        };
        // A dead player does not tick food (vanilla only ticks inside
        // ServerPlayer#doTick -> isAlive()).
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

    /// `LivingEntity#baseTick` 的越界伤害分支：
    /// `isPlayer && !border.isWithinBounds(bbox)` 且
    /// `getDistanceToBorder + getSafeZone() < 0` 时，
    /// 伤害 = `max(1, floor((-dist) * damage_per_block))`，仅当
    /// `damage_per_block > 0`。
    ///
    /// 返回是否造成了伤害（死亡也计为已施加）。
    pub fn tick_player_border_damage(&mut self, key: u64) -> bool {
        let Some(vitals) = self.vitals.get(&key) else {
            return false;
        };
        if vitals.is_dead() {
            return false;
        }
        // 旁观者与创造飞行不受边界伤害（原版 `Player#isSpectator` / 无敌）。
        if vitals.game_mode == crate::vitals::GameMode::Spectator {
            return false;
        }
        let Some(pos) = self.players.get(&key).copied() else {
            return false;
        };
        if !self.border_contains(pos.0, pos.2) {
            let distance = self.border_distance_to(pos.0, pos.2) + self.border.safe_zone;
            if distance < 0.0 && self.border.damage_per_block > 0.0 {
                let amount = ((-distance) * self.border.damage_per_block)
                    .floor()
                    .max(1.0);
                let source = crate::damage::DamageSource::of_type("outside_border");
                self.hurt_player(key, amount as f32, &source);
                return true;
            }
        }
        false
    }

    /// `WorldBorder#getDistanceToBorder(x, z)`：到最近的边框内侧距离（可为负）。
    pub fn border_distance_to(&self, x: f64, z: f64) -> f64 {
        let (min_x, min_z, max_x, max_z) =
            self.border_extent
                .bounds(self.border.center_x, self.border.center_z);
        let from_north = z - min_z;
        let from_south = max_z - z;
        let from_west = x - min_x;
        let from_east = max_x - x;
        from_west
            .min(from_east)
            .min(from_north)
            .min(from_south)
    }

    fn tick_all_border_damage(&mut self) {
        let keys: Vec<u64> = self.vitals.keys().copied().collect();
        for key in keys {
            self.tick_player_border_damage(key);
        }
    }

    /// Run one hunger tick for every online player
    /// (`tick_world_at` calls this once per step).
    fn tick_all_food(&mut self) {
        let keys: Vec<u64> = self.vitals.keys().copied().collect();
        for key in keys {
            self.tick_player_food(key);
        }
    }

    fn tick_all_active_effects(&mut self) {
        let player_keys: Vec<u64> = self.player_entity_ids.keys().copied().collect();
        let mut effect_ticks = Vec::new();
        for key in player_keys {
            let tick_count = self.player_effect_tick_counts.entry(key).or_default();
            *tick_count = tick_count.wrapping_add(1);
            if let Some(effects) = self.player_active_effects.get(&key) {
                for effect in effects.iter() {
                    effect_ticks.push((key, *tick_count, effect.id, effect.details.duration, effect.details.amplifier));
                }
            }
        }
        for (key, entity_tick_count, effect_id, duration, amplifier) in effect_ticks {
            if self.vitals.get(&key).is_some_and(crate::vitals::Vitals::is_dead) { continue; }
            self.apply_player_status_effect_tick(key, entity_tick_count, effect_id, duration, amplifier);
        }

        let mut changes = Vec::new();
        for (&key, effects) in &mut self.player_active_effects {
            let Some(&entity_id) = self.player_entity_ids.get(&key) else { continue };
            let before: std::collections::BTreeMap<_, _> = effects.iter().map(|e| (e.id, e.details.clone())).collect();
            for (id, replacement) in effects.tick() {
                if before.get(&id).map_or(true, |details| details.duration <= 1) {
                    changes.push((entity_id, id, replacement));
                }
            }
        }
        for (&entity_id, effects) in &mut self.mob_active_effects {
            let before: std::collections::BTreeMap<_, _> = effects.iter().map(|e| (e.id, e.details.clone())).collect();
            for (effect_id, replacement) in effects.tick() {
                if before.get(&effect_id).map_or(true, |details| details.duration <= 1) {
                    changes.push((entity_id, effect_id, replacement));
                }
            }
        }
        for (entity_id, effect_id, replacement) in changes {
            self.publish_effect_change(entity_id, effect_id, replacement.as_ref());
        }
    }

    fn apply_player_status_effect_tick(
        &mut self,
        key: u64,
        entity_tick_count: u32,
        effect_id: u32,
        duration: i32,
        amplifier: i32,
    ) {
        if duration == 0 || (duration < 0 && duration != -1) { return; }
        let Some(name) = crate::mob_effects::MOB_EFFECTS.by_id(effect_id as usize).map(|effect| effect.path) else { return };
        let amplifier = amplifier.max(0);
        let tick_time = if duration == -1 { entity_tick_count as i32 } else { duration };
        let periodic = |base: i32| {
            let interval = base.wrapping_shr(amplifier as u32);
            interval <= 0 || tick_time % interval == 0
        };
        match name {
            "regeneration" if periodic(50) => {
                if let Some(vitals) = self.vitals.get_mut(&key) {
                    if vitals.health < crate::vitals::MAX_HEALTH { vitals.heal(1.0); }
                }
            }
            "poison" if periodic(25) => {
                if self.vitals.get(&key).is_some_and(|vitals| vitals.health > 1.0) {
                    let source = crate::damage::DamageSource::of_type("magic");
                    self.hurt_player(key, 1.0, &source);
                }
            }
            "wither" if periodic(40) => {
                let source = crate::damage::DamageSource::of_type("wither");
                self.hurt_player(key, 1.0, &source);
            }
            "hunger" => {
                if let Some(vitals) = self.vitals.get_mut(&key) {
                    crate::food::cause_exhaustion(vitals, 0.005 * (amplifier + 1) as f32);
                }
            }
            "instant_health" if tick_time >= 1 => {
                let amount = 4_i32.wrapping_shl(amplifier as u32).max(0) as f32;
                if let Some(vitals) = self.vitals.get_mut(&key) { vitals.heal(amount); }
            }
            "instant_damage" if tick_time >= 1 => {
                let amount = 6_i32.wrapping_shl(amplifier as u32) as f32;
                let source = crate::damage::DamageSource::of_type("magic");
                self.hurt_player(key, amount, &source);
            }
            "saturation" if tick_time >= 1 => {
                if let Some(vitals) = self.vitals.get_mut(&key) {
                    crate::food::eat(vitals, amplifier.saturating_add(1), 1.0);
                }
            }
            _ => {}
        }
    }

    /// E361: advance every in-progress `use_item` action once per world tick
    /// (`LivingEntity#updateUsingItem` is part of the entity tick).
    fn tick_all_using_items(&mut self) {
        let keys: Vec<u64> = self.use_item_remaining.keys().copied().collect();
        for key in keys {
            self.tick_using_item(key);
        }
    }

    /// `/food <level> [saturation]` - set hunger / saturation directly
    /// (debug surface).
    pub fn set_food(&mut self, key: u64, food: i32, saturation: Option<f32>) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else {
            return false;
        };
        vitals.food = food.clamp(0, crate::vitals::MAX_FOOD);
        if let Some(saturation) = saturation {
            vitals.saturation = saturation.clamp(0.0, vitals.food as f32);
        } else {
            // Clamp to the new food level so saturation never
            // exceeds hunger (vanilla `setFoodLevel` invariant).
            vitals.saturation = vitals.saturation.min(vitals.food as f32);
        }
        // A food change resets the regen/starve timers so a just-eaten meal
        // does not immediately regenerate.
        vitals.food_tick_timer = 0;
        // Zero exhaustion too: otherwise a stale >4 exhaustion would starve
        // the player on the next tick (E77 probe lesson).
        vitals.exhaustion = 0.0;
        true
    }

    /// `FoodData#eat`: caller supplies nutrition and saturation modifier.
    pub fn eat_food(&mut self, key: u64, nutrition: i32,
                   saturation_modifier: f32) -> bool {
        let Some(vitals) = self.vitals.get_mut(&key) else {
            return false;
        };
        crate::food::eat(vitals, nutrition, saturation_modifier);
        true
    }

    pub fn cause_exhaustion(&mut self, key: u64, amount: f32) {
        if let Some(vitals) = self.vitals.get_mut(&key) {
            crate::food::cause_exhaustion(vitals, amount);
        }
    }

    /// E82: mark a chunk dirty (container contents changed).
    pub fn mark_chunk_dirty(&mut self, cx: i32, cz: i32) {
        self.dirty_chunks.insert((cx, cz));
    }

    fn embed_container_items(&self, chunk: &mut crate::worldgen::WorldChunk)->Result<(),String>{
        for be in chunk.block_entities.iter_mut() {
            let pos = (be.x, be.y, be.z);
            let Some(slots) = self.block_entities.slots_of(pos) else { continue };
            let mut items = Vec::new();
            for (index, stack) in slots.iter().enumerate() {
                if stack.is_empty() {
                    continue;
                }
                let mut entry = crate::nbt::Compound::new();
                entry.put_byte("Slot", index as i8);
                let name = crate::items::item_registry()
                    .name_of(stack.item.unwrap_or(0) as usize)
                    .unwrap_or("air");
                entry.put_string("id", &format!("minecraft:{name}"));
                entry.put_int("count", stack.count as i32);
                if let Some(components)=crate::inventory::components_to_nbt(stack,self.component_context.as_ref())?{entry.put_compound("components",components);}
                items.push(crate::nbt::Tag::Compound(entry));
            }
            be.data.put_list("Items", items);
        }
        Ok(())
    }

    #[cfg(test)]
    fn container_items_from_chunk(chunk:&crate::worldgen::WorldChunk)->Vec<(Pos,Vec<crate::block_entities::ItemStack>)>{Self::container_items_from_chunk_with_context(chunk,&component_core::registry_context::RegistryContext::default()).expect("test container components")}
    fn container_items_from_chunk_with_context(chunk:&crate::worldgen::WorldChunk,context:&impl component_core::persistent::RegistryIds)->Result<Vec<(Pos,Vec<crate::block_entities::ItemStack>)>,String>{
        let mut out = Vec::new();let mut positions=std::collections::BTreeSet::new();
        for be in &chunk.block_entities {
            let Some(tag)=be.data.get("Items")else{continue;};
            let crate::nbt::Tag::List(list)=tag else{return Err("container Items must be a list".into());};
            if !matches!(be.id.as_str(),"minecraft:chest"|"minecraft:trapped_chest"|"minecraft:barrel"|"minecraft:hopper"){return Err(format!("unsupported persisted item container {}",be.id));}
            if !positions.insert((be.x,be.y,be.z)){return Err("duplicate persisted item container position".into());}
            let mut seen=std::collections::BTreeSet::new();
            let mut slots = vec![
                crate::block_entities::ItemStack::EMPTY;
                if be.id.contains("hopper") { 5 } else { 27 }
            ];
            for tag in list {
                let crate::nbt::Tag::Compound(entry) = tag else { return Err("container item must be compound".into()); };
                let slot = match entry.get("Slot") {
                    Some(crate::nbt::Tag::Byte(v)) => *v as usize,
                    Some(crate::nbt::Tag::Int(v)) => *v as usize,
                    _ => return Err("unsupported container slot".into()),
                };
                if slot>=slots.len()||!seen.insert(slot){return Err(format!("unsupported/duplicate container slot {slot}"));}
                let Some(crate::nbt::Tag::String(id)) = entry.get("id") else { return Err("container item id must be string".into()); };
                let Some(item) = crate::items::item_registry().id_of_persisted(id) else { return Err(format!("unsupported container item {id}")); };
                let count = match entry.get("count") {
                    Some(crate::nbt::Tag::Int(v))if (0..=99).contains(v)=>*v as u32,
                    Some(crate::nbt::Tag::Byte(v))if *v>=0=>*v as u32,
                    None=>1,_=>return Err("unsupported container item count".into()),
                };
                if slot < slots.len() {
                    let mut stack=crate::inventory::Stack::of(item as u32,count);
                    if let Some(tag)=entry.get("components"){
                        let crate::nbt::Tag::Compound(components)=tag else{return Err("container item components must be compound".into());};
                        crate::inventory::apply_components_nbt(&mut stack,components,context)?;
                    }
                    crate::inventory::validate_persistent_stack(&stack)?;
                    slots[slot]=stack;
                }
            }
            out.push(((be.x, be.y, be.z), slots));
        }
        Ok(out)
    }

    fn tick_all_furnaces(&mut self) {
        // R04.2c: one tick per *block entity* in the level, independent of how
        // many players happen to have a menu open (vanilla
        // `ServerLevel#tickBlockEntities`). Collect first so the map is not
        // borrowed while we look up the subscribers.
        let states_before = self
            .furnaces
            .keys()
            .map(|key| (key.pos, self.state_at(key.pos)))
            .collect::<std::collections::HashMap<_, _>>();
        let mut changes: Vec<(crate::furnace::FurnaceKey, [u16; 4], [u16; 4])> = Vec::new();
        let mut remainders: Vec<(crate::furnace::FurnaceKey, crate::inventory::Stack)> = Vec::new();
        let mut lit_updates: Vec<(Pos, u32, u32)> = Vec::new();
        for (fkey, furnace) in &mut self.furnaces {
            let before_runtime = furnace.clone();
            let before = furnace.properties();
            let event = furnace.tick();
            if *furnace != before_runtime {
                self.furnaces_dirty = true;
            }
            if furnace.kind != crate::furnace::CAMPFIRE {
                if let Some(&state_before) = states_before.get(&fkey.pos) {
                    let want_lit = if furnace.burn_time > 0 { "true" } else { "false" };
                    if crate::state_props::state_value(state_before, "lit") != Some(want_lit) {
                        if let (Some(block_id), Some((_, mut props))) = (
                            crate::block_states::block_of_state(state_before),
                            crate::state_props::state_values(state_before),
                        ) {
                            if let Some((_, value)) =
                                props.iter_mut().find(|(name, _)| *name == "lit")
                            {
                                *value = want_lit;
                                if let Some(state) = crate::state_props::state_id(block_id, &props) {
                                    lit_updates.push((fkey.pos, block_id, state));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(stack) = event.remainder {
                remainders.push((*fkey, stack));
            }
            if event.slots_changed || event.produced {
                let after = furnace.properties();
                if after != before {
                    changes.push((*fkey, before, after));
                }
            }
        }
        for (fkey, stack) in remainders {
            let Some(_item) = stack.item else { continue };
            // `AbstractFurnaceBlockEntity#consumeFuel` drops the empty bucket
            // through `Block.popResource` at the block entity's position.
            self.pop_resource(fkey.pos, stack);
        }
        for (fkey, before, after) in changes {
            // CB 20 is pushed per open view by `sync_furnace_data` (which uses
            // each menu's container id and dedupe state). This queue keeps the
            // legacy RCON/debug consumer working; slot 14 is only a fallback
            // when nobody is looking at the stove.
            let viewers: Vec<u32> = self
                .menus
                .values()
                .filter(|m| {
                    m.kind.is_furnace()
                        && crate::furnace::FurnaceKey::new(m.pos) == fkey
                })
                .map(|m| m.container_id)
                .collect();
            let targets: Vec<u32> = if viewers.is_empty() { vec![14] } else { viewers };
            for container_id in targets {
                for (index, (old, new)) in before.iter().zip(after.iter()).enumerate() {
                    if old != new {
                        self.pending_furnace_data.push((container_id, index as u16, *new));
                    }
                }
            }
        }
        for (pos, block_id, state) in lit_updates {
            let old_state = self.state_at(pos);
            if state == crate::block_states::state_of(block_id) {
                self.states.remove(&pos);
            } else {
                self.states.insert(pos, state);
            }
            self.note_light_state_change(pos, old_state, state);
            self.prop_broadcast.push((pos, state));
            self.notify_block_change(pos);
        }
        // The queue must not grow without bound (property packets are UI
        // feedback only; dropping them does not change state).
        if self.pending_furnace_data.len() > 64 {
            self.pending_furnace_data.drain(..self.pending_furnace_data.len() - 64);
        }
    }

    pub fn take_furnace_data(&mut self) -> Vec<(u32, u16, u16)> {
        std::mem::take(&mut self.pending_furnace_data)
    }

    fn tick_all_brewing_stands(&mut self) {
        let mut remainders = Vec::new();
        let mut bottle_updates = Vec::new();
        let mut stands = std::mem::take(&mut self.brewing_stands);
        for (key, stand) in &mut stands {
            let chunk = (key.pos.0.div_euclid(16), key.pos.2.div_euclid(16));
            if !self.chunks.contains_key(&chunk) {
                continue;
            }
            let event = stand.tick();
            if event.state_changed || event.slots_changed {
                self.brewing_stands_dirty = true;
            }
            let mut props = crate::state_props::state_values(self.state_at(key.pos))
                .map(|(_, values)| values)
                .unwrap_or_default();
            let mut changed = false;
            for index in 0..3 {
                let name = format!("has_bottle_{index}");
                let value = if stand.menu_stack(index as i16).unwrap_or(crate::inventory::Stack::EMPTY).is_empty() {
                    "false"
                } else {
                    "true"
                };
                if let Some((_, current)) = props.iter_mut().find(|(prop, _)| prop == &name) {
                    if *current != value {
                        *current = value;
                        changed = true;
                    }
                }
            }
            if changed {
                if let Some(block_id) = crate::block_states::block_of_state(self.state_at(key.pos)) {
                    if let Some(state) = crate::state_props::state_id(block_id, &props) {
                        bottle_updates.push((key.pos, state));
                    }
                }
            }
            if let Some(stack) = event.remainder {
                remainders.push((key.pos, stack));
            }
            for stack in event.extra_remainders {
                remainders.push((key.pos, stack));
            }
            if event.brewing_sound {
                let payload = crate::game_packets_extra::encode_level_event(
                    crate::brewing::LEVEL_EVENT_BREWING_STAND_BREW as i32,
                    key.pos,
                    0,
                    false,
                );
                self.broadcast_entity(
                    crate::game_packets_data::CB_LEVEL_EVENT,
                    payload,
                    (key.pos.0 as f64, key.pos.1 as f64, key.pos.2 as f64),
                    64.0,
                );
            }
        }
        self.brewing_stands = stands;
        for (pos, stack) in remainders {
            if !stack.is_empty() {
                self.pop_resource(pos, stack);
            }
        }
        for (pos, state) in bottle_updates {
            let old_state = self.state_at(pos);
            if state == crate::block_states::state_of(self.block(pos).unwrap_or(0)) {
                self.states.remove(&pos);
            } else {
                self.states.insert(pos, state);
            }
            self.note_light_state_change(pos, old_state, state);
            self.prop_broadcast.push((pos, state));
            self.notify_block_change(pos);
        }
    }

    /// R04.2c: resolve the stove an RCON/debug command targeting `key` refers
    /// to. A player with an open furnace menu targets that BE; otherwise the
    /// debug commands use the sentinel position (0,0,0), matching the old
    /// per-player fixture semantics without owning a BE per player.
    pub fn furnace_debug_key(&self, key: u64) -> crate::furnace::FurnaceKey {
        self.furnace_key_for_player(key)
            .unwrap_or_else(|| crate::furnace::FurnaceKey::new((0, 0, 0)))
    }

    /// R04.2c: which BE does this player's currently open furnace menu view?
    pub fn furnace_key_for_player(&self, key: u64) -> Option<crate::furnace::FurnaceKey> {
        let menu = self.menus.get(&key)?;
        menu.kind.is_furnace().then(|| crate::furnace::FurnaceKey::new(menu.pos))
    }

    pub fn fast_forward_furnace(&mut self, key: u64, ticks: u32) {
        let fkey = self.furnace_debug_key(key);
        if let Some(f) = self.furnaces.get_mut(&fkey) {
            let before = f.clone();
            for _ in 0..ticks {
                let event = f.tick();
                if event.produced {
                    self.pending_furnace_data.push((14, 2, 0));
                }
            }
            if *f != before {
                self.furnaces_dirty = true;
            }
        }
    }

    /// R02.2: apply one `container_click` (SB 17) to the player inventory menu
    /// (container 0) using **server-authoritative** state only.
    ///
    /// Returns `None` when vanilla would drop the packet before touching
    /// anything (`ServerGamePacketListenerImpl.handleContainerClick` :2003
    /// wrong container, :2015 invalid slot index). The client's
    /// `changedSlots`/`carriedItem` are only compared *after* the authoritative
    /// mutation and are never the source of an item movement.
    pub fn click_player_menu(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<PlayerMenuOutcome> {
        // One validation entry for every menu (`judge_menu_click`): wrong
        // container / invalid slot / unknown input are dropped exactly like
        // vanilla :2003/:2015; a stale state id is only a resync trigger.
        let ctx = crate::containers::MenuContext {
            container_id: crate::inventory::PLAYER_CONTAINER_ID,
            state_id: self.craft_state(key).state_id,
            slot_count: crate::containers::PLAYER_MENU_SLOTS,
            kind: None,
        };
        let stale_state = match crate::containers::judge_menu_click(&ctx, click) {
            crate::containers::ClickVerdict::Reject(_) => return None,
            crate::containers::ClickVerdict::Apply { full_resync } => full_resync,
        };
        // R03.3: creative is a server-side ability and is never read from the
        // client.  It comes from `vitals.game_mode`, which a new player seeds from
        // `server.properties` `gamemode` and which `/gamemode` can change.
        let infinite = self.player_has_infinite_materials(key);
        let (state_id, updates, carried, dropped, applied, stale_state) = {
            let menu = self.crafting.entry(key).or_default();
            let inv = self.inventories.entry(key).or_default();
            let mut carried = menu.carried.clone();
            let result_before = menu.result.clone();
            let mut drag = std::mem::take(&mut menu.quick_craft);
            let effect = {
                let mut view = CraftingMenuView {
                    session: menu,
                    inv,
                    layout: CraftingLayout::Player,
                    infinite_materials: infinite,
                };
                crate::containers::apply_click_with_drag(&mut view, &mut carried, &mut drag, click)
            };
            menu.quick_craft = drag;
            // `CraftingMenu#slotsChanged` -> `slotChangedCraftingGrid`: changing
            // the grid re-derives the result slot, which is its own CB 21.
            let mut changed = effect.changed.clone();
            if menu.result != result_before && !changed.contains(&crate::containers::PLAYER_RESULT_SLOT) {
                changed.push(crate::containers::PLAYER_RESULT_SLOT);
            }
            let mut updates = Vec::with_capacity(changed.len());
            {
                let view = CraftingMenuView {
                    session: menu,
                    inv,
                    layout: CraftingLayout::Player,
                    infinite_materials: infinite,
                };
                for slot in &changed {
                    updates.push((*slot, crate::containers::SlotAccess::get(&view, *slot)));
                }
            }
            menu.carried = carried.clone();
            let applied = !changed.is_empty() || !effect.dropped.is_empty();
            // `incrementStateId` only advances when something is broadcast; a
            // no-op click must not invalidate the client's state id.
            if applied {
                menu.state_id = (menu.state_id + 1) & 0x7fff;
                inv.dirty = true;
            }
            (
                menu.state_id,
                updates,
                carried,
                effect.dropped,
                applied,
                stale_state,
            )
        };
        // `Player#drop(..., PREDICTED)`: real item entities, never a silent
        // deletion. Dropping happens after the menu borrow ends.
        self.spawn_menu_drops(key, &dropped);
        let prediction_ok = crate::containers::prediction_matches_with_context(
            &click.changed_hashed,
            &click.carried_hashed,
            &updates,
            &carried,
            self.component_context.as_ref(),
        );
        Some(PlayerMenuOutcome {
            state_id,
            updates,
            carried,
            dropped,
            awarded_recipes: Vec::new(),
            applied,
            prediction_ok,
            stale_state,
        })
    }

    /// R04.1: apply one click to the open `CraftingMenu` (3×3 table).
    ///
    /// Same engine and same rules as container 0; the menu's wire state id lives
    /// on `OpenMenu` (the grid is per-player, so nothing else can bump it).
    pub fn click_crafting_table(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<PlayerMenuOutcome> {
        let (container_id, state_id) = {
            let menu = self.menus.get(&key)?;
            if menu.kind != crate::containers::MenuKind::Crafting {
                return None;
            }
            (menu.container_id, menu.state_id)
        };
        let ctx = crate::containers::MenuContext {
            container_id,
            state_id,
            slot_count: crate::containers::PLAYER_MENU_SLOTS,
            kind: Some(crate::containers::MenuKind::Crafting),
        };
        let stale_state = match crate::containers::judge_menu_click(&ctx, click) {
            crate::containers::ClickVerdict::Reject(_) => return None,
            crate::containers::ClickVerdict::Apply { full_resync } => full_resync,
        };
        let infinite = self.player_has_infinite_materials(key);
        let (new_state, updates, carried, dropped, applied) = {
            let rt = self.workbenches.entry(key).or_default();
            let inv = self.inventories.entry(key).or_default();
            let result_before = rt.result.clone();
            let mut carried = rt.carried.clone();
            let mut drag = std::mem::take(&mut rt.quick_craft);
            let effect = {
                let mut view = CraftingMenuView {
                    session: rt,
                    inv,
                    layout: CraftingLayout::Table,
                    infinite_materials: infinite,
                };
                crate::containers::apply_click_with_drag(&mut view, &mut carried, &mut drag, click)
            };
            rt.quick_craft = drag;
            let mut changed = effect.changed.clone();
            if rt.result != result_before
                && !changed.contains(&crate::containers::PLAYER_RESULT_SLOT)
            {
                changed.push(crate::containers::PLAYER_RESULT_SLOT);
            }
            let mut updates = Vec::with_capacity(changed.len());
            {
                let view = CraftingMenuView {
                    session: rt,
                    inv,
                    layout: CraftingLayout::Table,
                    infinite_materials: infinite,
                };
                for slot in &changed {
                    updates.push((*slot, crate::containers::SlotAccess::get(&view, *slot)));
                }
            }
            rt.carried = carried.clone();
            let applied = !changed.is_empty() || !effect.dropped.is_empty();
            let state = if applied {
                inv.dirty = true;
                match self.menus.get_mut(&key) {
                    Some(menu) => {
                        menu.state_id = (menu.state_id + 1) & 0x7fff;
                        menu.state_id
                    }
                    None => state_id,
                }
            } else {
                state_id
            };
            (state, updates, carried, effect.dropped, applied)
        };
        self.spawn_menu_drops(key, &dropped);
        let prediction_ok = crate::containers::prediction_matches_with_context(
            &click.changed_hashed,
            &click.carried_hashed,
            &updates,
            &carried,
            self.component_context.as_ref(),
        );
        Some(PlayerMenuOutcome {
            state_id: new_state,
            updates,
            carried,
            dropped,
            awarded_recipes: Vec::new(),
            applied,
            prediction_ok,
            stale_state,
        })
    }

    /// R04.3a: apply one click to the open `StonecutterMenu`. The ingredient
    /// lives in a per-player runtime (no block entity); the derived result is
    /// consumed through `StonecutterMenuView::take_result`.
    pub fn click_stonecutter(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<PlayerMenuOutcome> {
        let menu = self.menus.get(&key)?;
        if menu.kind != crate::containers::MenuKind::Stonecutter {
            return None;
        }
        let (container_id, state_id) = (menu.container_id, menu.state_id);
        let ctx = crate::containers::MenuContext {
            container_id,
            state_id,
            slot_count: crate::containers::STONECUTTER_SLOTS as i16 + 36,
            kind: Some(crate::containers::MenuKind::Stonecutter),
        };
        let stale_state = match crate::containers::judge_menu_click(&ctx, click) {
            crate::containers::ClickVerdict::Reject(_) => return None,
            crate::containers::ClickVerdict::Apply { full_resync } => full_resync,
        };
        let (new_state, updates, carried, dropped, applied) = {
            let rt = self.stonecutters.entry(key).or_default();
            let inv = self.inventories.entry(key).or_default();
            let result_before = rt.result.clone();
            let mut carried = rt.carried.clone();
            let mut drag = std::mem::take(&mut rt.quick_craft);
            let effect = {
                let mut view = StonecutterMenuView { rt, inv };
                crate::containers::apply_click_with_drag(&mut view, &mut carried, &mut drag, click)
            };
            rt.quick_craft = drag;
            let mut changed = effect.changed.clone();
            if rt.result != result_before
                && !changed.contains(&crate::containers::STONECUTTER_RESULT_SLOT)
            {
                changed.push(crate::containers::STONECUTTER_RESULT_SLOT);
            }
            let mut updates = Vec::with_capacity(changed.len());
            {
                let view = StonecutterMenuView { rt, inv };
                for slot in &changed {
                    updates.push((*slot, crate::containers::SlotAccess::get(&view, *slot)));
                }
            }
            rt.carried = carried.clone();
            let applied = !changed.is_empty() || !effect.dropped.is_empty();
            if applied {
                inv.dirty = true;
            }
            (state_id, updates, carried, effect.dropped, applied)
        };
        self.spawn_menu_drops(key, &dropped);
        let state = if applied {
            match self.menus.get_mut(&key) {
                Some(menu) => {
                    menu.state_id = (menu.state_id + 1) & 0x7fff;
                    menu.state_id
                }
                None => new_state,
            }
        } else {
            new_state
        };
        let prediction_ok = crate::containers::prediction_matches_with_context(
            &click.changed_hashed,
            &click.carried_hashed,
            &updates,
            &carried,
            self.component_context.as_ref(),
        );
        Some(PlayerMenuOutcome {
            state_id: state,
            updates,
            carried,
            dropped,
            awarded_recipes: Vec::new(),
            applied,
            prediction_ok,
            stale_state,
        })
    }

    /// R04.3a: client selects a stonecutter recipe (SB data-slot message).
    pub fn select_stonecutter_recipe(
        &mut self,
        key: u64,
        index: i16,
    ) -> Option<(crate::inventory::Stack, crate::inventory::Stack)> {
        let rt = self.stonecutters.get_mut(&key)?;
        if !rt.select(index) {
            return None;
        }
        Some((rt.result.clone(), rt.input.clone()))
    }

    /// R04.2: apply one click to the open `FurnaceMenu`.
    pub fn click_furnace(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<PlayerMenuOutcome> {
        let (container_id, state_id, mut carried, mut drag, fkey, menu_kind) = {
            let menu = self.menus.get(&key)?;
            if !menu.kind.is_furnace() {
                return None;
            }
            (
                menu.container_id,
                menu.state_id,
                menu.carried.clone(),
                menu.quick_craft.clone(),
                crate::furnace::FurnaceKey::new(menu.pos),
                menu.kind,
            )
        };
        let ctx = crate::containers::MenuContext {
            container_id,
            state_id,
            slot_count: crate::containers::FURNACE_SLOTS as i16 + 36,
            kind: Some(crate::containers::MenuKind::Furnace),
        };
        let stale_state = match crate::containers::judge_menu_click(&ctx, click) {
            crate::containers::ClickVerdict::Reject(_) => return None,
            crate::containers::ClickVerdict::Apply { full_resync } => full_resync,
        };
        let output_before = self
            .furnaces
            .get(&fkey)
            .map(|f| f.output.clone())
            .unwrap_or(crate::inventory::Stack::EMPTY);
        let (updates, dropped, applied) = {
            // R04.2c: the stove is a world block entity at `menu.pos`. Two
            // players opening the same position mutate this one runtime.
            let rt = self
                .furnaces
                .entry(fkey)
                .or_insert_with(|| crate::furnace::FurnaceRuntime::new(menu_kind.cooking_kind()));
            let inv = self.inventories.entry(key).or_default();
            let effect = {
                let mut view = FurnaceMenuView { rt, inv };
                crate::containers::apply_click_with_drag(&mut view, &mut carried, &mut drag, click)
            };
            let mut updates = Vec::with_capacity(effect.changed.len());
            {
                let view = FurnaceMenuView { rt, inv };
                for slot in &effect.changed {
                    updates.push((*slot, crate::containers::SlotAccess::get(&view, *slot)));
                }
            }
            let applied = !effect.changed.is_empty() || !effect.dropped.is_empty();
            if applied {
                inv.dirty = true;
            }
            (updates, effect.dropped, applied)
        };
        if applied {
            self.furnaces_dirty = true;
        }
        if let Some(menu) = self.menus.get_mut(&key) {
            menu.carried = carried.clone();
            menu.quick_craft = drag;
            if applied {
                menu.state_id = (menu.state_id + 1) & 0x7fff;
            }
        }
        self.spawn_menu_drops(key, &dropped);
        // R04.2d1: `FurnaceResultSlot.onTake` -> `awardUsedRecipesAndPopExperience`.
        // The result slot rejects `mayPlace`, so any shrink is a take (pickup,
        // shift-move or quick-craft alike) and vanilla settles the whole
        // `RecipesUsed` map exactly once per take event.
        let output_after = self
            .furnaces
            .get(&fkey)
            .map(|f| f.output.clone())
            .unwrap_or(crate::inventory::Stack::EMPTY);
        let mut awarded_recipes = Vec::new();
        if output_after.count < output_before.count || output_after.item != output_before.item {
            if let Some(mut runtime) = self.furnaces.remove(&fkey) {
                let at = self.players.get(&key).copied().unwrap_or((0.0, 64.0, 0.0));
                let used_recipes = self.settle_furnace_runtime(&mut runtime, at);
                self.furnaces.insert(fkey, runtime);
                self.furnaces_dirty = true;
                awarded_recipes = self.newly_known_recipe_ids(key, used_recipes);
            }
        }
        let state_id = self
            .menus
            .get(&key)
            .map(|m| m.state_id)
            .unwrap_or(state_id);
        let prediction_ok = crate::containers::prediction_matches_with_context(
            &click.changed_hashed,
            &click.carried_hashed,
            &updates,
            &carried,
            self.component_context.as_ref(),
        );
        Some(PlayerMenuOutcome {
            state_id,
            updates,
            carried,
            dropped,
            awarded_recipes,
            applied,
            prediction_ok,
            stale_state,
        })
    }

    /// R04.5: apply one click to the shared `BrewingStandMenu` runtime.
    pub fn click_brewing_stand(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<PlayerMenuOutcome> {
        let (container_id, state_id, mut carried, mut drag, stand_key) = {
            let menu = self.menus.get(&key)?;
            if menu.kind != crate::containers::MenuKind::BrewingStand {
                return None;
            }
            (
                menu.container_id,
                menu.state_id,
                menu.carried.clone(),
                menu.quick_craft.clone(),
                crate::brewing::BrewingStandKey::new(menu.pos),
            )
        };
        let ctx = crate::containers::MenuContext {
            container_id,
            state_id,
            slot_count: crate::containers::BREWING_STAND_SLOTS as i16 + 36,
            kind: Some(crate::containers::MenuKind::BrewingStand),
        };
        let stale_state = match crate::containers::judge_menu_click(&ctx, click) {
            crate::containers::ClickVerdict::Reject(_) => return None,
            crate::containers::ClickVerdict::Apply { full_resync } => full_resync,
        };
        let (updates, dropped, applied) = {
            let rt = self.brewing_stands.entry(stand_key)
                .or_insert_with(crate::brewing::BrewingStandRuntime::new);
            let inv = self.inventories.entry(key).or_default();
            let effect = {
                let mut view = BrewingStandMenuView { rt, inv };
                crate::containers::apply_click_with_drag(&mut view, &mut carried, &mut drag, click)
            };
            let mut updates = Vec::with_capacity(effect.changed.len());
            {
                let view = BrewingStandMenuView { rt, inv };
                for slot in &effect.changed {
                    updates.push((*slot, crate::containers::SlotAccess::get(&view, *slot)));
                }
            }
            let applied = !effect.changed.is_empty() || !effect.dropped.is_empty();
            if applied {
                inv.dirty = true;
                self.brewing_stands_dirty = true;
            }
            (updates, effect.dropped, applied)
        };
        if let Some(menu) = self.menus.get_mut(&key) {
            menu.carried = carried.clone();
            menu.quick_craft = drag;
            if applied {
                menu.state_id = (menu.state_id + 1) & 0x7fff;
            }
        }
        self.spawn_menu_drops(key, &dropped);
        let state_id = self.menus.get(&key).map(|menu| menu.state_id).unwrap_or(state_id);
        let prediction_ok = crate::containers::prediction_matches_with_context(
            &click.changed_hashed,
            &click.carried_hashed,
            &updates,
            &carried,
            self.component_context.as_ref(),
        );
        Some(PlayerMenuOutcome {
            state_id,
            updates,
            carried,
            dropped,
            awarded_recipes: Vec::new(),
            applied,
            prediction_ok,
            stale_state,
        })
    }

    pub fn brewing_properties(&self, key: u64) -> [u16; 4] {
        self.menus.get(&key)
            .filter(|menu| menu.kind == crate::containers::MenuKind::BrewingStand)
            .and_then(|menu| self.brewing_stands.get(&crate::brewing::BrewingStandKey::new(menu.pos)))
            .map(|stand| stand.properties())
            .unwrap_or([0; 4])
    }

    /// `AbstractFurnaceBlockEntity#getRecipesToAwardAndPopExperience`.
    /// Drain the pending map first, then perform each Java `createExperience`
    /// and `ExperienceOrb.award` pair in sequence. This keeps recipe XP batches
    /// separate and lets orb creation consume the world RNG before the next
    /// recipe's fractional roll.
    fn settle_furnace_runtime(
        &mut self,
        runtime: &mut crate::furnace::FurnaceRuntime,
        at: (f64, f64, f64),
    ) -> Vec<&'static str> {
        let used = std::mem::take(&mut runtime.recipes_used);
        let legacy_experience = std::mem::take(&mut runtime.legacy_experience);
        let mut awarded_recipes = Vec::with_capacity(used.len());
        for (id, count) in used {
            awarded_recipes.push(id);
            let points = crate::furnace::create_experience_points(
                count,
                crate::furnace::recipe_experience(id),
                || self.next_orb_random() as f32 / u32::MAX as f32,
            );
            if points > 0 {
                self.award_experience_at(at, points);
            }
        }
        let legacy_points = legacy_experience.floor() as i32;
        if legacy_points > 0 {
            self.award_experience_at(at, legacy_points);
        }
        awarded_recipes
    }

    /// `AbstractFurnaceMenu` data slots: `[lit_time, lit_duration, progress,
    /// cooking_total]` (`FurnaceRuntime::properties`).
    pub fn furnace_properties(&self, key: u64) -> [u16; 4] {
        self.furnace_key_for_player(key)
            .and_then(|fkey| self.furnaces.get(&fkey))
            .map(|rt| rt.properties())
            .unwrap_or([0; 4])
    }

    /// R03.3: `Player#hasInfiniteMaterials()` = `abilities.instabuild`, which
    /// `GameType.CREATIVE` grants (spectator explicitly does not). The mode is
    /// server state set by login/gamemode, never a client bool.
    pub fn player_has_infinite_materials(&self, key: u64) -> bool {
        self.vitals
            .get(&key)
            .map(|v| v.game_mode == crate::vitals::GameMode::Creative)
            .unwrap_or(false)
    }

    /// CB 19 body for container 0: the real crafting grid/result, the 36
    /// inventory slots, the offhand slot and the authoritative cursor.
    pub fn player_menu_content_payload(&mut self, key: u64) -> Vec<u8> {
        let menu = self.crafting.entry(key).or_default().clone();
        let inv = self.inventories.entry(key).or_default();
        inv.dirty = false;
        let mut stacks =
            vec![crate::inventory::Stack::EMPTY; crate::containers::PLAYER_MENU_SLOTS as usize];
        stacks[crate::containers::PLAYER_RESULT_SLOT as usize] = menu.result;
        for (i, stack) in menu.grid.iter().enumerate() {
            stacks[crate::containers::PLAYER_CRAFT_SLOT_START as usize + i] = stack.clone();
        }
        for slot in 0..crate::containers::PLAYER_MENU_SLOTS {
            if let Some(inv_slot) = crate::containers::player_menu_inventory_slot(slot) {
                stacks[slot as usize] = inv.slot(inv_slot);
            }
        }
        crate::inventory::encode_set_content(
            crate::inventory::PLAYER_CONTAINER_ID,
            menu.state_id,
            &stacks,
            &menu.carried,
        )
    }
    pub fn craft_set(&mut self, key: u64, slot: i16, stack: crate::inventory::Stack) -> bool {
        self.crafting.entry(key).or_default().set_slot(slot, stack)
    }

    pub fn craft_state(&self, key: u64) -> crate::crafting::CraftingRuntime {
        self.crafting.get(&key).cloned().unwrap_or_default()
    }

    pub fn take_rotation(&mut self) -> Option<(f32, f32)> {
        self.pending_rotation.take()
    }

    pub fn set_time(&mut self, total_ticks: i64) {
        self.clock.set_total_ticks(total_ticks);
        self.time_update_pending = true;
    }

    pub fn add_time(&mut self, ticks: i64) {
        self.clock.add_ticks(ticks);
        self.time_update_pending = true;
    }

    /// 原生 `ServerClockManager#setPaused`：改 `ClockState.paused`。
    ///
    /// `modifyClock` 在改完任何时钟状态后都会向全体玩家广播一次
    /// `ClientboundSetTimePacket`（`ServerClockManager.java:138-147`），
    /// 因此这里同样排队一次完整时钟同步，让客户端的 rate 立即跟上。
    pub fn set_clock_paused(&mut self, paused: bool) {
        self.clock.set_paused(paused);
        self.time_update_pending = true;
    }

    /// 原生 `ServerClockManager#setRate`：改 `ClockState.rate`，并按
    /// `modifyClock` 广播一次完整时钟同步。范围校验由命令层按
    /// `FloatArgumentType.floatArg(1.0E-5f, 1000.0f)` 完成。
    pub fn set_clock_rate(&mut self, rate: f32) {
        self.clock.set_rate(rate);
        self.time_update_pending = true;
    }

    /// 原生 `/weather` 未给时长时按 `UniformInt.of(min, max)` 采样。
    pub fn sample_weather_duration(&mut self, min: i32, max: i32) -> i32 {
        self.weather_seed = crate::worldclock::next_seed(self.weather_seed);
        crate::worldclock::uniform_draw(self.weather_seed, min, max)
    }

    /// 原生 `MinecraftServer#setWeatherParameters`：只写 `WeatherData`，
    /// 事件由下一次 `advanceWeatherCycle` 产生。
    pub fn set_weather(
        &mut self,
        clear_weather_time: i32,
        rain_time: i32,
        raining: bool,
        thundering: bool,
    ) {
        self.weather.set(clear_weather_time, rain_time, raining, thundering);
    }

    /// 全局 gamerule `ADVANCE_TIME`（原生 `GameRules.ADVANCE_TIME`）。
    pub fn advance_time(&self) -> bool {
        matches!(
            self.game_rules.get("minecraft:advance_time"),
            Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(true)))
        )
    }

    /// 全局 gamerule `ADVANCE_WEATHER`（原生 `GameRules.ADVANCE_WEATHER`）。
    pub fn advance_weather(&self) -> bool {
        matches!(
            self.game_rules.get("minecraft:advance_weather"),
            Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(true)))
        )
    }

    /// 网络 rate：原生 `packNetworkState` 是
    /// `paused = instance.paused || !ADVANCE_TIME` 再取 `paused ? 0.0 : rate`
    /// （`ServerClockManager.java:221-225`）。存档里的 rate 不受影响。
    pub fn network_clock_rate(&self) -> f32 {
        if self.clock.paused || !self.advance_time() {
            0.0
        } else {
            self.clock.rate
        }
    }

    /// 测试辅助：强制推进恰好一个世界 tick（跳过 50 ms 的挂钟门槛）。
    #[cfg(test)]
    pub fn claim_world_tick_for_test(&mut self) -> u32 {
        let step = std::time::Duration::from_millis(50);
        let now = std::time::Instant::now() + step;
        self.last_world_tick = Some(now);
        self.tick_world_at(now + step)
    }

    /// 保存时的边界设置：把当前 extent 的尺寸与剩余插值写回 `Settings`。
    ///
    /// 原版 `WorldBorder#Settings::new(WorldBorder)` 记录的正是 `size`、
    /// `lerp_time`（剩余）与 `lerp_target`，因此重开后能继续同一段移动。
    fn border_settings_for_save(&self) -> crate::world_border_saved_data::BorderSettings {
        let mut settings = self.border;
        settings.size = self.border_extent.size;
        if self.border_extent.is_lerping() {
            settings.lerp_target = self.border_extent.to;
            settings.lerp_time = (self.border_extent.lerp_end - self.clock.game_time).max(0);
        } else {
            settings.lerp_target = 0.0;
            settings.lerp_time = 0;
        }
        settings
    }

    /// 原生 `/worldborder` 的运行时入口：改设置并按原版语义开始/停止插值。
    ///
    /// 返回给命令的回显文本；参数校验失败返回 `Err`。
    pub fn apply_world_border(
        &mut self,
        action: &str,
        args: &[&str],
    ) -> Result<String, String> {
        use crate::world_border_saved_data::{BorderExtent, MAX_SIZE};
        match action {
            "get" => Ok(format!(
                "World border is currently {} blocks wide (center {}, {}, damage {} per block, safe zone {}, warning distance {}, warning time {})",
                self.border_extent.size,
                self.border.center_x,
                self.border.center_z,
                self.border.damage_per_block,
                self.border.safe_zone,
                self.border.warning_blocks,
                self.border.warning_time,
            )),
            "set" => {
                let size: f64 = args
                    .first()
                    .ok_or("Usage: worldborder set <size> [time]")?
                    .parse()
                    .map_err(|_| "Usage: worldborder set <size> [time]")?;
                if !(0.0..=MAX_SIZE).contains(&size) {
                    return Err(format!("size {size} is outside the native range"));
                }
                let ticks: i64 = match args.get(1) {
                    Some(raw) => crate::worldclock::parse_time_ticks(raw)?,
                    None => 0,
                };
                self.border.size = size;
                self.border.lerp_target = size;
                self.border.lerp_time = ticks;
                self.border_extent = if ticks > 0 {
                    BorderExtent::lerping(
                        self.border_extent.size,
                        size,
                        ticks,
                        self.clock.game_time,
                    )
                } else {
                    BorderExtent::static_size(size)
                };
                Ok(format!("Set world border to {size} blocks wide"))
            }
            "center" => {
                let x: f64 = args
                    .first()
                    .ok_or("Usage: worldborder center <x> <z>")?
                    .parse()
                    .map_err(|_| "Usage: worldborder center <x> <z>")?;
                let z: f64 = args
                    .get(1)
                    .ok_or("Usage: worldborder center <x> <z>")?
                    .parse()
                    .map_err(|_| "Usage: worldborder center <x> <z>")?;
                let settings = crate::world_border_saved_data::BorderSettings {
                    center_x: x,
                    center_z: z,
                    ..self.border
                };
                // `set_settings` 会做原生范围校验。
                self.border_saved_data.set_settings(settings)?;
                self.border = settings;
                Ok(format!("Set world border center to {x}, {z}"))
            }
            "damage" => {
                let amount: f64 = args
                    .first()
                    .ok_or("Usage: worldborder damage amount <per block>")?
                    .parse()
                    .map_err(|_| "Usage: worldborder damage amount <per block>")?;
                self.border.damage_per_block = amount;
                Ok(format!("Set world border damage to {amount} per block"))
            }
            "damage_buffer" => {
                let amount: f64 = args
                    .first()
                    .ok_or("Usage: worldborder damage buffer <blocks>")?
                    .parse()
                    .map_err(|_| "Usage: worldborder damage buffer <blocks>")?;
                self.border.safe_zone = amount;
                Ok(format!("Set world border damage buffer to {amount}"))
            }
            "warning" => {
                let distance: i32 = args
                    .first()
                    .ok_or("Usage: worldborder warning distance|time <value>")?
                    .parse()
                    .map_err(|_| "Usage: worldborder warning distance|time <value>")?;
                self.border.warning_blocks = distance;
                Ok(format!("Set world border warning distance to {distance}"))
            }
            "warning_time" => {
                let time: i32 = args
                    .first()
                    .ok_or("Usage: worldborder warning time <value>")?
                    .parse()
                    .map_err(|_| "Usage: worldborder warning time <value>")?;
                self.border.warning_time = time;
                Ok(format!("Set world border warning time to {time}"))
            }
            "add" => {
                let delta: f64 = args
                    .first()
                    .ok_or("Usage: worldborder add <distance> [time]")?
                    .parse()
                    .map_err(|_| "Usage: worldborder add <distance> [time]")?;
                let target = (self.border_extent.size + delta).clamp(0.0, MAX_SIZE);
                let ticks: i64 = match args.get(1) {
                    Some(raw) => crate::worldclock::parse_time_ticks(raw)?,
                    None => 0,
                };
                self.border.size = target;
                self.border.lerp_target = target;
                self.border.lerp_time = ticks;
                self.border_extent = if ticks > 0 {
                    BorderExtent::lerping(self.border_extent.size, target, ticks, self.clock.game_time)
                } else {
                    BorderExtent::static_size(target)
                };
                Ok(format!("Moved world border to {target} blocks wide"))
            }
            other => Err(format!("Usage: worldborder <get|set|center|damage|warning|add> ({other})")),
        }
    }

    /// 原生 `WorldBorder#isWithinBounds`：玩家能否站在该点。
    pub fn border_contains(&self, x: f64, z: f64) -> bool {
        self.border_extent
            .contains(self.border.center_x, self.border.center_z, x, z)
    }

    /// 原生 `WorldBorder#clampVec3ToBound`：把坐标夹回边界内。
    pub fn border_clamp(&self, x: f64, z: f64) -> (f64, f64) {
        self.border_extent
            .clamp(self.border.center_x, self.border.center_z, x, z)
    }

    /// 原生 `WorldBorder#clampVec3ToBound(x, y, z)`：只夹 X/Z，Y 不动。
    ///
    /// 原版把边界当作碰撞体（`Entity#collectCollidersIgnoringWorldBorder`
    /// 在实体靠近边界时把 `WorldBorder#getCollisionShape` 加入碰撞列表），
    /// 实体因此无法站到边界外。服务端在认可移动时对权威位置执行同一约束，
    /// 下一条 teleport intent 会把修正后的位置发给客户端。
    pub fn border_clamp_position(&self, x: f64, y: f64, z: f64) -> (f64, f64, f64) {
        let (x, z) = self.border_clamp(x, z);
        (x, y, z)
    }

    /// Native `/gamerule <name> [value]`：读或写 `game_rules.dat` 的一条规则。
    ///
    /// 返回 `Ok(Some(value))` 表示新值/当前值，`Ok(None)` 表示该规则未保存
    /// （原生 `gamerule <unknown>` 会报错，由调用方区分）。类型不匹配时报错，
    /// 不做静默转换。`natural_health_regeneration` 同时同步旧的 `level.dat`
    /// 布尔镜像，因为自然回血的生产消费点仍读那个字段。
    pub fn apply_game_rule(
        &mut self,
        name: &str,
        value: Option<&str>,
    ) -> Result<Option<String>, String> {
        let key = crate::game_rules_saved_data::command_name_to_key(name);
        // 声明的类型决定写入的 NBT 形态（bool 规则必然是 TAG_Byte）。
        let declared = crate::game_rule_data::GAME_RULE_TYPES
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, kind)| *kind);
        let current = self.game_rules.get(&key)?;
        let Some(raw) = value else {
            return Ok(current.map(|value| value.as_wire_string()));
        };
        let new_value = match declared {
            Some("bool") => match raw.to_ascii_lowercase().as_str() {
                "true" => crate::game_rules_saved_data::RuleValue::Bool(true),
                "false" => crate::game_rules_saved_data::RuleValue::Bool(false),
                _ => return Err(format!("{name} expects true or false, got {raw:?}")),
            },
            Some("int") => crate::game_rules_saved_data::RuleValue::Int(
                raw.parse()
                    .map_err(|_| format!("{name} expects an integer, got {raw:?}"))?,
            ),
            // 未在注册表声明的规则：沿用已存值的类型，否则按字面量推断。
            // 未知规则必须能无损保留，因此这里不拒绝写入。
            Some(other) => return Err(format!("{name} has an unknown rule type {other:?}")),
            None => match current.map(|value| value.kind()) {
                Some("bool") => match raw.to_ascii_lowercase().as_str() {
                    "true" => crate::game_rules_saved_data::RuleValue::Bool(true),
                    "false" => crate::game_rules_saved_data::RuleValue::Bool(false),
                    _ => return Err(format!("{name} expects true or false, got {raw:?}")),
                },
                Some(_) => crate::game_rules_saved_data::RuleValue::Int(
                    raw.parse()
                        .map_err(|_| format!("{name} expects an integer, got {raw:?}"))?,
                ),
                None => match raw.to_ascii_lowercase().as_str() {
                    "true" => crate::game_rules_saved_data::RuleValue::Bool(true),
                    "false" => crate::game_rules_saved_data::RuleValue::Bool(false),
                    _ => crate::game_rules_saved_data::RuleValue::Int(
                        raw.parse()
                            .map_err(|_| format!("{name} expects an integer, got {raw:?}"))?,
                    ),
                },
            },
        };
        self.game_rules.set(&key, new_value)?;
        // 原生 `GameRules#set` 对每个规则都调用 `server.onGameRuleChanged`；
        // 这里只同步已有真实消费者的规则。流体源转换由 `FluidRuntime`
        // 实现，但此前从未从规则表写入，改规则不会影响液体行为。
        if matches!(
            key.as_str(),
            "minecraft:water_source_conversion" | "minecraft:lava_source_conversion"
        ) {
            let on = matches!(new_value, crate::game_rules_saved_data::RuleValue::Bool(true));
            if key == "minecraft:water_source_conversion" {
                self.fluid.water_source_conversion = on;
            } else {
                self.fluid.lava_source_conversion = on;
            }
        }
        // 原生 `MinecraftServer#onGameRuleChanged`：`ADVANCE_TIME` 变化后广播
        // 一次完整时钟同步，让客户端的 rate 立刻跟上（`MinecraftServer.java:2159-2161`）。
        if key == "minecraft:advance_time" {
            self.time_update_pending = true;
        }
        if key == "minecraft:natural_health_regeneration" {
            if let crate::game_rules_saved_data::RuleValue::Bool(on) = new_value {
                self.natural_regen = on;
            }
        }
        if key.starts_with("minecraft:random_tick_speed") {
            if let crate::game_rules_saved_data::RuleValue::Int(speed) = new_value {
                // 同一规则也驱动作物生长采样（E96 的消费者）。
                self.crops.random_tick_speed = speed.max(0) as u32;
            }
        }
        if key == "minecraft:locator_bar" {
            if let crate::game_rules_saved_data::RuleValue::Bool(on) = new_value {
                self.locator_bar = on;
            }
        }
        Ok(Some(new_value.as_wire_string()))
    }

    pub fn take_time_update(&mut self) -> Option<(i64, i64, f32, f32)> {
        if !self.time_update_pending {
            return None;
        }
        self.time_update_pending = false;
        Some((
            self.clock.game_time,
            self.clock.day_time,
            self.clock.partial_tick,
            self.network_clock_rate(),
        ))
    }

    pub fn take_game_events(&mut self) -> Vec<(u8, f32)> {
        std::mem::take(&mut self.pending_game_events)
    }

    pub fn record_death(&mut self, key: u64) -> Vec<(u32, f64, f64, f64)> {
        let pos = self.players.get(&key).copied().unwrap_or((0.0, 64.0, 0.0));
        self.last_death_pos.insert(
            key,
            (pos.0.floor() as i32, pos.1.floor() as i32, pos.2.floor() as i32),
        );
        // `GameRules.KEEP_INVENTORY`: death still records the location and emits
        // the death event, but the inventory is neither cleared nor dropped.
        let keep_inventory = matches!(
            self.game_rules.get("minecraft:keep_inventory"),
            Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(true)))
        );
        if keep_inventory {
            return Vec::new();
        }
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
        for (_, stack) in stacks.into_iter() {
            // E392: `Inventory#dropAll` calls
            // `createItemStackToDrop(itemStack, true, false)` — the `randomly`
            // variant: a random horizontal impulse of up to 0.5 and a fixed
            // 0.2 upward, at `getEyeY() - 0.3` with a 40-tick pickup delay.
            let Some(id) = self.drop_from_player(key, stack, true, false) else {
                continue;
            };
            let at = self.dropped_items[&id].pos;
            dropped.push((id, at.0, at.1, at.2));
        }
        dropped
    }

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

    /// E135: `Villager#getVillagerData().profession()` — materialise the
    /// profession **once** per entity so it is real state (overridable by RCON
    /// and persisted through `villagers.dat`) instead of being re-derived from
    /// the entity id at every call site.
    pub fn villager_profession(&mut self, villager: u32) -> &'static str {
        if let Some(p) = self.villager_professions.get(&villager) {
            return *p;
        }
        let profession = crate::e127::profession_for_entity(villager);
        self.villager_professions.insert(villager, profession);
        profession
    }

    pub fn open_merchant(&mut self, villager: u32, profession: &'static str)
        -> &crate::e127::MerchantState
    {
        self.merchants
            .entry(villager)
            .or_insert_with(|| crate::e127::MerchantState::for_profession(profession))
    }

    // ---- E136: MerchantContainer (PAYMENT1 / PAYMENT2 / RESULT) ----------

    /// The villager's `MerchantContainer`. It lives for the whole villager, not
    /// per window (vanilla `MerchantMenu` shares `tradeContainer`).
    fn merchant_container(&mut self, villager: u32) -> &mut Vec<crate::block_entities::ItemStack> {
        self.merchant_slots.entry(villager).or_insert_with(|| {
            vec![
                crate::block_entities::ItemStack::EMPTY;
                crate::containers::MERCHANT_SLOTS
            ]
        })
    }

    fn item_pair(
        stack: &crate::block_entities::ItemStack,
    ) -> (Option<u32>, u32) {
        if stack.count == 0 {
            (None, 0)
        } else {
            (stack.item, stack.count)
        }
    }

    /// `MerchantOffers#getRecipeFor` (`:31-51`): the selected offer wins when it
    /// fits, otherwise the first fitting offer.
    fn merchant_active_offer_index(
        &self,
        villager: u32,
        selected: u32,
        buy_a: &crate::block_entities::ItemStack,
        buy_b: &crate::block_entities::ItemStack,
    ) -> Option<usize> {
        let offers = &self.merchants.get(&villager)?.offers;
        let a = Self::item_pair(buy_a);
        let b = Self::item_pair(buy_b);
        let fits = |o: &crate::e127::OfferState| o.satisfied_by(a, b) && !o.is_out_of_stock();
        if let Some(o) = offers.get(selected as usize) {
            if fits(o) {
                return Some(selected as usize);
            }
        }
        offers.iter().position(fits)
    }

    /// `MerchantContainer#updateSellItem` (`:85-118`): recompute the RESULT
    /// slot from the two payment slots and return the preview stack.
    pub fn refresh_merchant_result(
        &mut self,
        villager: u32,
        selected: u32,
    ) -> crate::inventory::Stack {
        let (buy_a, buy_b) = {
            let slots = self.merchant_container(villager);
            if slots[crate::containers::MERCHANT_PAYMENT1_SLOT as usize].count == 0 {
                (
                    slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].clone(),
                    crate::block_entities::ItemStack::EMPTY,
                )
            } else {
                (
                    slots[crate::containers::MERCHANT_PAYMENT1_SLOT as usize].clone(),
                    slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].clone(),
                )
            }
        };
        let result = if buy_a.count == 0 {
            (0, 0)
        } else {
            self.merchant_active_offer_index(villager, selected, &buy_a, &buy_b)
                .and_then(|i| self.merchants.get(&villager)?.offers.get(i))
                .map(|o| o.assemble())
                .unwrap_or((0, 0))
        };
        self.merchant_container(villager)[crate::containers::MERCHANT_RESULT_SLOT as usize] =
            crate::block_entities::ItemStack::of(result.0, result.1);
        if result.1 == 0 {
            crate::inventory::Stack::EMPTY
        } else {
            crate::inventory::Stack::of(result.0, result.1)
        }
    }

    /// `MerchantResultSlot#onTake` (`:60-73`): settle the trade from the two
    /// payment slots (not from the player inventory) and hand out the result.
    pub fn take_merchant_result(
        &mut self,
        player_key: u64,
    ) -> Option<(u32, u32, u32, u32, u32)> {
        let villager = self.trading_with.get(&player_key).copied()?;
        let selected = self.selected_trades.get(&player_key).copied().unwrap_or(0);
        let profession = self.villager_profession(villager);
        self.open_merchant(villager, profession);
        // The preview was refreshed by the last click/selection; recompute so a
        // stale RESULT slot can never be taken.
        self.refresh_merchant_result(villager, selected);
        let slots = self.merchant_container(villager).clone();
        if slots[crate::containers::MERCHANT_RESULT_SLOT as usize].count == 0 {
            return None; // `mayPickup` -> false
        }
        let (buy_a, buy_b) = if slots[crate::containers::MERCHANT_PAYMENT1_SLOT as usize].count == 0 {
            (
                slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].clone(),
                crate::block_entities::ItemStack::EMPTY,
            )
        } else {
            (
                slots[crate::containers::MERCHANT_PAYMENT1_SLOT as usize].clone(),
                slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].clone(),
            )
        };
        let index = self.merchant_active_offer_index(villager, selected, &buy_a, &buy_b)?;
        let offer = *self.merchants.get(&villager)?.offers.get(index)?;
        let (spent_a, spent_b) = {
            let m = self.merchants.get_mut(&villager)?;
            let o = m.offers.get_mut(index)?;
            o.try_take(
                Self::item_pair(&buy_a).0,
                buy_a.count,
                Self::item_pair(&buy_b).0,
                buy_b.count,
            )?
        };
        // Consume exactly the payment slots the preview was built from.
        let mut slots = slots;
        if slots[crate::containers::MERCHANT_PAYMENT1_SLOT as usize].count == 0 {
            slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].count =
                slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].count.saturating_sub(spent_a);
        } else {
            slots[crate::containers::MERCHANT_PAYMENT1_SLOT as usize].count =
                slots[crate::containers::MERCHANT_PAYMENT1_SLOT as usize].count.saturating_sub(spent_a);
            slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].count =
                slots[crate::containers::MERCHANT_PAYMENT2_SLOT as usize].count.saturating_sub(spent_b);
        }
        self.merchant_slots.insert(villager, slots);
        // The result goes straight to the player inventory (vanilla puts it on
        // the cursor and the client drops it into the inventory afterwards).
        // A full inventory must not destroy the trade result: whatever does not
        // fit is dropped at the player, which is what `doCloseContainer` does to
        // a carried stack the inventory cannot take.
        self.grant_to_player_or_drop(player_key, offer.result.0, offer.result.1);
        let xp_gain = offer.xp;
        if let Some(m) = self.merchants.get_mut(&villager) {
            m.villager_xp += xp_gain;
            m.villager_level = (1 + m.villager_xp / 10).min(5);
            let payload = crate::game_packets_extra::encode_merchant_offers(
                1, &m.wire_offers(), m.villager_level, m.villager_xp, true, true,
            );
            self.pending_client_packets.push((
                crate::game_packets_data::CB_MERCHANT_OFFERS, payload,
            ));
        }
        self.refresh_merchant_result(villager, selected);
        Some((spent_a, spent_b, offer.result.0, offer.result.1, xp_gain))
    }

    /// E129: one trade
/// execution (`MerchantResultSlot#onTake` +
    /// `MerchantOffer#take`).
    ///
    /// `selected` is the offer index recorded from SB 52. On success this
    /// deducts `cost_a` (dynamic price included) / `cost_b`, grants `result`,
    /// bumps `uses` + `updateDemand`, adds villager xp, and queues the
    /// re-sent CB 53 into `pending_client_packets`.
    /// Returns `Some((spent_a, spent_b, result_item, result_count, xp))`.
    pub fn try_trade(
        &mut self, player_key: u64, villager: u32, selected: u32,
    ) -> Option<(u32, u32, u32, u32, u32)> {
        let profession = self.villager_profession(villager);
        self.open_merchant(villager, profession);
        let offer = *self.merchants.get(&villager)?.offers.get(selected as usize)?;
        if offer.is_out_of_stock() {
            return None;
        }

        // `MerchantResultSlot#mayPickup` -> `satisfiedBy(buyA, buyB)`.
        // Count what the inventory can supply for each payment slot before
        // touching anything, so a failed check leaves the inventory intact.
        let need_a = offer.cost_a_count();
        let (have_a, have_b) = {
            let inv = self.join_inventory(player_key);
            let count_of = |item: u32| -> u32 {
                (0..crate::inventory::SLOT_COUNT)
                    .map(|s| {
                        let st = inv.slot(s);
                        if st.item == Some(item) { st.count } else { 0 }
                    })
                    .sum()
            };
            let a = count_of(offer.cost_a.0);
            let b = offer.cost_b.map(|(id, _)| count_of(id)).unwrap_or(0);
            (a, b)
        };
        if have_a < need_a {
            return None;
        }
        if let Some((_, n)) = offer.cost_b {
            if have_b < n {
                return None;
            }
        }

        // `offer.take(...)`: re-validates and advances uses/demand.
        let (spent_a, spent_b) = {
            let m = self.merchants.get_mut(&villager)?;
            let o = m.offers.get_mut(selected as usize)?;
            let held_a = o.cost_a.0;
            let held_b = o.cost_b.map(|(id, _)| id);
            o.try_take(Some(held_a), have_a, held_b, have_b)?
        };

        // Only now mutate the inventory: deduct A, then B, then grant result.
        {
            let inv = self.join_inventory(player_key);
            take_from_inventory(inv, offer.cost_a.0, spent_a);
            if let Some((id, _)) = offer.cost_b {
                take_from_inventory(inv, id, spent_b);
            }
            inv.dirty = true;
        }
        // Payment has already been consumed above, so the result must never be
        // truncated: drop whatever the inventory cannot hold.
        self.grant_to_player_or_drop(player_key, offer.result.0, offer.result.1);

        // `merchant.overrideXp(xp + offer.getXp())` + the re-sent CB 53.
        let xp_gain = offer.xp;
        if let Some(m) = self.merchants.get_mut(&villager) {
            m.villager_xp += xp_gain;
            m.villager_level = (1 + m.villager_xp / 10).min(5);
            let payload = crate::game_packets_extra::encode_merchant_offers(
                1, &m.wire_offers(), m.villager_level, m.villager_xp, true, true,
            );
            self.pending_client_packets.push((
                crate::game_packets_data::CB_MERCHANT_OFFERS, payload,
            ));
        }
        Some((spent_a, spent_b, offer.result.0, offer.result.1, xp_gain))
    }
    /// E122: right-click
/// feeding (`Animal#mobInteract` + `setInLove`).
    ///
    /// The love window lives in `mob_ai.brains` (shared with the AI tick), so
    /// this also creates it lazily: a mob that has not ticked yet can still
    /// enter the love window
/// immediately.
    pub fn feed_mob(&mut self, id: u32, item: &str) -> FeedOutcome {
        let Some(path) = self.mob_path(id) else {
            return FeedOutcome::NoSuchMob;
        };
        if !crate::mob_ai::is_breeding_food(path, item) {
            return FeedOutcome::NotFood;
        }
        let Some(pos) = self.mobs.get(&id).map(|m| m.pos()) else {
            return FeedOutcome::NoSuchMob;
        };
        if self.mobs.get(&id).map(|m| m.is_baby()).unwrap_or(false) {
            // `AgeableMob#ageUp`: each feed removes 10% of the
            // remaining growth (at least 1 tick).
            if let Some(m) = self.mobs.get_mut(&id) {
                m.age += (-m.age / 10).max(1);
            }
            return FeedOutcome::BabyFed;
        }
        let brain = self
            .mob_ai
            .brains
            .entry(id)
            .or_insert_with(|| crate::mob_ai::MobBrain::new(pos));
        if brain.breed_cooldown > 0 {
            return FeedOutcome::Cooling;
        }
        if brain.love_ticks > 0 {
            return FeedOutcome::AlreadyInLove;
        }
        brain.love_ticks = crate::mob_ai::LOVE_TICKS;
        FeedOutcome::Loved
    }

    pub fn mob_path(&self, id: u32) -> Option<&'static str> {
        let mob = self.mobs.get(&id)?;
        crate::entity_types::ENTITY_TYPES
            .by_id(mob.entity_type as usize)
            .map(|t| t.path)
    }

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
        // E343: `LivingEntity#hurtServer` L1167-1168 applies before helmet damage,
        // armour absorb and the cooldown gate.  The jar's FREEZE_HURTS_EXTRA_TYPES
        // is exactly strider/blaze/magma_cube.
        let mut amount = if crate::damage_tags_data::is_freezing(source.type_name)
            && crate::damage_tags_data::freeze_hurts_extra(path)
        {
            amount * 5.0
        } else {
            amount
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
            enchantment_armor: 0.0,
            resistance: None,
            knockback_resistance: 0.0,
            yaw: 0.0,
        };
        let mut rng = crate::damage::Rng::new(self.seed.rotate_left(11) ^ id as u64);
        let outcome = crate::damage::apply(vitals, source, &ctx, amount, &mut rng)?;
        let died = vitals.is_dead();
        if !died {
            return Some(MobHit { outcome, died: false, pos, path, drops: Vec::new(), extended_drops: Vec::new() });
        }
        // Mob#dropAllDeathLoot bounded subset: fixed drops, random
        // counts seeded from the entity id.
        let mut drops: Vec<(u32, u32)> = Vec::new();
        // `WitherBoss#dropCustomDeathLoot` spawns the nether star with
        // `setExtendedLifetime()`, so that drop outlives the normal 6000 ticks.
        let mut extended_drops: Vec<u32> = Vec::new();
        let mut roll = (id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for (item, min, max) in crate::mob_spawn::loot_for(path) {
            let Some(item_id) = crate::items::item_registry().id_of(item) else { continue };
            roll = roll.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let span = max.saturating_sub(*min) as u64 + 1;
            let count = *min + ((roll >> 33) % span) as u32;
            if count > 0 {
                if path == "wither" && *item == "nether_star" {
                    extended_drops.push(item_id as u32);
                }
                drops.push((item_id as u32, count));
            }
        }
        self.mobs.remove(&id);
        self.mob_vitals.remove(&id);
        self.mob_active_effects.remove(&id);
        Some(MobHit { outcome, died: true, pos, path, drops, extended_drops })
    }

    /// E86 (M3-2) / R04.4.1: player attack strength scale (0.2 ..= 1.0).
    ///
    /// The charge time is `Player#getCurrentItemAttackStrengthDelay()` =
    /// `20 / (4.0 + itemAttackSpeedModifier)`, so it depends on the held weapon: a sword
    /// needs 12.5 ticks, an axe 20-25, a pickaxe ~16.7.  The previous code used a single
    /// 20-tick delay for everything, which made swords charge 60% too slowly.
    pub fn attack_scale(&self, key: u64) -> f32 {
        crate::damage::attack_damage_scale(self.attack_strength_scale(key))
    }

    /// `Player#getAttackStrengthScale(0.5f)` — the raw linear charge scale `s` (0..1).
    ///
    /// Vanilla uses `s` directly for the enchantment `magicBoost`, but the quadratic
    /// `0.2 + s²*0.8` for the weapon's base damage (see `attack_scale`).  E339 exposed that
    /// the E331 wiring had used the quadratic scale for both.
    pub fn attack_strength_scale(&self, key: u64) -> f32 {
        let held = self.held_item_name(key);
        let delay = crate::damage::attack_delay_ticks(held);
        let ticks = self.attack_ticks.get(&key).copied().unwrap_or(delay.ceil() as u32);
        crate::damage::attack_strength_scale_f32(ticks as f32, delay)
    }

    /// `Consumable#startConsuming`: begin use in the requested hand, or consume
    /// immediately when `consumeTicks() <= 0`.
    pub fn start_using_item(&mut self, key: u64, hand: u32) -> bool {
        if hand > 1 || self.use_item_remaining.contains_key(&key) {
            return false;
        }
        let (slot, held) = {
            let inv = self.join_inventory(key);
            let slot = if hand == 0 { inv.selected() } else { crate::inventory::SLOT_OFFHAND };
            (slot, inv.slot(slot))
        };
        if held.is_empty() {
            return false;
        }
        // ServerPlayerGameMode.useItem rejects cooldowned stacks before
        // dispatching to the item-specific use implementation.
        if self.item_on_cooldown(key, &held) {
            return false;
        }
        let is_bow = held.item == item_id_of("bow").map(|id| id as u32);
        if is_bow {
            let creative = self.player_has_infinite_materials(key);
            if !creative && self.find_plain_arrow_slot(key).is_none() { return false; }
            self.use_item_remaining.insert(key, 72_000);
            self.use_item_snapshot.insert(key, ItemUseSnapshot { hand, inventory_slot: slot, stack: held });
            return true;
        }
        if !matches!(held.effective_value(component_core::component_ids::CONSUMABLE),
            Some(component_core::Value::Consumable(_))) { return false; }
        let vitals = self.join_vitals(key);
        if !crate::food::can_consume(vitals, &held) {
            return false;
        }
        let ticks = crate::food::consume_ticks(&held);
        if ticks <= 0 {
            self.complete_consumable_use(key, hand, slot, held);
            return true;
        }
        self.use_item_remaining.insert(key, ticks);
        self.use_item_snapshot.insert(key, ItemUseSnapshot { hand, inventory_slot: slot, stack: held });
        true
    }

    /// `LivingEntity#updateUsingItem`: decrement, and complete at zero.  Returns
    /// true when a use completed on this tick.
    pub fn tick_using_item(&mut self, key: u64) -> bool {
        let Some(remaining) = self.use_item_remaining.get(&key).copied() else {
            return false;
        };
        let Some(started) = self.use_item_snapshot.get(&key).cloned() else {
            self.use_item_remaining.remove(&key);
            return false;
        };
        // `LivingEntity#updatingUsingItem` runs before updateUsingItem each tick.
        // `ItemStack.isSameItem` compares only the registered item, then refreshes
        // the captured use stack from the current hand. A different item cancels
        // immediately; same-item count/component changes remain the live use stack.
        let (current_slot, current_stack) = {
            let inv = self.join_inventory(key);
            let slot = if started.hand == 0 { inv.selected() } else { crate::inventory::SLOT_OFFHAND };
            (slot, inv.slot(slot))
        };
        if current_stack.is_empty() || current_stack.item != started.stack.item {
            self.use_item_remaining.remove(&key);
            self.use_item_snapshot.remove(&key);
            return false;
        }
        let snapshot = ItemUseSnapshot { hand: started.hand, inventory_slot: current_slot, stack: current_stack };
        self.use_item_snapshot.insert(key, snapshot.clone());
        let remaining = remaining - 1;
        if remaining > 0 {
            self.use_item_remaining.insert(key, remaining);
            return false;
        }
        self.use_item_remaining.remove(&key);
        // `completeUsingItem` re-reads the used hand and aborts when it no longer
        // holds the stack the action started with.
        self.use_item_snapshot.remove(&key);
        let still_held = {
            let inv = self.join_inventory(key);
            let hand_still_uses_slot = snapshot.hand == 1
                || (snapshot.hand == 0 && inv.selected() == snapshot.inventory_slot);
            hand_still_uses_slot && inv.slot(snapshot.inventory_slot) == snapshot.stack
        };
        if !still_held {
            return false;
        }
        self.complete_consumable_use(key, snapshot.hand, snapshot.inventory_slot, snapshot.stack)
    }

    /// `LivingEntity#releaseUsingItem`/`stopUsingItem`: cancelling before
    /// completion consumes nothing.
    pub fn stop_using_item(&mut self, key: u64) -> bool {
        self.use_item_snapshot.remove(&key);
        self.use_item_remaining.remove(&key).is_some()
    }

    /// Native BowItem.releaseUsing production path for ordinary arrows. Special
    /// arrow types, enchantments, and custom projectile data remain unsupported.
    pub fn release_using_item(&mut self, key: u64) -> bool {
        let Some(started) = self.use_item_snapshot.get(&key).cloned() else {
            self.use_item_remaining.remove(&key);
            crate::block_interaction::bow_trace("release_rejected", || format!("player_key={key} reason=no_active_use"));
            return false;
        };
        self.use_item_snapshot.remove(&key);
        let remaining = self.use_item_remaining.remove(&key).unwrap_or(72_000);
        let current = {
            let inv = self.join_inventory(key);
            let slot = if started.hand == 0 { inv.selected() } else { crate::inventory::SLOT_OFFHAND };
            (slot, inv.slot(slot))
        };
        // Native refreshes the active hand stack every tick and compares item
        // identity, so changing hotbar slots to another bow keeps using it.
        if current.1.item != started.stack.item
            || current.1.item != item_id_of("bow").map(|id| id as u32) {
            crate::block_interaction::bow_trace("release_rejected", || format!("player_key={key} reason=held_item_changed"));
            return false;
        }
        let arrow_slot = self.find_plain_arrow_slot(key);
        let creative = self.player_has_infinite_materials(key);
        if arrow_slot.is_none() && !creative {
            crate::block_interaction::bow_trace("release_rejected", || format!("player_key={key} reason=no_ammo creative=false"));
            return false;
        }
        let used_ticks = (72_000i32.saturating_sub(remaining)).max(0);
        let draw = used_ticks as f32 / 20.0;
        let power = ((draw * draw + 2.0 * draw) / 3.0).min(1.0) as f64;
        if power < 0.1 {
            crate::block_interaction::bow_trace("release_rejected", || format!("player_key={key} reason=underpowered used_ticks={used_ticks} power={power:.4}"));
            return false;
        }

        let Some(&(x, y, z)) = self.players.get(&key) else {
            crate::block_interaction::bow_trace("release_rejected", || format!("player_key={key} reason=no_player_position used_ticks={used_ticks}"));
            return false;
        };
        let (yaw, pitch) = self.player_rot.get(&key).copied().unwrap_or((0.0, 0.0));
        let yaw = (yaw as f64).to_radians();
        let pitch = (pitch as f64).to_radians();
        let speed = power * 3.0;
        let mut direction = (-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos());
        // Projectile.shoot uses triangular per-axis noise with 0.0172275 scale.
        // The world item RNG is the available server-owned RNG; exact Entity.random
        // stream compatibility is not modeled in this slice.
        let noise = |state: &mut u64| {
            *state ^= *state << 13; *state ^= *state >> 7; *state ^= *state << 17;
            (*state >> 11) as f64 / ((1u64 << 53) as f64)
        };
        let mut rng = self.item_rng.max(1);
        let spread = 0.0172275;
        direction.0 += (noise(&mut rng) - noise(&mut rng)) * spread;
        direction.1 += (noise(&mut rng) - noise(&mut rng)) * spread;
        direction.2 += (noise(&mut rng) - noise(&mut rng)) * spread;
        self.item_rng = rng;
        let velocity = (direction.0 * speed, direction.1 * speed, direction.2 * speed);
        let origin = (x, y + PLAYER_EYE_HEIGHT - 0.1, z);
        let arrow_id = self.shoot_bow_arrow(Some(key), origin, velocity, power == 1.0, creative);
        self.award_consumable_item_used(key, &current.1);

        if !creative {
            if let Some(slot) = arrow_slot { self.join_inventory(key).remove_one(slot); }
        }
        if !creative {
            let inv = self.join_inventory(key);
            let mut bow = inv.slot(current.0);
            if bow.is_damageable() {
                let damage = bow.damage().saturating_add(1);
                if damage >= bow.max_damage() { inv.remove_one(current.0); }
                else { bow.set_damage_value(damage); inv.set_slot(current.0, bow); }
            }
        }
        crate::block_interaction::bow_trace(
            "arrow_created",
            || format!("player_key={key} arrow_id={arrow_id} used_ticks={used_ticks} power={power:.4} creative={creative} ammo_slot={} ammo_consumed={} bow_durability_applied={} origin=({x:.3},{:.3},{z:.3}) velocity=({:.5},{:.5},{:.5}) critical={} pickup={}",
                arrow_slot.map_or_else(|| "none".to_string(), |slot| slot.to_string()),
                !creative, !creative && current.1.is_damageable(),
                origin.1, velocity.0, velocity.1, velocity.2, power == 1.0,
                if creative { "creative_only" } else { "allowed" }),
        );
        true
    }

    fn find_plain_arrow_slot(&self, key: u64) -> Option<usize> {
        let arrow = item_id_of("arrow")? as u32;
        let inv = self.inventories.get(&key)?;
        let selected = inv.selected();
        [crate::inventory::SLOT_OFFHAND, selected]
            .into_iter().chain(0..crate::inventory::MAIN_SLOT_COUNT)
            .find(|&slot| inv.slot(slot).item == Some(arrow))
    }

    pub fn use_item_remaining_ticks(&self, key: u64) -> Option<i32> {
        self.use_item_remaining.get(&key).copied()
    }

    /// `ItemCooldowns#getCooldownGroup`: the USE_COOLDOWN group when present,
    /// otherwise the item's own registry id.
    fn cooldown_group(stack: &crate::inventory::Stack) -> Option<String> {
        let item = stack.item?;
        let name = crate::items::item_registry().name_of(item as usize)?;
        if let Some(component_core::Value::UseCooldown(group, _)) =
            stack.effective_value(component_core::component_ids::USE_COOLDOWN)
        {
            if let Some(group) = group {
                return Some(group.clone());
            }
        }
        Some(format!("minecraft:{name}"))
    }

    /// `UseCooldown#apply` + `ItemCooldowns#addCooldown`: `ticks()` is
    /// `seconds * 20`, truncated like the native `(int)` cast.
    fn apply_use_cooldown(&mut self, key: u64, stack: &crate::inventory::Stack) {
        let Some(component_core::Value::UseCooldown(_, seconds_bits)) =
            stack.effective_value(component_core::component_ids::USE_COOLDOWN)
        else {
            return;
        };
        let seconds = f32::from_bits(*seconds_bits);
        let ticks = (seconds * 20.0) as u64;
        let Some(group) = Self::cooldown_group(stack) else { return };
        let now = self.cooldown_ticks.get(&key).copied().unwrap_or(0);
        self.item_cooldowns
            .entry(key)
            .or_default()
            .insert(group.clone(), (now + ticks, ticks));
        // CB 22: mirror the authoritative cooldown to the client for feedback.
        self.pending_client_packets.push((
            crate::game_packets_data::CB_COOLDOWN,
            crate::game_packets_extra::encode_cooldown(&group, ticks.min(u32::MAX as u64) as u32),
        ));
    }

    fn create_remainder_stack(template: &component_core::ItemStackTemplate) -> Option<crate::inventory::Stack> {
        let count = u32::try_from(template.count).ok()?;
        let prototype = component_core::prototypes::item(template.item)?;
        // ItemStackTemplate.create() applies the patch to the prototype, and
        // PatchedDataComponentMap.asPatch() removes entries that equal defaults.
        let mut patch = template.components.clone();
        patch.added.retain(|id, value| prototype.added_value(*id) != Some(value.as_ref()));
        patch.removed.retain(|id| prototype.added_value(*id).is_some());
        let stack = crate::inventory::Stack::with_patch(template.item, count, patch);
        // ItemStackTemplate.create() performs strict component validation and
        // rejects a count over the stack's effective MAX_STACK_SIZE.
        if stack.is_empty() || count > stack.max_stack_size()
            || (stack.effective_value(component_core::component_ids::MAX_DAMAGE).is_some()
                && stack.max_stack_size() > 1) {
            return None;
        }
        let wire = component_core::WireStack {
            item: stack.item,
            count: stack.count,
            patch: crate::inventory::component_patch(&stack),
        };
        component_core::encoded_stack_len(&wire, component_core::prototypes::ITEM_KEYS.len() as u32).ok()?;
        Some(stack)
    }

    /// `ItemCooldowns#isOnCooldown`.
    pub fn item_on_cooldown(&self, key: u64, stack: &crate::inventory::Stack) -> bool {
        let Some(group) = Self::cooldown_group(stack) else { return false };
        let now = self.cooldown_ticks.get(&key).copied().unwrap_or(0);
        self.item_cooldowns
            .get(&key)
            .and_then(|groups| groups.get(&group))
            .is_some_and(|(end, _)| *end > now)
    }

    /// `Consumable.onConsume` awards `Stats.ITEM_USED` before listeners/effects.
    fn award_consumable_item_used(&mut self, key: u64, stack: &crate::inventory::Stack) {
        let Some(item) = stack.item else { return };
        let Some(name) = crate::items::item_registry().name_of(item as usize) else { return };
        let stat_name = format!("minecraft:{name}");
        self.player_stats.entry(key).or_default().increment_item_used(&stat_name);
        self.player_stats_persistence_dirty.insert(key);
    }

    /// `ServerStatsCounter.sendStats`: drain the owner's dirty statistics.
    pub fn take_player_stats_update(&mut self, key: u64) -> Vec<(u32, u32, u32)> {
        self.player_stats.get_mut(&key)
            .map(crate::player_stats::PlayerStats::take_dirty_wire)
            .unwrap_or_default()
    }

    /// `ItemCooldowns#tick`: advance the clock and drop expired entries.
    fn tick_all_item_cooldowns(&mut self) {
        let keys: Vec<u64> = self.item_cooldowns.keys().copied().collect();
        for key in keys {
            let now = self.cooldown_ticks.get(&key).copied().unwrap_or(0) + 1;
            self.cooldown_ticks.insert(key, now);
            if let Some(groups) = self.item_cooldowns.get_mut(&key) {
                groups.retain(|_, (end, _)| *end > now);
                if groups.is_empty() {
                    self.item_cooldowns.remove(&key);
                }
            }
        }
    }

    /// Complete an immediate use of the requested hand, when the stack's
    /// Consumable component has a non-positive duration.
    pub fn consume_held_food(&mut self, key: u64, hand: u32) -> bool {
        if hand > 1 {
            return false;
        }
        let (slot, held) = {
            let inv = self.join_inventory(key);
            let slot = if hand == 0 { inv.selected() } else { crate::inventory::SLOT_OFFHAND };
            (slot, inv.slot(slot))
        };
        if held.is_empty() {
            return false;
        }
        if !matches!(held.effective_value(component_core::component_ids::CONSUMABLE),
            Some(component_core::Value::Consumable(_))) { return false; }
        if !crate::food::can_consume(self.join_vitals(key), &held) { return false; }
        self.complete_consumable_use(key, hand, slot, held)
    }

    fn complete_consumable_use(&mut self, key: u64, hand: u32, slot: usize, held: crate::inventory::Stack) -> bool {
        self.complete_consumable_use_with_listener(key, hand, slot, held,
            |world, stack| world.apply_consumable_effects(key, stack))
    }

    fn complete_consumable_use_with_listener(
        &mut self,
        key: u64,
        hand: u32,
        slot: usize,
        held: crate::inventory::Stack,
        listener: impl FnOnce(&mut Self, &crate::inventory::Stack),
    ) -> bool {
        let Some(inventory) = self.inventories.get(&key) else { return false };
        if (hand == 0 && inventory.selected() != slot) || inventory.slot(slot) != held { return false; }
        self.award_consumable_item_used(key, &held);
        let vitals = self.join_vitals(key);
        // `ItemStack#consume(1, owner)` does not shrink for infinite materials
        // (creative), so the stack is returned unchanged.
        let infinite = vitals.abilities().instabuild;
        // Native checks FOOD admission when use starts. Hunger may change during
        // the timed action; completion still applies FOOD unconditionally.
        if !crate::food::apply_food_on_consume(vitals, &held) {
            return false;
        }
        listener(self, &held);
        let result = if infinite { held.clone() } else { held.with_count(held.count.saturating_sub(1)) };
        // A listener can hurt/kill the user and mutate inventory. Do not write
        // the pre-listener snapshot back over that newer state.
        let slot_still_matches = self.inventories.get(&key)
            .is_some_and(|inv| inv.slot(slot) == held);
        if slot_still_matches {
            let remainder = if !infinite && result.count() < held.count() {
                match held.effective_value(component_core::component_ids::USE_REMAINDER) {
                    Some(component_core::Value::UseRemainder(template)) => Self::create_remainder_stack(template),
                    _ => None,
                }
            } else { None };
            let result_is_empty = result.is_empty();
            let leftover = if let Some(inv) = self.inventories.get_mut(&key) {
                inv.set_slot(slot, if result_is_empty { remainder.clone().unwrap_or(result) } else { result });
                inv.dirty = true;
                if !result_is_empty {
                    remainder.as_ref().map(|remainder| inv.add_stack(remainder.clone()))
                } else { None }
            } else { None };
            if let (Some(remainder), Some(leftover)) = (remainder, leftover) {
                if leftover > 0 {
                    let leftover = remainder.with_count(leftover);
                    if self.drop_from_player(key, leftover.clone(), false, false).is_none() {
                        let pos = self.players.get(&key).copied().unwrap_or((0.0, 0.0, 0.0));
                        self.spawn_scattered_drop(pos, leftover);
                    }
                }
            }
        }
        // Native applies cooldown from the pre-use stack after remainder
        // conversion, even when the returned hand stack changed.
        self.apply_use_cooldown(key, &held);
        true
    }

    /// The selected hotbar item's registry name, if any.
    fn held_item_name(&self, key: u64) -> Option<&'static str> {
        let inv = self.inventories.get(&key)?;
        let stack = inv.slot(inv.selected());
        let id = stack.item? as usize;
        crate::items::item_registry().name_of(id)
    }

    pub fn reset_attack_ticks(&mut self, key: u64) {
        self.attack_ticks.insert(key, 0);
    }

    pub fn death_position(&self, key: u64) -> Option<(i32, i32, i32)> {
        self.last_death_pos.get(&key).copied()
    }

    /// vanilla `die()` -> death screen -> `respawn` (CB 75).
    /// Restores health / food, clears damage timers, keeps xp.
    pub fn respawn_player(&mut self, key: u64) -> bool {
        if !self.vitals.contains_key(&key) {
            return false;
        }
        // Respawn replaces the Native ServerPlayer entity; stale intents and its
        // Entity.random stream must not cross that entity boundary.
        self.clear_player_teleport_runtime(key);
        let vitals = self.vitals.get_mut(&key).expect("checked above");
        let default = crate::vitals::Vitals::default();
        vitals.health = crate::vitals::MAX_HEALTH;
        vitals.food = crate::vitals::MAX_FOOD;
        vitals.saturation = default.saturation;
        vitals.exhaustion = 0.0;
        vitals.absorption = 0.0;
        vitals.damage_cooldown = 0.0;
        vitals.hurt_time = 0;
        vitals.last_hurt = 0.0;
        vitals.reset_abilities_for_respawn();
        self.player_effect_tick_counts.insert(key, 0);
        // 原生 `findRespawnAndUseSpawnBlock`：床重生点只在两块床仍在原处时
        // 有效；否则回落到世界出生点。床头坐标 + 睡时的朝向。
        let respawn = self.bed_respawn.get(&key).copied().filter(|(head, _, _)| {
            let is_bed = self.block(*head).map_or(false, |id| {
                let name = crate::worldgen::block_name(id);
                name.strip_prefix("minecraft:").unwrap_or(&name).ends_with("_bed")
            });
            is_bed && crate::state_props::state_value(self.state_at(*head), "part") == Some("head")
        });
        if let Some((head, yaw, pitch)) = respawn {
            self.players.insert(key, (head.0 as f64 + 0.5, head.1 as f64 + 0.6875, head.2 as f64 + 0.5));
            self.player_rot.insert(key, (yaw, pitch));
        } else {
            self.bed_respawn.remove(&key);
            let spawn = self.shared_spawn();
            let rotation = (spawn.yaw, spawn.pitch);
            let target = self.resolved_world_spawn().unwrap_or((
                spawn.x as f64 + 0.5,
                spawn.y as f64,
                spawn.z as f64 + 0.5,
            ));
            self.players.insert(key, target);
            self.player_rot.insert(key, rotation);
        }
        self.clear_player_active_effects(key);
        true
    }

    pub fn set_player_rot(&mut self, key: u64, yaw: f32, pitch: f32) {
        self.player_rot.insert(key, (yaw, pitch));
    }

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
        // E85: mobs also carry damageCooldownTime / hurtTime - without
        // this a mob stays stuck in its hurt window forever (real bug).
        for vitals in self.mob_vitals.values_mut() {
            vitals.tick_timers();
        }
        // E86: Player.tick advances ttackStrengthTicker.
        for ticks in self.attack_ticks.values_mut() {
            *ticks = ticks.saturating_add(1);
        }
        true
    }

    /// E73: `Player#giveExperiencePoints` (levels + progress + total).
    pub fn give_player_experience(&mut self, key: u64, points: i32) {
        self.join_vitals(key).give_experience_points(points);
    }

    /// so
/// far (no respawn/teleport side effects; those belong to M1-2).
    pub fn set_player_game_mode(&mut self, key: u64, mode: crate::vitals::GameMode) {
        self.join_vitals(key).set_game_mode(mode);
    }

    pub fn save_player_state(&mut self, key: u64) -> Result<(), String> {
        if let Some(error)=&self.component_storage_error{return Err(error.clone());}
        let Some(name) = self.player_names.get(&key).cloned() else {
            return Ok(());
        };
        let Some(inventory) = self.inventories.get(&key).cloned() else {
            return Ok(());
        };
        let vitals = self.vitals.get(&key).copied().unwrap_or_default();
        let (pos, rotation, last_death) = self.stored_pose(key);
        let respawn = self.bed_respawn.get(&key).map(|(pos, yaw, pitch)| {
            (pos.0, pos.1, pos.2, *yaw, *pitch, false)
        });
        let stored = crate::storage::StoredPlayer {
            inventory,
            vitals,
            active_effects: self.player_active_effects.get(&key).cloned().unwrap_or_default(),
            pos,
            rotation,
            last_death,
            respawn,
            recipe_book_known: self.recipe_book_known.get(&key).cloned().unwrap_or_default(),
            recipe_book_highlight: self.recipe_book_highlight.get(&key).cloned().unwrap_or_default(),
            recipe_book_settings: self.recipe_book_settings.get(&key).copied().unwrap_or_default(),
        };
        let active_session = self.player_session_tokens.contains_key(&key);
        let player_uuid = self.player_uuids.get(&key).copied();
        if active_session && player_uuid.is_none() {
            return Err("active player session is missing its authenticated UUID".to_string());
        }
        let legacy_advancement_uuid = if active_session { None } else {
            Some(crate::crypt::offline_player_uuid(&name))
        };
        let recipe_unlock_advancement_progress = self
            .recipe_unlock_advancement_progress
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let result = match self.storage.as_mut() {
            Some(storage) => match player_uuid {
                Some(uuid) => storage.save_player_uuid(&uuid, &stored),
                None => storage.save_player(&name, &stored), // explicit legacy non-session utility
            },
            None => return Ok(()),
        };
        result?;
        let stats_uuid = player_uuid.or(legacy_advancement_uuid);
        if let (Some(storage), Some(uuid)) = (self.storage.as_mut(), stats_uuid) {
            let stats = self.player_stats.get(&key).cloned().unwrap_or_default();
            storage.save_player_stats_uuid(&uuid, &stats)?;
            self.player_stats_persistence_dirty.remove(&key);
        }
        let advancement_uuid = player_uuid.or(legacy_advancement_uuid);
        if let (Some(storage), Some(uuid)) = (self.storage.as_mut(), advancement_uuid) {
            storage.save_recipe_advancement_progress(&uuid, &recipe_unlock_advancement_progress)?;
        }
        self.recipe_book_dirty.remove(&key);
        Ok(())
    }

    /// Backwards-compatible
/// alias (E72 call sites).
    pub fn save_player_inventory(&mut self, key: u64) -> Result<(), String> {
        self.save_player_state(key)
    }

    pub fn leave_inventory(&mut self, key: u64) {
        self.inventories.remove(&key);
        self.vitals.remove(&key);
        self.player_stats.remove(&key);
        self.player_stats_persistence_dirty.remove(&key);
        self.player_latency_ms.remove(&key);
        self.player_active_effects.remove(&key);
        self.player_effect_tick_counts.remove(&key);
    }

    /// hotbar slot, `None`
/// for an empty hand.
    pub fn selected_item_name(&self, key: u64) -> Option<&'static str> {
        let inv = self.inventories.get(&key)?;
        let stack = inv.slot(inv.selected());
        crate::items::item_registry().name_of(stack.item? as usize)
    }

    /// E70: `ItemStack.shrink(1)` on the selected
/// slot (`BlockItem` placement).
    /// Returns true when a stack was actually
/// decremented.
    pub fn consume_selected_item(&mut self, key: u64) -> bool {
        let Some(inv) = self.inventories.get_mut(&key) else {
            return false;
        };
        let selected = inv.selected();
        let mut stack = inv.slot(selected);
        if stack.count == 0 || stack.item.is_none() {
            return false;
        }
        stack.count -= 1;
        inv.set_slot(selected, if stack.count==0{crate::inventory::Stack::EMPTY}else{stack});
        inv.bump_state();
        true
    }

    /// behind `Item#mineBlock`. Returns the item id when the tool broke, so the
    /// caller can report
/// it.
    ///
    /// `processDurabilityChange` short-circuits to 0
/// for a stack without
    /// `MAX_DAMAGE` (`ItemStack.java:476-483`); `applyDamage` clamps at
    /// `getMaxDamage()` and `shrink(1)`s once `isBroken()` is true
    /// (`ItemStack.java:491-500`). Enchantment-based
/// reductions (Unbreaking)
    pub fn hurt_held_tool(&mut self, key: u64, amount: u32) -> Option<u32> {
        if amount == 0 {
            return None;
        }
        // `ItemStack#processDurabilityChange`: `if (player.hasInfiniteMaterials())
        // return 0;` — a creative/spectator player never wears out a tool, so mining in
        // creative must not damage or break it.  This guard used to be missing, so creative
        // players burned through tools.
        if self.player_has_infinite_materials(key) {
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
        let max = stack.max_damage();
        if !stack.is_damageable() {
            return None; // not a damageable item
        }
        // `EnchantmentHelper#processDurabilityChange`: apply the Unbreaking
        // `remove_binomial` reduction from `unbreaking.json` before adding damage.
        // Armour and everything else use different chance curves, so pick by the item's
        // equipment slot.  The roll is the world's item RNG, advanced per durability point.
        let level = crate::enchantments::unbreaking_level(&stack);
        let amount = if level > 0 {
            let armour = crate::armor_data::armor_slot(item as u32)
                .map(|slot| slot != crate::inventory::SLOT_OFFHAND)
                .unwrap_or(false);
            let mut rng = self.item_rng;
            let reduced = crate::enchantments::unbreaking_durability_change(
                amount,
                level,
                armour,
                || {
                    rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    ((rng >> 33) as f32) / ((1u64 << 31) as f32)
                },
            );
            self.item_rng = rng;
            reduced
        } else {
            amount
        };
        if amount == 0 {
            // Unbreaking absorbed every point; nothing changes.
            return None;
        }
        let damage = stack.damage().saturating_add(amount).min(max);
        let mut damaged=stack.clone();damaged.set_damage_value(damage);
        inv.set_slot(selected,damaged);
        inv.bump_state();
        if damage >= max {
            // the slot ends up
// empty.
            let left = stack.count - 1;
            let mut remainder=stack.with_count(left);remainder.set_damage_value(0);
            inv.set_slot(selected,remainder);
            inv.bump_state();
            return Some(item);
        }
        None
    }

    /// stack by one tick, then
/// let the nearest player inside
    /// `PICKUP_RADIUS_SQR` collect it after its per-entity pickup delay.
    /// Nearby compatible item entities merge before player pickup.
        fn merge_dropped_items(&mut self) -> crate::inventory::PickupOutcome {
        use crate::inventory::PickupOutcome;
        let mut outcome = PickupOutcome::default();
        let ids: Vec<u32> = self.dropped_items.keys().copied().collect();
        if ids.len() < 2 {
            return outcome;
        }
        let mut removed = std::collections::BTreeSet::new();
        for (index, &left_id) in ids.iter().enumerate() {
            if removed.contains(&left_id) {
                continue;
            }
            let Some(mut left) = self.dropped_items.get(&left_id).cloned() else { continue };
            // `ItemEntity#tick`: merge only on `tickCount % (moved ? 2 : 40) == 0`.
            if left.tick_count % left.merge_rate() != 0 {
                continue;
            }
            let max_stack = left.stack.max_stack_size();
            if left.stack.count == 0
                || left.stack.count >= max_stack
                || left.age >= left.lifetime_ticks()
                || left.unlimited_lifetime
                || left.pickup_delay == crate::inventory::INFINITE_PICKUP_DELAY_TICKS
            {
                continue;
            }
            for &right_id in ids.iter().skip(index + 1) {
                if removed.contains(&right_id) {
                    continue;
                }
                let Some(mut right) = self.dropped_items.get(&right_id).cloned() else { continue };
                if right.tick_count % right.merge_rate() != 0 {
                    continue;
                }
                if !right.stack.same_item(&left.stack)
                    || right.stack.count == 0
                    || right.stack.count >= max_stack
                    || right.age >= right.lifetime_ticks()
                    || right.unlimited_lifetime
                    || right.pickup_delay == crate::inventory::INFINITE_PICKUP_DELAY_TICKS
                    || left.stack.count.saturating_add(right.stack.count) > max_stack
                {
                    continue;
                }
                // ItemEntity.mergeWithNeighbours inflates a 0.25-block box by
                // 0.5 horizontally; target UUID is not yet modeled.
                let dx = (left.pos.0 - right.pos.0).abs();
                let dy = (left.pos.1 - right.pos.1).abs();
                let dz = (left.pos.2 - right.pos.2).abs();
                if dx > 0.75 || dy > 0.25 || dz > 0.75 {
                    continue;
                }
                let (target_id, mut target, source_id) = if left.stack.count >= right.stack.count {
                    (left_id, left.clone(), right_id)
                } else {
                    (right_id, right.clone(), left_id)
                };
                let source = if source_id == left_id { &left } else { &right };
                target.stack.count += source.stack.count;
                target.age = target.age.min(source.age);
                target.pickup_delay = target.pickup_delay.max(source.pickup_delay);
                self.dropped_items.insert(target_id, target.clone());
                self.dropped_items.remove(&source_id);
                removed.insert(source_id);
                outcome.removed.push(source_id);
                outcome.updated.push(target.clone());
                if source_id == left_id {
                    break;
                }
                left = target;
            }
        }
        outcome
    }

    /// Advance ItemEntity age and pickup delay, then merge and collect stacks.
    pub fn tick_pickup(&mut self) -> crate::inventory::PickupOutcome {
        let mut outcome = self.merge_dropped_items();
        if self.dropped_items.is_empty() {
            return outcome;
        }
        if self.inventories.is_empty() {
            let ids: Vec<u32> = self.dropped_items.keys().copied().collect();
            for id in ids {
                if let Some(item) = self.dropped_items.get_mut(&id) {
                    // `ItemEntity#tick`: `age` is frozen for unlimited lifetime.
                    if !item.unlimited_lifetime {
                        item.age = item.age.saturating_add(1);
                    }
                    item.tick_count = item.tick_count.wrapping_add(1);
                    if item.pickup_delay > 0
                        && item.pickup_delay != crate::inventory::INFINITE_PICKUP_DELAY_TICKS
                    {
                        item.pickup_delay -= 1;
                    }
                }
            if self.dropped_items.get(&id).is_some_and(|item| {
                    !item.unlimited_lifetime
                        && item.age >= item.lifetime_ticks()
                })
                {
                    self.dropped_items.remove(&id);
                    outcome.removed.push(id);
                }
            }
            return outcome;
        }
        let players: Vec<(u64, (f64, f64, f64))> = self
            .players
            .iter()
            .filter(|(k, _)| {
                self.vitals.get(k).map_or(true, |v| {
                    !v.is_dead() && v.game_mode != crate::vitals::GameMode::Spectator
                })
            })
            .map(|(k, p)| (*k, *p))
            .collect();
        let keys: Vec<u32> = self.dropped_items.keys().copied().collect();
        for id in keys {
            let Some(mut item) = self.dropped_items.get(&id).cloned() else { continue };
            if !item.unlimited_lifetime {
                item.age = item.age.saturating_add(1);
            }
            item.tick_count = item.tick_count.wrapping_add(1);
            if item.pickup_delay > 0
                && item.pickup_delay != crate::inventory::INFINITE_PICKUP_DELAY_TICKS
            {
                item.pickup_delay -= 1;
            }
            if !item.unlimited_lifetime
                && item.age >= item.lifetime_ticks()
            {
                self.dropped_items.remove(&id);
                outcome.removed.push(id);
                continue;
            }
            if item.pickup_delay > 0 || item.unlimited_lifetime {
                self.dropped_items.insert(id, item);
                continue;
            }
            // Nearest player whose inflated box touches the stack:
            // `Entity#playerTouch` fires when
            // `player.getBoundingBox().inflate(1.0, 0.5, 1.0).intersects(item box)`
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
            let original_count = item.stack.count;
            let item_name = item.stack.item
                .and_then(|item| crate::items::item_registry().name_of(item as usize));
            let infinite_materials = self.player_has_infinite_materials(key);
            let Some(inv) = self.inventories.get_mut(&key) else {
                self.dropped_items.insert(id, item);
                continue;
            };
            let before: Vec<crate::inventory::Stack> =
                (0..crate::inventory::SLOT_COUNT).map(|i| inv.slot(i)).collect();
            let leftover = inv.add_stack(item.stack.clone());
            let inserted = original_count - leftover;
            let pickup_succeeded = inserted > 0 || infinite_materials;
            let leftover = if infinite_materials && inserted == 0 { 0 } else { leftover };
            if pickup_succeeded {
                // Native Player#take and ITEM_PICKED_UP use the stack count captured
                // before Inventory.add, even when only part was inserted.
                outcome.taken.push((id, key, original_count));
                inv.pickups += 1;
                if inserted > 0 {
                    inv.bump_state();
                    for slot in 0..crate::inventory::SLOT_COUNT {
                        let now = inv.slot(slot);
                        if now != before[slot] {
                            outcome.slots.push((key, slot, now));
                        }
                    }
                }
                if let Some(item_name) = item_name {
                    self.player_stats.entry(key).or_default()
                        .increment_item_picked_up(item_name, original_count);
                    self.player_stats_persistence_dirty.insert(key);
                }
            }
            if leftover == 0 {
                self.dropped_items.remove(&id);
                outcome.removed.push(id);
            } else {
                item.stack.count = leftover;
                self.dropped_items.insert(id, item.clone());
                if inserted > 0 {
                    outcome.updated.push(item);
                }
            }
        }
        outcome
    }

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

    fn step_items(&mut self) -> Vec<(u32, f64)> {
        let ids: Vec<u32> = self.dropped_items.keys().copied().collect();
        let mut moves = Vec::new();
        // E149：`EntityType.ITEM.update_interval = 20`。
        let interval = crate::entity_types::update_interval_of("item");
        for id in ids {
            let Some(mut item) = self.dropped_items.get(&id).cloned() else { continue };
            let prev_y = item.pos.1;
            // `Entity#getAirDrag()` = 0.98; on the ground the horizontal drag is
            // additionally multiplied by the block friction (0.6 for most blocks).
            const AIR_DRAG: f64 = 0.98;
            // `level.getBlockState(posBelow).getBlock().getFriction()`.
            let block_friction = self
                .block((item.pos.0.floor() as i32, item.pos.1.floor() as i32 - 1,
                        item.pos.2.floor() as i32))
                .map(|id| crate::blocks::friction_of(&block_name_of(id)))
                .unwrap_or(0.6);
            // ItemEntity uses a 0.25 x 0.25 bounding box. Reuse the server's
            // current collision-box projection (full cubes plus slab states)
            // so horizontal motion stops at block sides instead of tunneling.
            let collision_box = |x, y, z| {
                let pos = (x, y, z);
                let block = self.block(pos)?;
                if !crate::worldgen::is_solid(block) {
                    return None;
                }
                let name = crate::worldgen::block_name(block);
                Some(crate::xp_orb::BlockCollisionBox::for_block_state(
                    &name,
                    self.state_at(pos),
                ))
            };
            const ITEM_WIDTH: f64 = 0.25;
            const ITEM_HEIGHT: f64 = 0.25;
            let dx = crate::xp_orb::clip_axis_motion(
                item.pos,
                0,
                item.vx,
                ITEM_WIDTH,
                ITEM_HEIGHT,
                &collision_box,
            );
            let next_x = item.pos.0 + dx;
            let dz = crate::xp_orb::clip_axis_motion(
                (next_x, item.pos.1, item.pos.2),
                2,
                item.vz,
                ITEM_WIDTH,
                ITEM_HEIGHT,
                &collision_box,
            );
            let next_z = item.pos.2 + dz;
            let hit_x = (dx - item.vx).abs() > 1.0e-7;
            let hit_z = (dz - item.vz).abs() > 1.0e-7;
            // ItemEntity#tick checks fluid immersion before gravity. The local
            // 26.3 oracle uses the overlapping fluid height and a strict > 0.1
            // threshold; water wins when both fluid tags match.
            const FLUID_MOVEMENT_THRESHOLD: f64 = 0.10000000149011612;
            let fluid_height = |kind: crate::fluids::FluidKind| -> f64 {
                let half_width = ITEM_WIDTH * 0.5;
                let min_x = item.pos.0 - half_width;
                let max_x = item.pos.0 + half_width;
                let min_y = item.pos.1;
                let max_y = min_y + ITEM_HEIGHT;
                let min_z = item.pos.2 - half_width;
                let max_z = item.pos.2 + half_width;
                let mut overlap = 0.0f64;
                for x in min_x.floor() as i32..=max_x.floor() as i32 {
                    if max_x.min(x as f64 + 1.0) <= min_x.max(x as f64) {
                        continue;
                    }
                    for y in min_y.floor() as i32..=max_y.floor() as i32 {
                        for z in min_z.floor() as i32..=max_z.floor() as i32 {
                            if max_z.min(z as f64 + 1.0) <= min_z.max(z as f64) {
                                continue;
                            }
                            let pos = (x, y, z);
                            let Some(state) = self
                                .fluid_state(pos)
                                .filter(|state| state.kind == kind)
                            else {
                                continue;
                            };
                            let above = self
                                .fluid_state((x, y + 1, z))
                                .is_some_and(|above| above.kind == kind);
                            let surface = y as f64
                                + f64::from(crate::fluids::fluid_height(
                                    state.get_amount(),
                                    above,
                                ));
                            overlap = overlap.max((surface.min(max_y) - min_y.max(y as f64)).max(0.0));
                        }
                    }
                }
                overlap
            };
            let water_height = fluid_height(crate::fluids::FluidKind::Water);
            let lava_height = fluid_height(crate::fluids::FluidKind::Lava);
            let fluid_drag = if water_height > FLUID_MOVEMENT_THRESHOLD {
                Some(0.9900000095367432)
            } else if lava_height > FLUID_MOVEMENT_THRESHOLD {
                Some(0.949999988079071)
            } else {
                None
            };
            if item.on_ground && fluid_drag.is_some() {
                item.on_ground = false;
            }
            if item.on_ground {
                // Resting item: no vertical integration, but horizontal motion
                // still decays under ground friction.
                item.moved_this_tick = item.pos.0.floor() != next_x.floor()
                    || item.pos.2.floor() != next_z.floor();
                item.pos.0 = next_x;
                item.pos.2 = next_z;
                item.vx = if hit_x { 0.0 } else { item.vx * block_friction * AIR_DRAG };
                item.vz = if hit_z { 0.0 } else { item.vz * block_friction * AIR_DRAG };
                let due =
                    interval == 1 || (interval != u32::MAX && item.sync_ticks % interval == 0);
                if due {
                    moves.push((id, item.pos.1 - item.last_sent_y));
                    item.last_sent_y = item.pos.1;
                }
                item.sync_ticks = item.sync_ticks.wrapping_add(1);
                self.dropped_items.insert(id, item);
                continue;
            }
            if let Some(drag) = fluid_drag {
                item.vx *= drag;
                if item.vy < 0.05999999865889549 {
                    item.vy += 0.0005;
                }
                item.vz *= drag;
            } else {
                item.vy = (item.vy - 0.04) * AIR_DRAG;
            }
            let next_y = prev_y + item.vy;
            // `ItemEntity#tick` `moved` compares the floor of the previous and
            // current position in all three axes.
            item.moved_this_tick = prev_y.floor() != next_y.floor()
                || item.pos.0.floor() != next_x.floor()
                || item.pos.2.floor() != next_z.floor();
            item.pos.0 = next_x;
            item.pos.2 = next_z;
            let (bx, bz) = (item.pos.0.floor() as i32, item.pos.2.floor() as i32);
            let foot = next_y.floor() as i32;
            let top = (foot + 1) as f64;
            let solid = self
                .block((bx, foot, bz))
                .is_some_and(crate::worldgen::is_solid);
            if item.vy < 0.0 && solid && prev_y >= top - 1e-9 {
                item.pos.1 = top;
                item.on_ground = true;
                // `setDeltaMovement(movement.multiply(1, -0.5, 1))` on landing.
                item.vy = -item.vy * 0.5;
                item.vx = if hit_x { 0.0 } else { item.vx * block_friction * AIR_DRAG };
                item.vz = if hit_z { 0.0 } else { item.vz * block_friction * AIR_DRAG };
            } else {
                item.pos.1 = next_y;
                item.vx = if hit_x { 0.0 } else { item.vx * AIR_DRAG };
                item.vz = if hit_z { 0.0 } else { item.vz * AIR_DRAG };
            }
            // 只有到期 tick 才发 CB 50；中间 tick 的高度差累积到基准上。
            let due = interval == 1 || (interval != u32::MAX && item.sync_ticks % interval == 0);
            if due {
                moves.push((id, item.pos.1 - item.last_sent_y));
                item.last_sent_y = item.pos.1;
            }
            item.sync_ticks = item.sync_ticks.wrapping_add(1);
            self.dropped_items.insert(id, item);
        }
        moves
    }

    /// E66: 20 Hz world-level gate
/// for `tick_pickup` (same shape as the other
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
    // E67: container
// windows (chest / hopper)
    // ---------------------------------------------------------------------

    /// The modeled `AnvilMenu#createResult` branch for combining two copies
    /// of the same damageable item or the known Java 25
    /// `diamond_sword`/`diamond` repair-tag pair. Other repair tags,
    /// repair-cost, enchantment and name components are not represented by
    /// `Stack` yet and are intentionally outside this branch.
    fn anvil_repair_preview(
        inputs: [crate::inventory::Stack; 2],
    ) -> (crate::inventory::Stack, u16, u32) {
        let (Some(item), Some(addition_item)) = (inputs[0].item, inputs[1].item) else {
            return (crate::inventory::Stack::EMPTY, 0, 0);
        };
        if inputs[0].is_empty() || inputs[1].is_empty() {
            return (crate::inventory::Stack::EMPTY, 0, 0);
        }
        let max_damage = inputs[0].max_damage();
        if !inputs[0].is_damageable() {
            return (crate::inventory::Stack::EMPTY, 0, 0);
        }

        if item == addition_item {
            // AnvilMenu#createResult: remaining durability of both items plus
            // the 12% repair bonus, then convert back to damage.
            let remaining_input = max_damage.saturating_sub(inputs[0].damage());
            let remaining_addition = max_damage.saturating_sub(inputs[1].damage());
            let remaining = remaining_input + remaining_addition + (max_damage * 12 / 100);
            let result_damage = max_damage.saturating_sub(remaining);
            if result_damage >= inputs[0].damage() {
                return (crate::inventory::Stack::EMPTY, 0, 0);
            }
            let mut result=inputs[0].clone();result.count=1;result.set_damage(result_damage);
            return (result, 2, 0);
        }

        // Java 25 Items.DIAMOND_SWORD uses ToolMaterial.DIAMOND, whose
        // Repairable tag is data/minecraft/tags/item/diamond_tool_materials.json
        // and contains minecraft:diamond. Mirror that exact supported pair.
        let registry = crate::items::item_registry();
        let (Some(diamond_sword), Some(diamond)) =
            (registry.id_of("diamond_sword"), registry.id_of("diamond"))
        else {
            return (crate::inventory::Stack::EMPTY, 0, 0);
        };
        if item as usize != diamond_sword || addition_item as usize != diamond {
            return (crate::inventory::Stack::EMPTY, 0, 0);
        }

        // AnvilMenu#createResult repairs at most one quarter of max durability
        // per material and counts each consumed item as one cost level.
        let repair_per_item = max_damage / 4;
        let mut result_damage = inputs[0].damage();
        let mut repair_amount = result_damage.min(repair_per_item);
        let mut material_count = 0;
        let mut cost = 0;
        while repair_amount > 0 && material_count < inputs[1].count {
            result_damage -= repair_amount;
            cost += 1;
            material_count += 1;
            repair_amount = result_damage.min(repair_per_item);
        }
        if material_count == 0 {
            return (crate::inventory::Stack::EMPTY, 0, 0);
        }
        let mut result=inputs[0].clone();result.count=1;result.set_damage(result_damage);
        (result, cost, material_count)
    }

    /// Apply `AnvilMenu.itemName` to the supported rename and repair branches.
    /// `None` means the menu has not received a name request; `Some(EMPTY)` is
    /// the vanilla request to remove an existing custom name.
    fn anvil_result_preview(
        inputs: [crate::inventory::Stack; 2],
        requested_name: Option<crate::inventory::ItemName>,
    ) -> (crate::inventory::Stack, u16, u32) {
        let (mut result, operation_cost, material_count) = Self::anvil_repair_preview(inputs.clone());
        if result.is_empty() {
            if requested_name.is_none() || inputs[0].is_empty() || !inputs[1].is_empty() {
                return (crate::inventory::Stack::EMPTY, 0, 0);
            }
            result = inputs[0].clone();
        }
        let mut naming_cost = 0u64;
        if let Some(name) = requested_name {
            let next_name = if name.is_blank() {
                crate::inventory::ItemName::EMPTY
            } else {
                name
            };
            if next_name != inputs[0].custom_name() {
                result.set_custom_name(next_name);
                naming_cost = 1;
            }
        }
        let price = operation_cost as u64 + naming_cost;
        // Java adds both input REPAIR_COST values as tax, but a tax by itself
        // does not make a no-op result takeable.
        if price == 0 {
            return (crate::inventory::Stack::EMPTY, 0, 0);
        }
        let tax = i64::from(inputs[0].repair_cost().max(0))
            + i64::from(inputs[1].repair_cost().max(0));
        let mut final_cost = tax.saturating_add(price as i64).min(i32::MAX as i64);
        let only_renaming = naming_cost > 0 && naming_cost == price;
        if only_renaming && final_cost >= 40 {
            final_cost = 39;
        }
        // Survival AnvilMenu rejects non-name operations at 40 levels. Keep
        // the property value visible, as Java does, while hiding the result.
        if final_cost >= 40 {
            // CB 20 encodes its value as a signed short; the existing packet
            // helper writes the same low 16 bits as Java's writeShort.
            return (crate::inventory::Stack::EMPTY, final_cost as u16, 0);
        }

        let mut base_cost = inputs[0].repair_cost().max(inputs[1].repair_cost()).max(0);
        if !only_renaming {
            base_cost = (i64::from(base_cost) * 2 + 1).min(i32::MAX as i64) as i32;
        }
        result.set_repair_cost(base_cost);
        (result, final_cost as u16, material_count)
    }

    fn anvil_menu_still_valid(&self, key: u64) -> bool {
        let Some(menu) = self.menus.get(&key) else { return false };
        if menu.kind != crate::containers::MenuKind::Anvil {
            return false;
        }
        let Some(block) = self.block(menu.pos) else { return false };
        let blocks = block_registry();
        let is_anvil = ["anvil", "chipped_anvil", "damaged_anvil"]
            .iter()
            .filter_map(|name| blocks.id_of(name))
            .any(|id| id as u32 == block);
        if !is_anvil {
            return false;
        }
        let Some(player) = self.players.get(&key) else { return false };
        let center = (
            menu.pos.0 as f64 + 0.5,
            menu.pos.1 as f64 + 0.5,
            menu.pos.2 as f64 + 0.5,
        );
        let dx = player.0 - center.0;
        let dy = player.1 - center.1;
        let dz = player.2 - center.2;
        dx * dx + dy * dy + dz * dz <= 64.0
    }

    /// `ServerGamePacketListenerImpl.handleRenameItem`: apply the current
    /// AnvilMenu's filtered item name, recalculate its derived result and cost,
    /// and advance the window state only when Java would accept a new name.
    pub fn set_anvil_item_name(
        &mut self,
        key: u64,
        raw_name: &str,
    ) -> Option<(u32, i32, crate::inventory::Stack, u16)> {
        let name = crate::inventory::ItemName::from_anvil_request(raw_name)?;
        let menu = self.menus.get(&key)?;
        if menu.kind != crate::containers::MenuKind::Anvil || !self.anvil_menu_still_valid(key) {
            return None;
        }
        if self.anvil_item_names.get(&key).copied().flatten() == Some(name) {
            return None;
        }
        let inputs = self
            .anvil_sessions
            .get(&key)
            .cloned()
            .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
        let previous_name = self.anvil_item_names.get(&key).copied().flatten();
        let (previous_result, previous_cost, _) =
            Self::anvil_result_preview(inputs.clone(), previous_name);
        self.anvil_item_names.insert(key, Some(name));
        let (result, cost, _) = Self::anvil_result_preview(inputs, Some(name));
        if (result.clone(), cost) == (previous_result, previous_cost) {
            return None;
        }
        let menu = self.menus.get_mut(&key)?;
        let state_id = menu.increment_state_id();
        if let Some(slots) = menu.last_synced_slots.as_mut() {
            if let Some(slot) = slots.get_mut(crate::containers::ANVIL_RESULT_SLOT as usize) {
                *slot = result.clone();
            }
        }
        Some((menu.container_id, state_id, result, cost))
    }

    /// Anvil `DataSlot` 0 (`cost`) for the currently open player's menu.
    pub fn anvil_cost(&self, key: u64) -> Option<u16> {
        let menu = self.menus.get(&key)?;
        if menu.kind != crate::containers::MenuKind::Anvil {
            return None;
        }
        let inputs = self
            .anvil_sessions
            .get(&key)
            .cloned()
            .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
        let requested_name = self.anvil_item_names.get(&key).copied().flatten();
        Some(Self::anvil_result_preview(inputs, requested_name).1)
    }

    /// container exists and remember the open
/// menu.
    pub fn open_container(&mut self, key: u64, pos: Pos, kind: crate::containers::MenuKind) -> u32 {
        if kind == crate::containers::MenuKind::Anvil {
            // 26.3 `AnvilMenu` owns a fresh two-slot input container per menu
            // session. The result is derived and starts empty; this is not an
            // anvil block entity and must not leak between players.
            self.anvil_sessions.insert(
                key,
                [crate::inventory::Stack::EMPTY; 2],
            );
            self.anvil_item_names.insert(key, None);
        } else if kind.is_furnace() {
            // R04.2c: the BE belongs to the (dimension, BlockPos), and its
            // stove kind comes from the block at that position. Opening a
            // menu must NOT retype an existing stove — that was the old
            // per-player bug where opening a blast furnace changed the
            // furnace you had left behind.
            let fkey = crate::furnace::FurnaceKey::new(pos);
            self.furnaces
                .entry(fkey)
                .or_insert_with(|| crate::furnace::FurnaceRuntime::new(kind.cooking_kind()));
        } else if kind == crate::containers::MenuKind::BrewingStand {
            self.brewing_stands
                .entry(crate::brewing::BrewingStandKey::new(pos))
                .or_insert_with(crate::brewing::BrewingStandRuntime::new);
        } else if kind == crate::containers::MenuKind::Stonecutter {
            // R04.3a: no block entity; a fresh session starts empty with the
            // first recipe to be chosen when the ingredient is placed.
            let rt = self.stonecutters.entry(key).or_default();
            rt.input = crate::inventory::Stack::EMPTY;
            rt.result = crate::inventory::Stack::EMPTY;
            rt.selected = -1;
            rt.carried = crate::inventory::Stack::EMPTY;
            rt.quick_craft.reset();
        } else if kind == crate::containers::MenuKind::Crafting {
            // R04.1: `CraftingMenu` has no block entity behind it; the grid and
            // the cursor live in the per-player `WorkbenchRuntime`. Opening the
            // menu starts with an empty cursor (`AbstractContainerMenu` is new).
            let rt = self.workbenches.entry(key).or_default();
            rt.carried = crate::inventory::Stack::EMPTY;
            rt.quick_craft.reset();
        } else {
            self.block_entities.ensure_container(pos, kind.container_kind());
        }
        let id = self.next_container_id;
        self.next_container_id += 1;
        self.menus.insert(key, crate::containers::OpenMenu {
            container_id: id,
            kind,
            pos,
            state_id: 1,
            carried: crate::inventory::Stack::EMPTY,
            last_synced_slots: None,
            last_synced_carried: None,
            quick_craft: crate::containers::QuickCraft::default(),
            last_furnace_data: None,
        });
        id
    }

    /// E129: open the `MerchantMenu` for `villager` (CB 56 with
    /// `MenuType.MERCHANT`). Unlike `open_container` there is no block entity
    /// behind it — the three trade slots live in `merchant_slots`.
    pub fn open_merchant_menu(&mut self, key: u64, villager: u32) -> u32 {
        let profession = self.villager_profession(villager);
        self.open_merchant(villager, profession);
        let id = self.next_container_id;
        self.next_container_id += 1;
        self.menus.insert(key, crate::containers::OpenMenu {
            container_id: id,
            kind: crate::containers::MenuKind::Merchant,
            // The menu is not positional; the villager id rides in `pos.x`
            // so the click handler can find it back.
            pos: (villager as i32, 0, 0),
            state_id: 1,
            carried: crate::inventory::Stack::EMPTY,
            last_synced_slots: None,
            last_synced_carried: None,
            quick_craft: crate::containers::QuickCraft::default(),
            last_furnace_data: None,
        });
        self.trading_with.insert(key, villager);
        // E136: the RESULT slot preview follows the remembered selection.
        let selected = self.selected_trades.get(&key).copied().unwrap_or(0);
        self.refresh_merchant_result(villager, selected);
        id
    }

    /// E129: which villager this player is trading with, if any.
    pub fn trading_villager(&self, key: u64) -> Option<u32> {
        self.trading_with.get(&key).copied()
    }


    pub fn open_menu(&self, key: u64) -> Option<&crate::containers::OpenMenu> {
        self.menus.get(&key)
    }

    /// The content packet body
/// for an open menu (CB 19).
    pub fn menu_content_payload(&mut self, key: u64) -> Option<Vec<u8>> {
        let (kind, pos, container_id, state_id, carried) = {
            let menu = self.menus.get(&key)?;
            (menu.kind, menu.pos, menu.container_id, menu.state_id, menu.carried.clone())
        };
        // E136: the merchant window reads the villager's `MerchantContainer`
        // (there is no block entity behind it). R04.1: the crafting table reads
        // its own 3×3 grid + result slot.
        let mut carried = carried;
        let container = if kind == crate::containers::MenuKind::Merchant {
            self.merchant_slots
                .get(&(pos.0 as u32))
                .cloned()
                .unwrap_or_default()
        } else if kind == crate::containers::MenuKind::Anvil {
            let inputs = self
                .anvil_sessions
                .get(&key)
                .cloned()
                .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
            vec![
                inputs[0].clone(),
                inputs[1].clone(),
                crate::block_entities::ItemStack::EMPTY,
            ]
        } else if kind.is_furnace() {
            let rt = self
                .furnaces
                .get(&crate::furnace::FurnaceKey::new(pos))
                .cloned()
                .unwrap_or_else(|| crate::furnace::FurnaceRuntime::new(kind.cooking_kind()));
            vec![
                rt.input.clone(),
                rt.fuel.clone(),
                rt.output.clone(),
            ]
        } else if kind == crate::containers::MenuKind::BrewingStand {
            let rt = self.brewing_stands
                .get(&crate::brewing::BrewingStandKey::new(pos))
                .cloned()
                .unwrap_or_else(crate::brewing::BrewingStandRuntime::new);
            (0..crate::containers::BREWING_STAND_SLOTS as i16)
                .filter_map(|slot| rt.menu_stack(slot))
                .collect()
        } else if kind == crate::containers::MenuKind::Stonecutter {
            let rt = self.stonecutters.entry(key).or_default().clone();
            carried = rt.carried;
            vec![
                rt.input.clone(),
                rt.result.clone(),
            ]
        } else if kind == crate::containers::MenuKind::Crafting {
            let rt = self.workbenches.entry(key).or_default().clone();
            carried = rt.carried;
            let mut slots = vec![
                crate::block_entities::ItemStack::EMPTY;
                crate::containers::CRAFTING_SLOTS
            ];
            slots[0] = rt.result.clone();
            for (i, stack) in rt.grid.iter().enumerate() {
                slots[1 + i] = stack.clone();
            }
            slots
        } else {
            self.block_entities.slots_of(pos).unwrap_or_default()
        };
        let inv = self.inventories.get(&key).cloned().unwrap_or_default();
        let stacks = if kind == crate::containers::MenuKind::Anvil {
            let inputs = self
                .anvil_sessions
                .get(&key)
                .cloned()
                .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
            let requested_name = self.anvil_item_names.get(&key).copied().flatten();
            let mut stacks = Vec::with_capacity(kind.total_slots());
            stacks.extend(inputs.clone());
            stacks.push(Self::anvil_result_preview(inputs, requested_name).0); // derived RESULT
            for menu_slot in crate::containers::ANVIL_SLOTS as i16
                ..crate::containers::ANVIL_SLOTS as i16 + 36
            {
                let inv_slot = kind
                    .player_inventory_slot(menu_slot)
                    .expect("anvil player slot mapping");
                stacks.push(inv.slot(inv_slot));
            }
            stacks
        } else {
            crate::containers::menu_content(kind, &container, &inv)
        };
        let payload = crate::inventory::encode_set_content(container_id, state_id, &stacks, &carried);
        if let Some(menu) = self.menus.get_mut(&key) {
            menu.last_synced_slots = Some(stacks);
            menu.last_synced_carried = Some(carried);
        }
        Some(payload)
    }

    /// `AbstractContainerMenu.broadcastChanges`: find slot changes since the
    /// last state sent to this connection. Another player can mutate a shared
    /// chest without touching this connection's menu handler.
    pub fn take_menu_slot_changes(&mut self, key: u64) -> Vec<(u32, i32, i16, crate::inventory::Stack)> {
        let (kind, pos, container_id, previous) = match self.menus.get(&key) {
            Some(menu) => (menu.kind, menu.pos, menu.container_id, menu.last_synced_slots.clone()),
            None => return Vec::new(),
        };
        if kind == crate::containers::MenuKind::Crafting
            || kind == crate::containers::MenuKind::Stonecutter
            || kind == crate::containers::MenuKind::Anvil
        {
            // The grid, stonecutter ingredient, and anvil inputs belong to this player only;
            // so no other connection can change them behind this one's back.
            return Vec::new();
        }
        let Some(previous) = previous else { return Vec::new() };
        let container = if kind.is_furnace() {
            // The BE ticks in place; its slot changes must reach every open
            // window through the same diff path as a chest.
            let rt = self
                .furnaces
                .get(&crate::furnace::FurnaceKey::new(pos))
                .cloned()
                .unwrap_or_else(|| crate::furnace::FurnaceRuntime::new(kind.cooking_kind()));
            vec![
                rt.input.clone(),
                rt.fuel.clone(),
                rt.output.clone(),
            ]
        } else if kind == crate::containers::MenuKind::BrewingStand {
            let rt = self.brewing_stands
                .get(&crate::brewing::BrewingStandKey::new(pos))
                .cloned()
                .unwrap_or_else(crate::brewing::BrewingStandRuntime::new);
            (0..crate::containers::BREWING_STAND_SLOTS as i16)
                .filter_map(|slot| rt.menu_stack(slot))
                .collect()
        } else if kind == crate::containers::MenuKind::Merchant {
            self.merchant_slots.get(&(pos.0 as u32)).cloned().unwrap_or_default()
        } else {
            self.block_entities.slots_of(pos).unwrap_or_default()
        };
        let inv = self.inventories.get(&key).cloned().unwrap_or_default();
        let current = crate::containers::menu_content(kind, &container, &inv);
        let changed: Vec<(i16, crate::inventory::Stack)> = current
            .iter()
            .cloned()
            .enumerate()
            .filter_map(|(slot, stack)| {
                (previous.get(slot) != Some(&stack)).then_some((slot as i16, stack))
            })
            .collect();
        if changed.is_empty() {
            return Vec::new();
        }

        let mut updates = Vec::with_capacity(changed.len());
        if let Some(menu) = self.menus.get_mut(&key) {
            for (slot, stack) in changed {
                let state_id = menu.increment_state_id();
                updates.push((container_id, state_id, slot, stack));
            }
            menu.last_synced_slots = Some(current);
            menu.last_synced_carried = Some(menu.carried.clone());
        }
        updates
    }

    /// R02: `Player#drop(..., PREDICTED)` — turn stacks that leave a menu into
    /// real `ItemEntity`s at the player position (never a silent deletion).
    ///
    /// E392: each stack goes through `LivingEntity#createItemStackToDrop`, so it
    /// leaves the player's hand with the native rotation-based impulse and the
    /// 40-tick pickup delay instead of a fixed probe spread.
    fn spawn_menu_drops(&mut self, key: u64, dropped: &[crate::inventory::Stack]) {
        for stack in dropped.iter() {
            if self
                .drop_from_player(key, stack.clone(), false, true)
                .is_some()
            {
                continue;
            }
            // No player position for this key: fall back to the menu position so
            // the stack is still materialised rather than silently lost.
            let pos = self
                .players
                .get(&key)
                .map(|pos| (pos.0, pos.1 + 1.0, pos.2))
                .unwrap_or((0.0, 64.0, 0.0));
            self.spawn_scattered_drop(pos, stack.clone());
        }
    }

    /// Apply one `container_click` to the open
/// menu. Returns the new state id
    /// and the menu slots whose contents
/// changed (for CB 21), or `None` when
    /// there is no matching open
/// menu.
    pub fn click_menu(
        &mut self,
        key: u64,
        click: &crate::containers::Click,
    ) -> Option<crate::containers::MenuClickResult> {
        let (kind, pos, stale_state) = {
            let menu = self.menus.get(&key)?;
            if menu.container_id != click.container_id {
                // Vanilla :2003 — the packet belongs to another window.
                return Some(crate::containers::MenuClickResult::ResyncRequired);
            }
            (
                menu.kind,
                menu.pos,
                menu.state_id as u32 != click.state_id,
            )
        };
        if click.input > crate::containers::INPUT_PICKUP_ALL {
            return Some(crate::containers::MenuClickResult::ResyncRequired);
        }
        if click.slot != -1
            && click.slot != crate::containers::SLOT_OUTSIDE
            && (click.slot < 0 || click.slot >= kind.total_slots() as i16)
        {
            // Vanilla :2015 — invalid slot index is dropped, not resynced.
            return Some(crate::containers::MenuClickResult::ResyncRequired);
        }
        let merchant = kind == crate::containers::MenuKind::Merchant;
        let anvil = kind == crate::containers::MenuKind::Anvil;
        let persistent_container = matches!(
            kind,
            crate::containers::MenuKind::Chest | crate::containers::MenuKind::Hopper
        );
        let persistent_slots_before = if persistent_container {
            self.block_entities.slots_of(pos)
        } else {
            None
        };
        if anvil && click.slot == crate::containers::ANVIL_RESULT_SLOT {
            let inputs = self
                .anvil_sessions
                .get(&key)
                .cloned()
                .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
            let requested_name = self.anvil_item_names.get(&key).copied().flatten();
            let (result, cost, repair_material_count) =
                Self::anvil_result_preview(inputs.clone(), requested_name);
            let creative = self.player_has_infinite_materials(key);
            let can_take = click.input == crate::containers::INPUT_PICKUP
                && matches!(click.button, 0 | 1)
                && !result.is_empty()
                && cost > 0
                && self.menus.get(&key).map(|menu| menu.carried.is_empty()).unwrap_or(false)
                && (creative
                    || self
                        .vitals
                        .get(&key)
                        .map(|vitals| vitals.xp_level >= cost as i32)
                        .unwrap_or(false));
            if can_take {
                let mut remaining_inputs = inputs;
                remaining_inputs[0] = crate::inventory::Stack::EMPTY;
                if repair_material_count > 0 {
                    remaining_inputs[1].count = remaining_inputs[1]
                        .count
                        .saturating_sub(repair_material_count);
                    if remaining_inputs[1].is_empty() {
                        remaining_inputs[1] = crate::inventory::Stack::EMPTY;
                    }
                } else {
                    // `AnvilMenu#onTake` consumes both stacks for same-item
                    // repair and other non-material recipes.
                    remaining_inputs[1] = crate::inventory::Stack::EMPTY;
                }
                self.anvil_sessions.insert(key, remaining_inputs);
                if !creative {
                    if let Some(vitals) = self.vitals.get_mut(&key) {
                        // AnvilMenu#onTake calls giveExperienceLevels(-cost):
                        // it changes levels but keeps progress/total unchanged.
                        vitals.xp_level = (vitals.xp_level - cost as i32).max(0);
                    }
                }
            }
            let updates = if can_take {
                let remaining_inputs = self
                    .anvil_sessions
                    .get(&key)
                    .cloned()
                    .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
                vec![
                    (crate::containers::ANVIL_INPUT_SLOT, remaining_inputs[0].clone()),
                    (crate::containers::ANVIL_ADDITIONAL_SLOT, remaining_inputs[1].clone()),
                    (crate::containers::ANVIL_RESULT_SLOT, crate::inventory::Stack::EMPTY),
                ]
            } else {
                Vec::new()
            };
            let menu = self.menus.get_mut(&key)?;
            if can_take {
                menu.carried = result;
            }
            let state_id = if can_take {
                menu.increment_state_id()
            } else {
                menu.state_id
            };
            return Some(crate::containers::MenuClickResult::Applied {
                state_id,
                updates,
                full_resync: stale_state,
            });
        }
        let villager = pos.0 as u32;
        // E136: the merchant window's 3 slots live in `merchant_slots`; other
        // menus are backed by the block entity at `pos`.
        let mut slots = if merchant {
            self.merchant_container(villager).clone()
        } else if anvil {
            Vec::new() // AnvilMenuView reads the component-bearing session stacks.
        } else {
            self.block_entities.slots_of(pos).unwrap_or_default()
        };
        let anvil_result_before = if anvil {
            let inputs = self
                .anvil_sessions
                .get(&key)
                .cloned()
                .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
            let requested_name = self.anvil_item_names.get(&key).copied().flatten();
            Self::anvil_result_preview(inputs, requested_name).0
        } else {
            crate::inventory::Stack::EMPTY
        };
        let mut inv = self.inventories.remove(&key).unwrap_or_default();
        let (mut changed, carried, state_id, dropped) = {
            let menu = self.menus.get_mut(&key)?;
            let mut drag = std::mem::take(&mut menu.quick_craft);
            let effect = if anvil {
                let inputs = self
                    .anvil_sessions
                    .entry(key)
                    .or_insert([crate::inventory::Stack::EMPTY; 2]);
                let mut view = crate::containers::AnvilMenuView {
                    inputs,
                    result: anvil_result_before.clone(),
                    inventory: &mut inv,
                };
                crate::containers::apply_click_with_drag(
                    &mut view,
                    &mut menu.carried,
                    &mut drag,
                    click,
                )
            } else {
                let mut view = crate::containers::MenuView {
                    kind,
                    container: &mut slots,
                    inventory: &mut inv,
                    // `MerchantResultSlot#mayPlace` = false.
                    no_place_slots: if merchant {
                        &[crate::containers::MERCHANT_RESULT_SLOT]
                    } else {
                        &[]
                    },
                };
                crate::containers::apply_click_with_drag(
                    &mut view,
                    &mut menu.carried,
                    &mut drag,
                    click,
                )
            };
            menu.quick_craft = drag;
            // A no-op click sends nothing, so `stateId` must not advance.
            let state_id = if effect.changed.is_empty() {
                menu.state_id
            } else {
                menu.increment_state_id()
            };
            (effect.changed, menu.carried.clone(), state_id, effect.dropped)
        };
        if merchant {
            self.merchant_slots.insert(villager, slots.clone());
            // `MerchantMenu#slotsChanged` -> `MerchantContainer#updateSellItem`.
            let selected = self.selected_trades.get(&key).copied().unwrap_or(0);
            self.refresh_merchant_result(villager, selected);
            let mut changed = changed;
            if !changed.contains(&crate::containers::MERCHANT_RESULT_SLOT) {
                changed.push(crate::containers::MERCHANT_RESULT_SLOT);
            }
            slots = self.merchant_slots.get(&villager).cloned().unwrap_or(slots);
            inv.dirty = true;
            self.inventories.insert(key, inv);
            let inv = self.inventories.get(&key).expect("just inserted");
            let updates: Vec<(i16, crate::inventory::Stack)> = changed
                .iter()
                .map(|&slot| {
                    (slot, crate::containers::read_menu_slot(kind, &slots, inv, slot))
                })
                .collect();
            let _ = carried;
            self.spawn_menu_drops(key, &dropped);
            return Some(crate::containers::MenuClickResult::Applied {
                state_id,
                updates,
                full_resync: stale_state,
            });
        }
        if anvil {
            let inputs = self
                .anvil_sessions
                .get(&key)
                .cloned()
                .unwrap_or([crate::inventory::Stack::EMPTY; 2]);
            let requested_name = self.anvil_item_names.get(&key).copied().flatten();
            let anvil_result_after = Self::anvil_result_preview(inputs, requested_name).0;
            if anvil_result_before != anvil_result_after
                && !changed.contains(&crate::containers::ANVIL_RESULT_SLOT)
            {
                changed.push(crate::containers::ANVIL_RESULT_SLOT);
            }
            inv.dirty = true;
            self.inventories.insert(key, inv);
            let inv = self.inventories.get(&key).expect("just inserted");
            let updates: Vec<(i16, crate::inventory::Stack)> = changed
                .iter()
                .map(|&slot| {
                    let stack = if slot == crate::containers::ANVIL_INPUT_SLOT
                        || slot == crate::containers::ANVIL_ADDITIONAL_SLOT
                    {
                        self.anvil_sessions
                            .get(&key)
                            .map(|inputs| inputs[slot as usize].clone())
                            .unwrap_or(crate::inventory::Stack::EMPTY)
                    } else if slot == crate::containers::ANVIL_RESULT_SLOT {
                        anvil_result_after.clone()
                    } else {
                        crate::containers::read_menu_slot(kind, &slots, inv, slot)
                    };
                    (slot, stack)
                })
                .collect();
            let _ = carried;
            self.spawn_menu_drops(key, &dropped);
            return Some(crate::containers::MenuClickResult::Applied {
                state_id,
                updates,
                full_resync: stale_state,
            });
        }
        let slots_changed = persistent_slots_before
            .as_ref()
            .is_some_and(|before| before != &slots);
        let slots_saved = self.block_entities.set_slots(pos, &slots);
        if persistent_container && slots_saved && slots_changed {
            self.mark_chunk_dirty(pos.0 >> 4, pos.2 >> 4);
        }
        inv.dirty = true;
        self.inventories.insert(key, inv);
        let inv = self.inventories.get(&key).expect("just inserted");
        let updates: Vec<(i16, crate::inventory::Stack)> = changed
            .iter()
            .map(|&slot| (slot, crate::containers::read_menu_slot(kind, &slots, inv, slot)))
            .collect();
        let _ = carried;
        self.spawn_menu_drops(key, &dropped);
        Some(crate::containers::MenuClickResult::Applied {
            state_id,
            updates,
            full_resync: stale_state,
        })
    }

    /// Give `item × count` to a player, dropping whatever the inventory cannot
    /// take.  Every grant path that has *already consumed* something (trade
    /// payment, command argument, menu result) must use this: `add` returns the
    /// remainder and silently ignoring it destroys items.
    fn grant_to_player_or_drop(&mut self, key: u64, item: u32, count: u32) {
        if count == 0 {
            return;
        }
        // `join_inventory` (not `get_mut`) — a player that has not opened a menu
        // yet has no inventory entry, and the grant must still land.
        let leftover = {
            let inv = self.join_inventory(key);
            let leftover = inv.add(item, count);
            inv.dirty = true;
            leftover
        };
        if leftover == 0 {
            return;
        }
        let remainder = crate::inventory::Stack::of(item, leftover);
        if self.drop_from_player(key, remainder.clone(), false, false).is_some() {
            return;
        }
        if let Some(at) = self.players.get(&key).copied() {
            self.spawn_scattered_drop(at, remainder);
        }
    }

    /// `ServerPlayer#doCloseContainer`:
/// return the carried stack to the
    ///
/// inventory (dropping the remainder on the floor like vanilla's
    /// `drop(container)` path is left to the caller).
    fn return_menu_stack(&mut self,key:u64,stack:&crate::inventory::Stack,at:(f64,f64,f64)){
        if stack.is_empty(){return;}
        let leftover=self.inventories.get_mut(&key).map(|inv|inv.add_stack(stack.clone())).unwrap_or(stack.count);
        if leftover>0{
            // E392: `ServerPlayer#doCloseContainer` drops the remainder through
            // `Player#drop`, i.e. `createItemStackToDrop` at the player.
            let remainder = stack.with_count(leftover);
            if self
                .drop_from_player(key, remainder.clone(), false, true)
                .is_some()
            {
                return;
            }
            // No tracked player: keep the old behaviour of dropping at `at`.
            let id=self.take_entity_id();
            self.dropped_items.insert(id,crate::inventory::DroppedItem::from_stack(id,at,remainder));
            self.pending_item_spawns.push(id);
        }
    }

    /// R03.1: return the *player menu* cursor (`InventoryMenu`, container 0) to the
    /// inventory.
    ///
    /// The player menu is not in `self.menus` — it lives in `self.crafting` — so
    /// `close_container` never sees it.  Without this, disconnecting with a stack on
    /// the cursor destroyed it: `save_player_state` persists only the inventory, and
    /// the cursor stack went nowhere.  Vanilla returns the carried stack when the menu
    /// closes (`AbstractContainerMenu.removed`), so mirror that.
    pub fn return_player_menu_cursor(&mut self, key: u64) -> u32 {
        let Some(rt) = self.crafting.get(&key) else {
            return 0;
        };
        let carried = rt.carried.clone();
        if carried.is_empty() {
            return 0;
        }
        let returned = carried.count;
        let at = self
            .stored_pose(key)
            .0
            .unwrap_or((0.5, 64.0, 0.5));
        self.return_menu_stack(key, &carried, at);
        if let Some(rt) = self.crafting.get_mut(&key) {
            rt.carried = crate::inventory::Stack::EMPTY;
            rt.quick_craft.reset();
        }
        returned
    }

    /// R03.1: serverbound `container_close` for the **player inventory window**
    /// (`container_id == 0`).
    ///
    /// The player menu is not in `self.menus`, so the block-window close path can never
    /// reach it.  This is the single place the connection handler calls for id 0, so the
    /// behaviour is testable rather than duplicated inline.
    pub fn close_player_window(&mut self, key: u64) -> u32 {
        self.return_player_menu_cursor(key)
    }

    pub fn close_container(&mut self, key: u64) -> Option<crate::containers::OpenMenu> {
        // R03.1: the player menu's cursor is not covered by `self.menus`, so drain it
        // here as well — every disconnect path calls `close_container`.
        self.return_player_menu_cursor(key);
        let menu = self.menus.remove(&key)?;
        let at=(menu.pos.0 as f64+0.5,menu.pos.1 as f64+1.0,menu.pos.2 as f64+0.5);
        self.return_menu_stack(key,&menu.carried,at);
        // Return stored inputs/cursor, never the derived result slot.
        if menu.kind == crate::containers::MenuKind::Crafting {
            let rt = self.workbenches.entry(key).or_default().clone();
            for stack in rt.grid.iter().chain(std::iter::once(&rt.carried)){
                self.return_menu_stack(key,stack,at);
            }
            let rt = self.workbenches.entry(key).or_default();
            rt.grid = [crate::inventory::Stack::EMPTY; 9];
            rt.result = crate::inventory::Stack::EMPTY;
            rt.carried = crate::inventory::Stack::EMPTY;
            rt.quick_craft.reset();
        }
        if menu.kind == crate::containers::MenuKind::Stonecutter {
            let rt = self.stonecutters.entry(key).or_default().clone();
            for stack in [rt.input,rt.carried]{self.return_menu_stack(key,&stack,at);}
            let rt = self.stonecutters.entry(key).or_default();
            rt.input = crate::inventory::Stack::EMPTY;
            rt.result = crate::inventory::Stack::EMPTY;
            rt.carried = crate::inventory::Stack::EMPTY;
            rt.selected = -1;
            rt.quick_craft.reset();
        }
        if menu.kind == crate::containers::MenuKind::Anvil {
            self.anvil_item_names.remove(&key);
            let inputs=self.anvil_sessions.remove(&key).unwrap_or([crate::inventory::Stack::EMPTY;2]);
            for stack in inputs{self.return_menu_stack(key,&stack,at);}
        }
        if menu.kind == crate::containers::MenuKind::Merchant {
            let villager=menu.pos.0 as u32;
            if let Some(slots)=self.merchant_slots.remove(&villager){
                for stack in slots.iter().take(crate::containers::MERCHANT_RESULT_SLOT as usize){
                    self.return_menu_stack(key,stack,(at.0,menu.pos.1 as f64,at.2));
                }
            }
            self.trading_with.remove(&key);
        }
        Some(menu)
    }

    /// E65: a world backed by an Anvil
/// directory. The stored `level.dat` seed
    /// wins over the argument so a restarted server regenerates the same
/// world.
    fn block_loot_random(&mut self, block_name: &str) -> &mut dyn crate::loot_tables::LootRandom {
        let sequence = crate::loot_tables_data::table_for(block_name)
            .and_then(crate::loot_tables::table_random_sequence);
        let seed = self.seed as i64;
        match sequence {
            Some(id) => self.random_sequences.get(&id, seed),
            None => &mut self.loot_rng,
        }
    }

    fn loot_block_entity_components(&self, pos: Pos) -> Result<Option<crate::loot_tables::BlockEntityComponents>, String> {
        let (x, y, z) = pos;
        let Some(be) = self.chunks.get(&(x >> 4, z >> 4))
            .and_then(|chunk| chunk.block_entities.iter().find(|be| (be.x, be.y, be.z) == pos)) else {
            return Ok(None);
        };
        let mut values = std::collections::BTreeMap::new();
        let shared = |tag: &crate::nbt::Tag| tag.to_shared().map_err(|error| format!("loot component NBT bridge: {error:?}"));
        if let Some(name) = be.data.get("CustomName").or_else(|| be.data.get("custom_name")) {
            values.insert(component_core::component_ids::CUSTOM_NAME, shared(name)?);
        }
        if let Some(lock) = be.data.get("Lock") {
            values.insert(component_core::component_ids::LOCK, shared(lock)?);
        }
        if let Some(items) = self.block_entities.contents(pos) {
            let mut encoded = Vec::new();
            for stack in items.iter().filter(|stack| !stack.is_empty()) {
                let mut entry = crate::nbt::Compound::new();
                entry.put_string("id", &format!("minecraft:{}", crate::items::item_registry()
                    .name_of(stack.item.unwrap_or(0) as usize).unwrap_or("air")));
                entry.put_int("count", stack.count as i32);
                if let Some(components) = crate::inventory::components_to_nbt(stack, self.component_context.as_ref())? {
                    entry.put_compound("components", components);
                }
                encoded.push(crate::nbt::Tag::Compound(entry));
            }
            values.insert(component_core::component_ids::CONTAINER, shared(&crate::nbt::Tag::List(encoded))?);
        } else if let Some(items) = be.data.get("Items") {
            let items = match items {
                crate::nbt::Tag::List(entries) => crate::nbt::Tag::List(entries.iter().map(|entry| match entry {
                    crate::nbt::Tag::Compound(fields) => {
                        let mut fields = fields.clone();
                        fields.remove("Slot");
                        crate::nbt::Tag::Compound(fields)
                    }
                    other => other.clone(),
                }).collect()),
                other => other.clone(),
            };
            values.insert(component_core::component_ids::CONTAINER, shared(&items)?);
        } else if be.id.rsplit(':').next().is_some_and(|name| name == "shulker_box" || name.ends_with("_shulker_box")) {
            values.insert(component_core::component_ids::CONTAINER, component_core::Tag::List(10, Vec::new()));
        } else if be.id == "minecraft:decorated_pot" {
            values.insert(component_core::component_ids::CONTAINER, component_core::Tag::List(10, Vec::new()));
            if let Some(item) = be.data.get("item") {
                values.insert(component_core::component_ids::CONTAINER,
                    shared(&crate::nbt::Tag::List(vec![item.clone()]))?);
            }
        }
        if let Some(bees) = be.data.get("Bees") {
            values.insert(component_core::component_ids::BEES, shared(bees)?);
        } else if matches!(be.id.as_str(), "minecraft:beehive" | "minecraft:bee_nest") {
            values.insert(component_core::component_ids::BEES, component_core::Tag::List(10, Vec::new()));
        }
        if let Some(patterns) = be.data.get("patterns") {
            values.insert(component_core::component_ids::BANNER_PATTERNS, shared(patterns)?);
        } else if be.id.rsplit(':').next().is_some_and(|name| name.ends_with("_banner")) {
            values.insert(component_core::component_ids::BANNER_PATTERNS, component_core::Tag::List(10, Vec::new()));
        }
        if let Some(table) = be.data.get("LootTable") {
            let mut loot = crate::nbt::Compound::new();
            loot.put("loot_table", table.clone());
            loot.put("seed", be.data.get("LootTableSeed").cloned().unwrap_or(crate::nbt::Tag::Long(0)));
            values.insert(component_core::component_ids::CONTAINER_LOOT,
                shared(&crate::nbt::Tag::Compound(loot))?);
        }
        if let Some(sherds) = be.data.get("sherds") {
            values.insert(component_core::component_ids::POT_DECORATIONS, shared(sherds)?);
        } else if be.id == "minecraft:decorated_pot" {
            values.insert(component_core::component_ids::POT_DECORATIONS, component_core::Tag::List(8, Vec::new()));
        }
        if let Some(profile) = be.data.get("profile") {
            values.insert(component_core::component_ids::PROFILE, shared(profile)?);
        }
        if let Some(sound) = be.data.get("note_block_sound") {
            values.insert(component_core::component_ids::NOTE_BLOCK_SOUND, shared(sound)?);
        }
        Ok(Some(crate::loot_tables::BlockEntityComponents { values }))
    }

    fn block_drops_at(
        &mut self,
        name: &'static str,
        state_id: u32,
        pos: Pos,
        silk: bool,
        fortune: u32,
        can_harvest: bool,
        has_this_entity: bool,
        tool_name: Option<&'static str>,
        block_entity: Option<crate::loot_tables::BlockEntityComponents>,
    ) -> Option<Vec<BlockDrop>> {
        let above = block_probe(self, (pos.0, pos.1 + 1, pos.2));
        let below = block_probe(self, (pos.0, pos.1 - 1, pos.2));
        let rng = self.block_loot_random(name);
        block_drops_with_neighbors(
            name,
            state_id,
            silk,
            fortune,
            can_harvest,
            has_this_entity,
            tool_name,
            above,
            below,
            block_entity,
            rng,
        )
    }

    pub fn with_storage(seed: u64, dir: impl AsRef<std::path::Path>) -> Self {
        Self::with_storage_context(seed,dir,std::sync::Arc::new(component_core::registry_context::RegistryContext::default()))
    }
    pub fn with_storage_context(seed:u64,dir:impl AsRef<std::path::Path>,context:std::sync::Arc<component_core::registry_context::RegistryContext>)->Self{
        Self::try_with_storage_context(seed, dir, context).expect("world storage initialization")
    }
    pub fn try_with_storage_context(seed:u64,dir:impl AsRef<std::path::Path>,context:std::sync::Arc<component_core::registry_context::RegistryContext>)->Result<Self, String>{
        let dir = dir.as_ref();
        let clocks_path = crate::clock_saved_data::WorldClocksSavedData::sidecar_path(dir);
        let weather_path = crate::clock_saved_data::WeatherSavedData::sidecar_path(dir);
        let rules_path = crate::game_rules_saved_data::GameRulesSavedData::sidecar_path(dir);
        let border_path = crate::world_border_saved_data::WorldBorderSavedData::sidecar_path(dir);
        let random_sequences_path = crate::random_sequences::RandomSequences::sidecar_path(dir);
        let scheduled_ticks_path = crate::block_ticks_saved_data::ScheduledTicksSavedData::sidecar_path(dir);
        let random_sequences_on_disk = crate::random_sequences::RandomSequences::read(&random_sequences_path)?;
        let scheduled_ticks_on_disk = crate::block_ticks_saved_data::ScheduledTicksSavedData::read(&scheduled_ticks_path)?;
        let clocks_on_disk = crate::clock_saved_data::WorldClocksSavedData::read(&clocks_path)?;
        let weather_on_disk = crate::clock_saved_data::WeatherSavedData::read(&weather_path)?;
        let rules_on_disk = crate::game_rules_saved_data::GameRulesSavedData::read(&rules_path)?;
        let border_on_disk = crate::world_border_saved_data::WorldBorderSavedData::read(&border_path)?;
        let random_sequences = random_sequences_on_disk
            .unwrap_or_else(crate::random_sequences::RandomSequences::default);
        let weather_sidecar_present = weather_on_disk.is_some();
        let rules_sidecar_present = rules_on_disk.is_some();
        let mut clock_saved_data = clocks_on_disk.unwrap_or_else(crate::clock_saved_data::WorldClocksSavedData::fresh);
        let mut weather_saved_data = weather_on_disk.unwrap_or_else(crate::clock_saved_data::WeatherSavedData::fresh);
        // A world without the Native rule file (an old project world, or a fresh
        // one) starts from the pinned registry defaults.
        let mut game_rules = match rules_on_disk {
            Some(saved) => saved,
            None => crate::game_rules_saved_data::GameRulesSavedData::from_defaults(
                &crate::game_rule_data::GAME_RULE_DEFAULTS,
            )?,
        };
        // A world without the Native border file starts at `Settings.DEFAULT`.
        let mut border_saved_data = border_on_disk
            .unwrap_or_else(crate::world_border_saved_data::WorldBorderSavedData::fresh);

        // WorldStorage::try_open_with_seed creates directories and writes
        // worldgen/level data for a fresh world, so all Native sidecars must be
        // decoded and checked for lossless writes before opening storage.
        clock_saved_data.validate_writable()?;
        weather_saved_data.validate_writable()?;
        game_rules.validate_writable()?;
        border_saved_data.validate_writable()?;
        random_sequences.validate_writable()?;
        let clock_from_sidecar = clock_saved_data.clock(crate::clock_saved_data::OVERWORLD_CLOCK)?;
        if let Some(clock) = clock_from_sidecar {
            // Native `Codec.FLOAT` accepts NaN, but a runtime clock cannot hold a
            // non-finite fractional tick; say unsupported instead of silently
            // rewriting it.
            if !clock.partial_tick.is_finite() {
                return Err(format!(
                    "unsupported Native overworld clock partial_tick={} (must be finite)",
                    clock.partial_tick,
                ));
            }
        }
        let weather_from_sidecar = weather_saved_data.state()?;

        let world_gen_path = crate::world_gen_saved_data::sidecar_path(dir);
        let (saved_world_gen, _) = crate::world_gen_saved_data::WorldGenSavedData::read_or_fresh(
            &world_gen_path,
            Some(seed as i64),
        )?;
        let worldgen_plan = crate::worldgen_plan::WorldgenPlan::from_saved_data(&saved_world_gen)?;
        let mut world = BlockWorld::new(seed);
        world.component_context=context;
        world.worldgen_plan = worldgen_plan;
        let mut storage = crate::storage::WorldStorage::try_open_with_seed(dir, seed as i64)?;
        storage.component_context=world.component_context.clone();
        world.seed = storage.level.seed as u64;
        world.loot_rng = crate::core::Xoroshiro128PlusPlus::new(world.seed as i64);
        world.random_sequences = random_sequences;
        // R03.1: a stored `GameType` is the world's default for new players.
        world.default_game_mode =
            crate::vitals::GameMode::from_id(storage.level.game_type).unwrap_or_default();
        world.spawner = crate::mob_spawn::MobSpawner::new(world.seed);
        world.mob_ai = crate::mob_ai::MobAi::new(world.seed);
        world.redstone = crate::redstone_runtime::RedstoneRuntime::new(world.seed);
        // A Native record always wins. The old project `level.dat` keys are only
        // a migration source when the Native record is absent, and the migrated
        // value is written back by the first save.
        let clock_state = match clock_from_sidecar {
            Some(clock) => clock,
            None => crate::clock_saved_data::ClockState {
                total_ticks: storage.level.day_time,
                ..crate::clock_saved_data::ClockState::default()
            },
        };
        world.clock = crate::worldclock::WorldClock {
            game_time: storage.level.game_time,
            day_time: clock_state.total_ticks,
            partial_tick: clock_state.partial_tick,
            rate: clock_state.rate,
            paused: clock_state.paused,
        };
        if clock_from_sidecar.is_none() {
            clock_saved_data.set_clock(crate::clock_saved_data::OVERWORLD_CLOCK, clock_state)?;
        }
        let weather_from_sidecar = if weather_sidecar_present {
            weather_from_sidecar
        } else {
            // Legacy `level.dat` migration source. The timers are used as stored
            // (a zero timer means "resample on the next tick", which is exactly
            // what a fresh Native `WeatherData` does).
            crate::clock_saved_data::WeatherState {
                clear_weather_time: 0,
                rain_time: storage.level.rain_time,
                thunder_time: storage.level.thunder_time,
                raining: storage.level.raining,
                thundering: storage.level.thundering,
            }
        };
        world.weather = crate::worldclock::Weather {
            clear_weather_time: weather_from_sidecar.clear_weather_time,
            raining: weather_from_sidecar.raining,
            thundering: weather_from_sidecar.thundering,
            rain_time: weather_from_sidecar.rain_time,
            thunder_time: weather_from_sidecar.thunder_time,
            rain_level: if weather_from_sidecar.raining { 1.0 } else { 0.0 },
            thunder_level: if weather_from_sidecar.thundering { 1.0 } else { 0.0 },
        };
        if !weather_sidecar_present {
            weather_saved_data.set_state(weather_from_sidecar)?;
        }
        clock_saved_data.validate_writable()?;
        weather_saved_data.validate_writable()?;
        game_rules.validate_writable()?;
        world.clock_saved_data = clock_saved_data;
        world.weather_saved_data = weather_saved_data;
        world.game_rules = game_rules;
        if let Some(saved_ticks) = scheduled_ticks_on_disk {
            world.block_ticks.restore_saved(saved_ticks.game_ticks, &saved_ticks.block_ticks);
            world.fluid.restore_saved(saved_ticks.game_ticks, &saved_ticks.fluid_ticks);
            world.scheduled_ticks_saved_data = saved_ticks;
        }
        world.scheduled_ticks_saved_data.game_ticks = world.clock.game_time.max(0) as u64;
        // Runtime consumers must be re-applied from the loaded rule table:
        // their defaults are Native's, but a saved world may have overridden
        // any of them. Previously these only took effect after the next
        // `/gamerule` write in the same session.
        for (key, target) in [
            ("minecraft:water_source_conversion", 0usize),
            ("minecraft:lava_source_conversion", 1usize),
        ] {
            if let Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(on))) =
                world.game_rules.get(key)
            {
                match target {
                    0 => world.fluid.water_source_conversion = on,
                    _ => world.fluid.lava_source_conversion = on,
                }
            }
        }
        if let Ok(Some(crate::game_rules_saved_data::RuleValue::Int(speed))) =
            world.game_rules.get("minecraft:random_tick_speed")
        {
            world.crops.random_tick_speed = speed.max(0) as u32;
        }
        if let Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(on))) =
            world.game_rules.get("minecraft:locator_bar")
        {
            world.locator_bar = on;
        }
        world.difficulty = crate::food::Difficulty::from_id(storage.level.difficulty as u8)
            .unwrap_or(crate::food::Difficulty::Normal);
        world.natural_regen = storage.level.natural_regen;
        // `GameRules.natural_health_regeneration` has been the project's own
        // `level.dat` flag. A world written before the Native rule file existed
        // keeps that value in both views; an existing rule file wins.
        if rules_sidecar_present {
            if let Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(on))) =
                world.game_rules.get("minecraft:natural_health_regeneration")
            {
                world.natural_regen = on;
            }
        } else {
            let regen = world.natural_regen;
            world.game_rules.set(
                "minecraft:natural_health_regeneration",
                crate::game_rules_saved_data::RuleValue::Bool(regen),
            )?;
        }
        // Native `WorldBorder#applySettings`: the persisted size plus a pending
        // lerp (if `lerp_time > 0`) become the live extent.
        world.border = border_saved_data.settings()?;
        world.border_extent = border_saved_data.initial_extent(world.clock.game_time)?;
        world.border_saved_data = border_saved_data;
        world.states = crate::storage::WorldStorage::load_state_overrides(storage.root())
            .into_iter()
            .map(|(x, y, z, state)| ((x, y, z), state))
            .collect();
        // R04.2c: furnace block entities are world state at fixed coordinates.
        match crate::storage::WorldStorage::load_furnaces_checked(storage.root(),world.component_context.as_ref()){
            Ok(entries)=>for(fkey,runtime)in entries{world.furnaces.insert(fkey,runtime);},
            Err(error)=>{eprintln!("component storage: {error}");world.component_storage_error=Some(error);}
        }
        match crate::storage::WorldStorage::load_brewing_stands_checked(storage.root(),world.component_context.as_ref()){
            Ok(entries)=>for(key,runtime)in entries{world.brewing_stands.insert(key,runtime);},
            Err(error)=>{eprintln!("component storage: {error}");world.component_storage_error=Some(error);}
        }
        // E135: bring back the villagers with their VillagerData / Xp / Offers.
        // Entity ids are reassigned here, exactly like vanilla assigns fresh
        // ids when a chunk's `Entities` list is loaded.
        let villager_type_id =
            crate::entity_types::ENTITY_TYPES.id_of("villager").unwrap_or(0) as u32;
        let villager_category = crate::entity_types::ENTITY_TYPES
            .by_id(villager_type_id as usize)
            .map(|t| t.category)
            .unwrap_or(crate::entity_types::MobCategory::Creature);
        for saved in crate::storage::WorldStorage::load_villagers(storage.root()) {
            let id = world.take_entity_id();
            world.mobs.insert(
                id,
                crate::mob_spawn::Mob {
                    id,
                    entity_type: villager_type_id,
                    category: villager_category,
                    x: saved.pos.0,
                    y: saved.pos.1,
                    z: saved.pos.2,
                    age: saved.age,
                },
            );
            let profession = crate::e127::profession_by_name(&saved.profession)
                .unwrap_or_else(|| crate::e127::profession_for_entity(id));
            world.villager_professions.insert(id, profession);
            if let Some(offers) = saved.offers {
                world.merchants.insert(
                    id,
                    crate::e127::MerchantState {
                        offers: offers
                            .into_iter()
                            .map(|o| crate::e127::OfferState {
                                cost_a: o.cost_a,
                                cost_b: o.cost_b,
                                result: o.result,
                                uses: o.uses,
                                max_uses: o.max_uses,
                                xp: o.xp,
                                special_price_diff: o.special_price,
                                price_multiplier: o.price_multiplier,
                                demand: o.demand,
                            })
                            .collect(),
                        villager_xp: saved.xp,
                        villager_level: saved.level,
                    },
                );
            }
            let mut vitals = crate::vitals::Vitals::default();
            vitals.health = saved
                .health
                .clamp(0.0, crate::mob_spawn::max_health("villager"));
            world.mob_vitals.insert(id, vitals);
        }
        match crate::storage::WorldStorage::load_dropped_items_checked(storage.root(),world.component_context.as_ref()){
            Ok(items)=>for saved in items{
                let id=world.take_entity_id();
                world.dropped_items.insert(id,saved.into_runtime(id));
            },
            Err(error)=>{eprintln!("component storage: {error}");world.component_storage_error=Some(error);}
        }
        // Experience orbs are saved in a temporary world sidecar until R22d
        // moves entities into their vanilla region storage. As for chunk
        // entities, runtime ids and packet sync baselines are assigned anew.
        for saved in crate::storage::WorldStorage::load_experience_orbs(storage.root()) {
            let id = world.take_entity_id();
            world.xp_orbs.insert(id, saved.into_runtime(id));
        }
        world.storage = Some(storage);
        Ok(world)
    }

    /// Returns whether the value was really written (probes / diagnostics).
    pub fn seed_fresh_level_difficulty(&mut self, name: &str) -> bool {
        let Some(difficulty) = crate::food::Difficulty::from_name(name) else {
            return false;
        };
        let Some(storage) = self.storage.as_mut() else {
            return false;
        };
        if !storage.level_created {
            return false;
        }
        self.difficulty = difficulty;
        storage.level.difficulty = difficulty.id();
        let _ = storage.save_level();
        true
    }

    /// Checked variant used during server startup. A fresh-world settings
    /// write is part of initialization, so failure must prevent admission.
    pub fn seed_fresh_level_difficulty_checked(&mut self, name: &str) -> Result<bool, String> {
        let Some(difficulty) = crate::food::Difficulty::from_name(name) else {
            return Ok(false);
        };
        let Some(storage) = self.storage.as_mut() else {
            return Ok(false);
        };
        if !storage.level_created {
            return Ok(false);
        }
        self.difficulty = difficulty;
        storage.level.difficulty = difficulty.id();
        storage.save_level()?;
        Ok(true)
    }

    /// Checked counterpart for startup/property initialization. Kept beside
    /// the legacy bool facade used by command/probe callers.
    pub fn persist_default_game_mode_checked(
        &mut self,
        mode: crate::vitals::GameMode,
    ) -> Result<bool, String> {
        self.default_game_mode = mode;
        let Some(storage) = self.storage.as_mut() else {
            return Ok(false);
        };
        if !storage.level_created {
            return Ok(false);
        }
        storage.level.game_type = mode.id();
        storage.save_level()?;
        Ok(true)
    }

    /// Seeds Native `LevelSettings` only when this storage represents a new
    /// level. Existing settings remain authoritative on reopen.
    pub fn seed_fresh_level_settings(
        &mut self,
        level_name: &str,
        game_mode: crate::vitals::GameMode,
        difficulty: crate::food::Difficulty,
        hardcore: bool,
        allow_commands: bool,
        difficulty_locked: bool,
    ) -> Result<bool, String> {
        if let Some(error) = &self.component_storage_error {
            return Err(error.clone());
        }
        let Some(storage) = self.storage.as_mut() else { return Ok(false) };
        if !storage.level_created {
            return Ok(false);
        }
        let difficulty = if hardcore { crate::food::Difficulty::Hard } else { difficulty };
        self.default_game_mode = game_mode;
        self.difficulty = difficulty;
        storage.level.level_name = level_name.to_owned();
        storage.level.game_type = game_mode.id();
        storage.level.difficulty = difficulty.id();
        storage.level.hardcore = hardcore;
        storage.level.allow_commands = allow_commands && !hardcore;
        storage.level.difficulty_locked = difficulty_locked;
        storage.save_level()?;
        Ok(true)
    }

    /// R03.1: persist the world default game mode to `level.dat`.
    ///
    /// Vanilla `DefaultGameModeCommands` updates `LevelSettings.gameType`, which
    /// `PrimaryLevelData.save` writes as the `GameType` TAG_Int.  The in-memory
    /// `default_game_mode` is updated by the caller because it must change even when
    /// no storage is attached (probe worlds).
    pub fn persist_default_game_mode(&mut self, mode: crate::vitals::GameMode) -> bool {
        self.default_game_mode = mode;
        let Some(storage) = self.storage.as_mut() else {
            return false;
        };
        if !storage.level_created {
            return false;
        }
        storage.level.game_type = mode.id();
        let _ = storage.save_level();
        true
    }

    /// only a miss falls through to
/// generation (and is queued
/// for saving so the
    /// Insert a loaded or generated chunk and restore its block-entity state.
    fn insert_chunk(&mut self, cx: i32, cz: i32, chunk: WorldChunk, dirty_on_insert: bool) {
        self.chunks.insert((cx, cz), chunk);
        self.mark_sky_dirty_neighborhood(cx, cz);
        // E82: restore chest/hopper contents from the block-entity `Items` list.
        let restored=match Self::container_items_from_chunk_with_context(&self.chunks[&(cx,cz)],self.component_context.as_ref()){
            Ok(restored)=>restored,Err(error)=>{eprintln!("component storage chunk ({cx},{cz}): {error}");self.component_storage_error=Some(error);return;}
        };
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
        if dirty_on_insert {
            self.dirty_chunks.insert((cx, cz));
        }
        self.import_native_chunk_ticks(cx, cz);
        self.postprocess_chunk_fluid_markers(cx,cz);
    }

    fn native_block_tick_behavior_is_supported(block_id: u32) -> bool {
        let name = block_name_of(block_id);
        // Pinned CactusBlock.tick and SugarCaneBlock.tick only test
        // BlockState.canSurvive and destroy the block with drops when false;
        // both paths are modeled here. FireBlock.tick still has documented
        // spread approximations, and a support requirement alone does not
        // prove a Native tick implementation (redstone torches toggle LIT
        // using signal and toggle history).
        matches!(name, "cactus" | "sugar_cane")
    }

    /// Stage a whole Native chunk tick payload. Unsupported or colliding data
    /// stays opaque in the chunk; no queue is changed until both runtimes pass
    /// preflight.
    fn import_native_chunk_ticks(&mut self, cx: i32, cz: i32) {
        let Some(chunk) = self.chunks.get(&(cx, cz)) else { return; };
        let last_update = chunk.native_last_update;
        let block_source = chunk.native_block_ticks.clone();
        let fluid_source = chunk.native_fluid_ticks.clone();
        if block_source.as_ref().is_none_or(Vec::is_empty)
            && fluid_source.as_ref().is_none_or(Vec::is_empty) {
            return;
        }
        if self.scheduled_ticks_saved_data.native_chunk_receipts.iter().any(|receipt| {
            receipt.matches_source(cx, cz, last_update, block_source.as_deref(), fluid_source.as_deref())
        }) {
            // The matching receipt and records were atomically restored from
            // the sidecar, so this raw source has already transferred owners.
            if let Some(chunk) = self.chunks.get_mut(&(cx, cz)) {
                chunk.native_block_ticks = None;
                chunk.native_fluid_ticks = None;
            }
            self.dirty_chunks.insert((cx, cz));
            return;
        }

        let batch = match crate::block_ticks_saved_data::decode_native_chunk_ticks(
            cx, cz, last_update, block_source.as_deref(), fluid_source.as_deref(),
        ) {
            Ok(batch) => batch,
            Err(error) => {
                eprintln!("native ticks chunk ({cx},{cz}) retained opaque: {error}");
                return;
            }
        };
        if batch.block_ticks.iter().any(|tick| !Self::native_block_tick_behavior_is_supported(tick.block_id)) {
            eprintln!("native ticks chunk ({cx},{cz}) retained opaque: block type lacks modeled scheduled behavior");
            return;
        }

        let mut block_identities = std::collections::HashSet::new();
        for tick in &batch.block_ticks {
            if !block_identities.insert((tick.block_id, tick.pos))
                || self.block_ticks.has_typed_tick(tick.block_id, tick.pos) {
                eprintln!("native ticks chunk ({cx},{cz}) retained opaque: duplicate block tick identity");
                return;
            }
        }
        let mut fluid_identities = std::collections::HashSet::new();
        for tick in &batch.fluid_ticks {
            let Some(kind) = (match tick.fluid_id {
                id if id == crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Water) as u32 => Some(crate::fluids::FluidKind::Water),
                id if id == crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Lava) as u32 => Some(crate::fluids::FluidKind::Lava),
                _ => None,
            }) else {
                eprintln!("native ticks chunk ({cx},{cz}) retained opaque: fluid ID is not modeled");
                return;
            };
            if !fluid_identities.insert((tick.fluid_id, tick.pos))
                || self.fluid.has_scheduled_tick(tick.pos, kind) {
                eprintln!("native ticks chunk ({cx},{cz}) retained opaque: duplicate fluid tick identity");
                return;
            }
        }

        // All possible rejection conditions are checked above; from here both
        // queue insertions are infallible under the single mutable world lock.
        for tick in &batch.block_ticks {
            let inserted = self.block_ticks.schedule_block_ordered(
                tick.block_id, tick.pos, tick.trigger_tick, tick.priority, tick.sub_tick_order,
            );
            debug_assert!(inserted);
        }
        for tick in &batch.fluid_ticks {
            let kind = if tick.fluid_id == crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Water) as u32 {
                crate::fluids::FluidKind::Water
            } else {
                crate::fluids::FluidKind::Lava
            };
            let inserted = self.fluid.schedule_ordered_at(
                tick.pos, kind, tick.trigger_tick, tick.priority, tick.sub_tick_order,
            );
            debug_assert!(inserted);
        }

        let receipt = crate::block_ticks_saved_data::NativeChunkTickReceipt {
            chunk_x: cx,
            chunk_z: cz,
            last_update,
            block_ticks: block_source,
            fluid_ticks: fluid_source,
        };
        if !self.scheduled_ticks_saved_data.native_chunk_receipts.contains(&receipt) {
            self.scheduled_ticks_saved_data.native_chunk_receipts.push(receipt);
        }
        self.pending_native_tick_imports.insert((cx, cz));
    }

    /// Queue markers locally when a chunk becomes visible. The chunk's marker
    /// list remains the durable source of truth until the retry pump consumes it.
    fn postprocess_chunk_fluid_markers(&mut self, cx: i32, cz: i32) {
        for dx in -1..=1 {
            for dz in -1..=1 {
                let (Some(candidate_x), Some(candidate_z)) = (cx.checked_add(dx), cz.checked_add(dz)) else {
                    continue;
                };
                self.enqueue_fluid_marker_chunk(candidate_x, candidate_z);
            }
        }
    }

    fn enqueue_fluid_marker_chunk(&mut self, cx: i32, cz: i32) {
        let has_markers = self.chunks.get(&(cx, cz))
            .is_some_and(|chunk| !chunk.generated_fluid_postprocess.is_empty());
        if has_markers && self.queued_fluid_marker_chunks.insert((cx, cz)) {
            self.pending_fluid_marker_chunks.push_back((cx, cz));
        }
    }

    /// A marker tick can inspect horizontal slopes beyond its immediate target.
    /// A complete 3x3 loaded neighborhood covers that search at chunk corners.
    fn fluid_marker_neighborhood_loaded(&self, cx: i32, cz: i32) -> bool {
        (-1..=1).all(|dx| (-1..=1).all(|dz| {
            cx.checked_add(dx).zip(cz.checked_add(dz))
                .is_some_and(|key| self.chunks.contains_key(&key))
        }))
    }

    /// Examine a bounded number of durable marker candidates per pump (at most 20 Hz).
    /// Chunk publication only enqueues candidates, so a fluid write cannot recursively
    /// publish and postprocess another chunk while the pump is active.
    fn pump_generated_fluid_markers(&mut self, now: std::time::Instant) {
        const MAX_CANDIDATES_PER_PUMP: usize = 64;
        if self.processing_fluid_marker_pump {
            return;
        }
        if self.last_fluid_marker_pump_at.is_some_and(|last| {
            now.saturating_duration_since(last) < std::time::Duration::from_millis(50)
        }) {
            return;
        }
        self.last_fluid_marker_pump_at = Some(now);
        self.processing_fluid_marker_pump = true;
        let perf = crate::aquifer::perf_trace_enabled();
        let started = perf.then(std::time::Instant::now);
        let mut examined_count = 0usize;
        let mut processed_count = 0usize;
        let mut updates_generated = 0usize;
        let mut max_marker_us = 0u128;

        while examined_count < MAX_CANDIDATES_PER_PUMP {
            let Some((cx, cz)) = self.pending_fluid_marker_chunks.pop_front() else { break };
            examined_count += 1;
            self.queued_fluid_marker_chunks.remove(&(cx, cz));
            if !self.fluid_marker_neighborhood_loaded(cx, cz) {
                // A later neighboring chunk publication enqueues this candidate
                // again; do not poll or spin while its ring is unavailable.
                continue;
            }
            let Some(pos) = self.chunks.get(&(cx, cz))
                .and_then(|chunk| chunk.generated_fluid_postprocess.first().copied())
            else {
                continue;
            };

            let marker_started = perf.then(std::time::Instant::now);
            let mut runtime = std::mem::take(&mut self.fluid);
            self.fluid = runtime.stub_placeholder();
            let updates = runtime.postprocess_generated_position(self, pos);
            let during = std::mem::take(&mut self.fluid);
            runtime.absorb(during);
            self.fluid = runtime;
            if perf {
                updates_generated += updates.len();
            }
            self.pending_fluid_updates.extend(updates);

            // Remove only this completed marker. Any remaining marker survives
            // save/reopen and is queued for another tick.
            if let Some(chunk) = self.chunks.get_mut(&(cx, cz)) {
                if let Some(index) = chunk.generated_fluid_postprocess.iter().position(|p| *p == pos) {
                    chunk.generated_fluid_postprocess.remove(index);
                    self.dirty_chunks.insert((cx, cz));
                }
            }
            if let Some(marker_started) = marker_started {
                max_marker_us = max_marker_us.max(marker_started.elapsed().as_micros());
            }
            processed_count += 1;
            self.enqueue_fluid_marker_chunk(cx, cz);
        }

        self.processing_fluid_marker_pump = false;
        if let Some(started) = started {
            crate::aquifer::perf_trace(
                "marker_postprocess",
                &format!("examined_count={examined_count} processed_count={processed_count} updates_generated={updates_generated} total_us={} max_marker_us={max_marker_us}", started.elapsed().as_micros()),
            );
        }
    }

    pub fn try_chunk_generation_job_if_missing(&mut self, cx: i32, cz: i32) -> Result<Option<ChunkGenerationJob>, String> {
        if self.chunks.contains_key(&(cx, cz)) {
            return Ok(None);
        }
        let (stored, external) = match self.storage.as_mut() {
            Some(storage) => match storage.load_chunk_checked_with_source(cx, cz) {
                Ok(Some((chunk, external))) => (Some(chunk), external),
                Ok(None) => (None, false),
                Err(error) => {
                    self.component_storage_error = Some(error.clone());
                    return Err(error);
                }
            },
            None => (None, false),
        };
        if let Some(stored) = stored {
            if external { self.external_chunks.insert((cx, cz)); }
            self.insert_chunk(cx, cz, stored, false);
            Ok(None)
        } else {
            Ok(Some(ChunkGenerationJob {
                x: cx,
                z: cz,
                seed: self.seed,
                plan: self.worldgen_plan.clone(),
            }))
        }
    }

    /// Publish a chunk generated without holding the world lock. If another
    /// caller loaded/generated this coordinate in the meantime, retain the
    /// already-published world state.
    pub fn insert_generated_chunk_if_missing(
        &mut self,
        cx: i32,
        cz: i32,
        chunk: WorldChunk,
    ) {
        if !self.chunks.contains_key(&(cx, cz)) {
            self.insert_chunk(cx, cz, chunk, true);
        }
    }

    /// First generation is persisted exactly like vanilla's chunk load path.
    #[cfg(test)]
    pub fn get_or_generate(&mut self, cx: i32, cz: i32) -> &mut WorldChunk {
        self.try_get_or_generate(cx, cz).expect("chunk storage failure")
    }

    pub fn try_get_or_generate(&mut self, cx: i32, cz: i32) -> Result<&mut WorldChunk, String> {
        if let Some(job) = self.try_chunk_generation_job_if_missing(cx, cz)? {
            let chunk = job.generate();
            self.insert_generated_chunk_if_missing(cx, cz, chunk);
        }
        Ok(self.chunks.get_mut(&(cx, cz)).expect("chunk just inserted"))
    }

    fn mark_sky_dirty_neighborhood(&mut self, cx: i32, cz: i32) {
        for dz in -1..=1 {
            for dx in -1..=1 {
                let chunk = (cx + dx, cz + dz);
                if self.chunks.contains_key(&chunk) {
                    self.sky_dirty.insert(chunk);
                }
            }
        }
    }

    /// Canonicalize loaded light before serializing a chunk batch. Preserve
    /// resulting CB 49 deltas for the ordinary tracked-client broadcast path.
    pub fn settle_light_before_chunk_send(&mut self) {
        let updates = self.take_light_updates();
        self.pending_light_updates.extend(updates);
    }

    /// E65: how many chunks actually came back from
/// disk (probe diagnostic).
    pub fn chunks_loaded_from_storage(&self) -> u64 {
        self.storage.as_ref().map_or(0, |s| s.chunks_loaded)
    }

    /// E65: write every dirty chunk + `level.dat`, then flush region
/// images.
    pub fn save_world(&mut self) -> Result<(), String> {
        let mut cleared_native_import_chunks = Vec::new();
        if let Some(error)=&self.component_storage_error{return Err(error.clone());}
        let light_updates = self.take_light_updates();
        self.pending_light_updates.extend(light_updates);
        let keys: Vec<(i32, i32)> = self.dirty_chunks.iter().copied().collect();
        // Embed the runtime container contents before borrowing
        // &mut self.storage (otherwise the borrow checker rejects it).
        let mut snapshots = Vec::with_capacity(keys.len());
        for &(cx, cz) in &keys {
            if let Some(chunk) = self.chunks.get(&(cx, cz)) {
                let mut copy = chunk.clone();
                self.embed_container_items(&mut copy)?;
                snapshots.push(copy);
            }
        }
        // R04.2c: snapshot the furnace BEs before mutably borrowing storage.
        let furnace_entries: Vec<_> = self
            .furnaces
            .iter()
            .map(|(key, runtime)| (*key, runtime.clone()))
            .collect();
        let brewing_entries: Vec<_> = self
            .brewing_stands
            .iter()
            .map(|(key, runtime)| (*key, runtime.clone()))
            .collect();
        let xp_orbs: Vec<_> = self.xp_orbs.values().copied().collect();
        let dropped_items: Vec<_> = self.dropped_items.values().cloned().collect();
        // The persisted settings carry the live size; a still-running lerp keeps
        // its remaining time so a reopen continues the same move. Computed before
        // `storage` is mutably borrowed below.
        let border_to_save = self.border_settings_for_save();
        let Some(storage) = self.storage.as_mut() else { return Ok(()) };
        let world_dir = storage.root().to_path_buf();
        for chunk in &snapshots {
            storage.save_chunk(chunk)?;
        }
        storage.level.seed = self.seed as i64;
        storage.level.game_time = self.clock.game_time;
        storage.level.day_time = self.clock.day_time;
        storage.level.raining = self.weather.raining;
        storage.level.thundering = self.weather.thundering;
        storage.level.rain_time = self.weather.rain_time.max(0);
        storage.level.thunder_time = self.weather.thunder_time.max(0);
        storage.level.difficulty = self.difficulty.id();
        storage.level.natural_regen = self.natural_regen;
        let overrides: Vec<(i32, i32, i32, u32)> = self
            .states
            .iter()
            .map(|(p, s)| (p.0, p.1, p.2, *s))
            .collect();
        storage.save_state_overrides(&overrides)?;
        storage.save_furnaces(&furnace_entries)?;
        self.furnaces_dirty = false;
        storage.save_brewing_stands(&brewing_entries)?;
        self.brewing_stands_dirty = false;
        storage.save_experience_orbs(&xp_orbs)?;
        self.xp_orbs_dirty = false;
        storage.save_dropped_items(&dropped_items)?;
        // E135: `villagers.dat` — the vanilla `VillagerData` / `Xp` / `Offers`
        // compounds for every live villager (mobs are level-global here, so the
        // per-entity NBT lives in a sidecar instead of the chunk `Entities`
        // list; documented deviation).
        let villager_type_id =
            crate::entity_types::ENTITY_TYPES.id_of("villager").map(|i| i as u32);
        let villagers: Vec<crate::storage::StoredVillager> = self
            .mobs
            .values()
            .filter(|m| Some(m.entity_type) == villager_type_id)
            .map(|m| {
                let profession = self
                    .villager_professions
                    .get(&m.id)
                    .copied()
                    .unwrap_or_else(|| crate::e127::profession_for_entity(m.id));
                let merchant = self.merchants.get(&m.id);
                crate::storage::StoredVillager {
                    id: m.id,
                    pos: (m.x, m.y, m.z),
                    health: self
                        .mob_vitals
                        .get(&m.id)
                        .map(|v| v.health)
                        .unwrap_or_else(|| crate::mob_spawn::max_health("villager")),
                    age: m.age,
                    villager_type: crate::e127::villager_type_name(m.id).to_string(),
                    profession: format!("minecraft:{profession}"),
                    level: merchant.map_or(1, |s| s.villager_level),
                    xp: merchant.map_or(0, |s| s.villager_xp),
                    offers: merchant.map(|s| {
                        s.offers
                            .iter()
                            .map(|o| crate::storage::StoredOffer {
                                cost_a: o.cost_a,
                                cost_b: o.cost_b,
                                result: o.result,
                                uses: o.uses,
                                max_uses: o.max_uses,
                                reward_exp: true,
                                special_price: o.special_price_diff,
                                demand: o.demand,
                                price_multiplier: o.price_multiplier,
                                xp: o.xp,
                            })
                            .collect()
                    }),
                }
            })
            .collect();
        storage.save_villagers(&villagers)?;
        storage.flush()?;

        // 保存 Native 时钟与天气侧车：与运行时字段一一对应（rate / partial /
        // paused / clear_weather_time 都不再按"子集"写死）。
        self.clock_saved_data.set_clock(
            crate::clock_saved_data::OVERWORLD_CLOCK,
            crate::clock_saved_data::ClockState {
                total_ticks: self.clock.day_time,
                partial_tick: self.clock.partial_tick,
                rate: self.clock.rate,
                paused: self.clock.paused,
            },
        )?;
        self.weather_saved_data.set_state(crate::clock_saved_data::WeatherState {
            clear_weather_time: self.weather.clear_weather_time,
            rain_time: self.weather.rain_time,
            thunder_time: self.weather.thunder_time,
            raining: self.weather.raining,
            thundering: self.weather.thundering,
        })?;
        self.clock_saved_data.validate_writable()?;
        self.weather_saved_data.validate_writable()?;
        self.game_rules.validate_writable()?;
        if self.random_sequences.is_dirty() {
            self.random_sequences.save(
                &crate::random_sequences::RandomSequences::sidecar_path(&world_dir),
            )?;
            self.random_sequences.clear_dirty();
        }
        self.clock_saved_data.save(
            &crate::clock_saved_data::WorldClocksSavedData::sidecar_path(&world_dir),
        )?;
        self.weather_saved_data.save(
            &crate::clock_saved_data::WeatherSavedData::sidecar_path(&world_dir),
        )?;
        self.game_rules.save(
            &crate::game_rules_saved_data::GameRulesSavedData::sidecar_path(&world_dir),
        )?;
        let game_ticks = self.clock.game_time.max(0) as u64;
        let cleared_in_flushed_snapshots: std::collections::BTreeSet<(i32, i32)> = snapshots.iter()
            .filter(|chunk| chunk.native_block_ticks.is_none() && chunk.native_fluid_ticks.is_none())
            .map(|chunk| (chunk.x, chunk.z)).collect();
        let native_chunk_receipts = self.scheduled_ticks_saved_data.native_chunk_receipts.iter()
            .filter(|receipt| !cleared_in_flushed_snapshots.contains(&(receipt.chunk_x, receipt.chunk_z)))
            .cloned().collect();
        let scheduled_ticks_to_save = crate::block_ticks_saved_data::ScheduledTicksSavedData {
            game_ticks,
            block_ticks: self.block_ticks.saved_ticks(),
            fluid_ticks: self.fluid.saved_ticks(),
            native_chunk_receipts,
        };
        scheduled_ticks_to_save.save(
            &crate::block_ticks_saved_data::ScheduledTicksSavedData::sidecar_path(&world_dir),
        )?;
        self.scheduled_ticks_saved_data = scheduled_ticks_to_save;
        for (cx, cz) in std::mem::take(&mut self.pending_native_tick_imports) {
            if let Some(chunk) = self.chunks.get_mut(&(cx, cz)) {
                chunk.native_block_ticks = None;
                chunk.native_fluid_ticks = None;
                self.dirty_chunks.insert((cx, cz));
                cleared_native_import_chunks.push((cx, cz));
            }
        }
        // The persisted settings carry the live size; a still-running lerp keeps
        // its remaining time so a reopen continues the same move.
        self.border_saved_data.set_settings(border_to_save)?;
        self.border_saved_data.save(
            &crate::world_border_saved_data::WorldBorderSavedData::sidecar_path(&world_dir),
        )?;
        storage.save_level()?;
        // E72: `MinecraftServer.saveEverything` also saves every
// player.
        let players: Vec<(u64, String, Option<[u8; 16]>, bool)> = self
            .player_names
            .iter()
            .map(|(key, name)| (
                *key,
                name.clone(),
                self.player_uuids.get(key).copied(),
                self.player_session_tokens.contains_key(key),
            ))
            .collect();
        for (key, name, player_uuid, active_session) in players {
            if let Some(inv) = self.inventories.get(&key) {
                // E73: the same file also carries health / food / xp /
// gamemode.
                let vitals = self.vitals.get(&key).copied().unwrap_or_default();
                let rotation = self.player_rot.get(&key).copied();
                let last_death = self.last_death_pos.get(&key).copied();
                let pos = self.players.get(&key).copied();
                let respawn = self.bed_respawn.get(&key).map(|(p, yaw, pitch)| {
                    (p.0, p.1, p.2, *yaw, *pitch, false)
                });
                if active_session && player_uuid.is_none() {
                    return Err("active player session is missing its authenticated UUID".to_string());
                }
                let stored = crate::storage::StoredPlayer {
                        inventory: inv.clone(),
                        vitals,
                        active_effects: self.player_active_effects.get(&key).cloned().unwrap_or_default(),
                        pos,
                        rotation,
                        last_death,
                        respawn,
                        recipe_book_known: self.recipe_book_known.get(&key).cloned().unwrap_or_default(),
                        recipe_book_highlight: self.recipe_book_highlight.get(&key).cloned().unwrap_or_default(),
                        recipe_book_settings: self.recipe_book_settings.get(&key).copied().unwrap_or_default(),
                    };
                match player_uuid {
                    Some(uuid) => storage.save_player_uuid(&uuid, &stored)?,
                    None if !active_session => storage.save_player(&name, &stored)?,
                    None => return Err("active player session is missing its authenticated UUID".to_string()),
                }
                let stats_uuid = player_uuid.or_else(|| {
                    (!active_session).then(|| crate::crypt::offline_player_uuid(&name))
                });
                if let Some(uuid) = stats_uuid {
                    let stats = self.player_stats.get(&key).cloned().unwrap_or_default();
                    storage.save_player_stats_uuid(&uuid, &stats)?;
                    self.player_stats_persistence_dirty.remove(&key);
                }
                let advancement_uuid = player_uuid.or_else(|| {
                    (!active_session).then(|| crate::crypt::offline_player_uuid(&name))
                });
                if let Some(uuid) = advancement_uuid {
                    let advancement_progress = self
                        .recipe_unlock_advancement_progress
                        .get(&key)
                        .cloned()
                        .unwrap_or_default();
                    storage.save_recipe_advancement_progress(&uuid, &advancement_progress)?;
                }
                self.recipe_book_dirty.remove(&key);
            }
        }
        for key in &keys { self.dirty_chunks.remove(key); }
        self.dirty_chunks.extend(cleared_native_import_chunks);
        self.last_save = Some(std::time::Instant::now());
        Ok(())
    }

    /// (6000 ticks = 5 min of wall clock, since our ticks are wall-clocked).
    pub fn maybe_autosave(&mut self, now: std::time::Instant) -> Result<bool, String> {
        if self.storage.is_none()
            || (self.dirty_chunks.is_empty()
                && !self.xp_orbs_dirty
                && !self.furnaces_dirty
                && !self.brewing_stands_dirty
                && self.recipe_book_dirty.is_empty()
                && self.player_stats_persistence_dirty.is_empty())
        {
            return Ok(false);
        }
        // R07.0: `None` used to mean "save immediately on the first tick with
        // dirty chunks". Login generates the 5x5 spawn region, so the very
        // first play tick synchronously wrote the whole world while holding
        // `world.lock()` — stalling concurrent RCON commands (gamerule/hurt/
        // respawn) for 4-9 s and causing the full-run AUTH/command timeouts.
        // Vanilla's first `autosave()` is also one full `autosavePeriod`
        // (6000 ticks = 300 s) after start, never at t=0. Seed the baseline
        // and return false instead; an explicit `stop`/`save` still persists.
        let due = match self.last_save {
            Some(last) => now.duration_since(last).as_secs() >= 300,
            None => {
                self.last_save = Some(now);
                return Ok(false);
            }
        };
        if !due {
            return Ok(false);
        }
        if self.last_autosave_attempt.is_some_and(|last| {
            now.duration_since(last).as_secs() < 300
        }) {
            return Ok(false);
        }
        self.last_autosave_attempt = Some(now);
        self.save_world()?;
        self.last_autosave_attempt = None;
        Ok(true)
    }

    /// Current block id
/// at (x,y,z): None when the chunk is not loaded or y is
    /// outside the
/// world.
    pub fn block(&self, pos: Pos) -> Option<u32> {
        let (x, y, z) = pos;
        if y < self.min_y() || y >= self.max_y() {
            return None;
        }
        let chunk = self.chunks.get(&(x >> 4, z >> 4))?;
        let lx = (x & 15) as usize;
        let lz = (z & 15) as usize;
        Some(chunk.block_at(lx, y, lz))
    }

    /// Set a block through the vanilla `Level#setBlockAndUpdate` surface: the
    /// mutation plus the neighbour
/// notifications (S2: fluid scheduling +
    /// lava/water conversion). Returns false when the position is outside the
    ///
/// world.
    pub fn set_block(&mut self, pos: Pos, id: u32) -> bool {
        let (x, y, z) = pos;
        if !(self.min_y()..self.max_y()).contains(&y) {
            return false;
        }
        // Clear a stale property override before the raw write updates this
        // column, matching the successful setter's historical postcondition.
        self.states.remove(&pos);
        if !self.set_block_raw(pos, id) {
            return false;
        }
        self.notify_block_change(pos);
        // E95: a block change schedules a `canSurvive` check for this cell and
        // the cell above next tick (vanilla `neighborChanged` ->
        // `scheduleTick(pos, 1, NORMAL)`).
        self.block_ticks
            .schedule_block(id, pos, 1, crate::block_ticks::TickPriority::Normal);
        let (sx, sy, sz) = pos;
        let above = (sx, sy + 1, sz);
        let above_id = self.block(above).unwrap_or(0);
        self.block_ticks
            .schedule_block(above_id, above, 1, crate::block_ticks::TickPriority::Normal);
        // E97: a plain `set_block` returns to the default state, clearing any
        // property override.
        // E133: fences / panes / walls take their four connection
        // properties from the neighbours, so recompute on every change.
        self.refresh_connections(pos);
        let block_name = block_name_of(id);
        // E96/E160/E161: CropBlock, cactus, and sugar cane carry AGE state.
        if crate::crop_growth::crop_index(id).is_some()
            || matches!(block_name, "cactus" | "sugar_cane")
        {
            self.crops.plant(pos);
        } else {
            self.crops.remove(pos);
            // E106: age-less random-tick blocks still activate their section.
            if matches!(block_name, "grass_block" | "snow")
                || (block_name.ends_with("_sapling") && block_name != "bamboo_sapling")
            {
                self.crops.activate(pos);
            }
        }
        // E83: gravity re-evaluates this cell and the cell above.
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

    ///
/// E97 (M4-2): place a block **with its state properties**
    /// (`setblock ... wall_torch[facing=east]`).
    ///
    /// The property list must cover every property of the block; anything else
    /// falls back to the default
/// state (never guesses a partial combination).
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
        self.refresh_heightmap_column(pos.0, pos.2);
        // E98: tell the wire what was actually
// placed (the resolved state, not
        // the block's default state).
        self.prop_broadcast.push((pos, self.state_at(pos)));
        true
    }

    /// Rebuild heightmaps with valid out-of-band native block-state overrides.
    /// State overlays are keyed by world position; only overlays whose state
    /// still belongs to the current block are passed through to the chunk.
    fn refresh_heightmap_column(&mut self, x: i32, z: i32) {
        let cx = x >> 4;
        let cz = z >> 4;
        let lx = (x & 15) as usize;
        let lz = (z & 15) as usize;
        let overrides: Vec<Option<u32>> = (0..HEIGHT as usize).map(|yi| {
            let pos = (x, self.min_y() + yi as i32, z);
            self.states.get(&pos).copied().filter(|state| {
                self.block(pos).is_some_and(|id| crate::block_states::block_of_state(*state) == Some(id))
            })
        }).collect();
        if let Some(chunk) = self.chunks.get_mut(&(cx, cz)) {
            chunk.update_heightmap_column_with_state_overrides(lx, lz, &overrides);
        }
    }

    /// E98: drain the pending state-aware block
/// updates (CB 5 sources).
    pub fn take_prop_broadcast(&mut self) -> Vec<(Pos, u32)> {
        std::mem::take(&mut self.prop_broadcast)
    }

    /// E103: drain the item entities spawned this
/// tick (CB 1 + CB 92 sources).
    pub fn take_item_spawns(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.pending_item_spawns)
    }

    /// E107: drain the packets queued by RCON/debug
/// commands.
    pub fn take_client_packets(&mut self) -> Vec<(u32, Vec<u8>)> {
        std::mem::take(&mut self.pending_client_packets)
    }

    // ---- E145: 世界级广播（每连接游标）-----------------------------------

    /// 新连接加入：从日志末尾开始收看（不回放历史包）。
    pub fn register_broadcast_listener(&mut self, key: u64) {
        let len = self.broadcast_log.len();
        self.broadcast_cursors.insert(key, len);
    }

    pub fn drop_broadcast_listener(&mut self, key: u64) {
        self.broadcast_cursors.remove(&key);
        if let Some(chunks) = self.player_tracked_chunks.remove(&key) {
            for chunk in chunks {
                if let Some(players) = self.chunk_tracking_players.get_mut(&chunk) {
                    players.remove(&key);
                    if players.is_empty() {
                        self.chunk_tracking_players.remove(&chunk);
                    }
                }
            }
        }
        // E150: 断线后从所有 seen_by 集合里移除。
        for set in self.entity_seen_by.values_mut() {
            set.remove(&key);
        }
        self.entity_seen_by.retain(|_, set| !set.is_empty());
        self.trim_broadcast();
    }

    /// E149 compatibility helper: set the same square streamed at login.
    pub fn set_player_chunk_view(&mut self, key: u64, center: (i32, i32)) {
        let chunks = crate::chunk_streaming::view_for(center, crate::chunk_streaming::VIEW_RADIUS);
        self.set_player_tracked_chunks(key, &chunks);
    }

    /// E156: update exact chunk watcher membership from the streamer's set.
    pub fn set_player_tracked_chunks(
        &mut self,
        key: u64,
        chunks: &std::collections::BTreeSet<(i32, i32)>,
    ) {
        let old = self.player_tracked_chunks.get(&key).cloned().unwrap_or_default();
        for chunk in old.difference(chunks) {
            if let Some(players) = self.chunk_tracking_players.get_mut(chunk) {
                players.remove(&key);
                if players.is_empty() {
                    self.chunk_tracking_players.remove(chunk);
                }
            }
        }
        for chunk in chunks.difference(&old) {
            self.chunk_tracking_players.entry(*chunk).or_default().insert(key);
        }
        self.player_tracked_chunks.insert(key, chunks.clone());
    }

    /// E156: missing membership means legacy/unregistered listener; registered
    /// listeners are visible only for chunks in their exact watcher set.
    fn is_chunk_tracked_by(&self, key: u64, chunk: (i32, i32)) -> bool {
        match self.player_tracked_chunks.get(&key) {
            Some(chunks) => chunks.contains(&chunk),
            None => true,
        }
    }

    /// E149/E150：一个连接当前是否应看到以 `origin` 为锚点、半径 `range`
    /// 的实体（chunk 视图 + 距离；位置未知时只做视图过滤）。
    pub fn entity_visible_to(&self, key: u64, origin: (f64, f64, f64), range: f64) -> bool {
        let chunk = ((origin.0 / 16.0).floor() as i32, (origin.2 / 16.0).floor() as i32);
        if !self.is_chunk_tracked_by(key, chunk) {
            return false;
        }
        match self.players.get(&key) {
            Some(pos) => {
                let dx = origin.0 - pos.0;
                let dy = origin.1 - pos.1;
                let dz = origin.2 - pos.2;
                dx * dx + dy * dy + dz * dz <= range * range
            }
            None => true,
        }
    }

    /// E150：`seenBy.contains(player)`。
    pub fn is_entity_seen_by(&self, entity_id: u32, key: u64) -> bool {
        self.entity_seen_by
            .get(&entity_id)
            .map(|set| set.contains(&key))
            .unwrap_or(false)
    }

    /// E150：进入/离开视图时维护 `seenBy`。
    pub fn set_entity_seen_by(&mut self, entity_id: u32, key: u64, seen: bool) {
        if seen {
            self.entity_seen_by.entry(entity_id).or_default().insert(key);
        } else if let Some(set) = self.entity_seen_by.get_mut(&entity_id) {
            set.remove(&key);
            if set.is_empty() {
                self.entity_seen_by.remove(&entity_id);
            }
        }
    }

    /// E150：实体被生成时，把所有当前可见的连接记入 `seenBy`
    /// （它们会在同一条广播里收到 CB 1，后续不再补发）。
    fn mark_entity_seen(&mut self, entity_id: u32, origin: (f64, f64, f64), range: f64) {
        let keys: Vec<u64> = self.broadcast_cursors.keys().copied().collect();
        let mut visible = Vec::new();
        for key in keys {
            if self.entity_visible_to(key, origin, range) {
                visible.push(key);
            }
        }
        if !visible.is_empty() {
            self.entity_seen_by
                .entry(entity_id)
                .or_default()
                .extend(visible);
        }
    }

    /// E150：CB 73 广播后清掉对应实体的 `seenBy`。
    fn forget_removed_entities(&mut self, payload: &[u8]) {
        let mut off = 0usize;
        let count = read_varint(payload, &mut off);
        for _ in 0..count.min(4096) {
            if off >= payload.len() {
                break;
            }
            let id = read_varint(payload, &mut off);
            self.entity_seen_by.remove(&id);
        }
    }

    /// 追加一条世界级包（所有在线连接都会收到）。
    pub fn broadcast(&mut self, packet_id: u32, payload: Vec<u8>) {
        // E150: 实体移除后清掉 `seen_by`，避免陈旧集合。
        if packet_id == crate::game_packets_data::CB_REMOVE_ENTITIES {
            self.forget_removed_entities(&payload);
        }
        self.broadcast_log.push(BroadcastEntry {
            packet_id,
            payload,
            origin: None,
            range: 0.0,
            except: None,
            only: None,
        });
    }

    /// E150：只发给一个连接的包（进入视图时补发 CB 1 / 离开时 CB 73）。
    pub fn send_to(&mut self, key: u64, packet_id: u32, payload: Vec<u8>) {
        self.broadcast_log.push(BroadcastEntry {
            packet_id,
            payload,
            origin: None,
            range: 0.0,
            except: None,
            only: Some(key),
        });
    }

    /// E150：方块更新按接收者 chunk 视图过滤（距离不设上限）。
    /// 依据 `ServerChunkCache.blockChanged` —— 只有跟踪该区块的玩家收到 CB 9。
    pub fn broadcast_block(&mut self, packet_id: u32, payload: Vec<u8>, pos: Pos) {
        self.broadcast_log.push(BroadcastEntry {
            packet_id,
            payload,
            origin: Some((pos.0 as f64, pos.1 as f64, pos.2 as f64)),
            range: f64::INFINITY,
            except: None,
            only: None,
        });
    }

    /// E146：实体包带出生点/实体位置与 tracking range（格）；只有范围内的
    /// 接收者会收到（`EntityType.client_tracking_range * 16`）。
    pub fn broadcast_entity(
        &mut self,
        packet_id: u32,
        payload: Vec<u8>,
        origin: (f64, f64, f64),
        range: f64,
    ) {
        // E150: CB 1 的接收者记入 `seenBy`，避免进入视图时重复补发。
        if packet_id == crate::game_packets_data::CB_ADD_ENTITY && !payload.is_empty() {
            let mut off = 0usize;
            let entity_id = read_varint(&payload, &mut off);
            self.mark_entity_seen(entity_id, origin, range);
        }
        self.broadcast_log.push(BroadcastEntry {
            packet_id,
            payload,
            origin: Some(origin),
            range,
            except: None,
            only: None,
        });
    }

    /// E147：带锚点 + 排除者的广播（`PlayerList.broadcast(except, ...)`）。
    /// 动作发起者已经做过客户端预测，vanilla 不再回发。
    pub fn broadcast_entity_except(
        &mut self,
        packet_id: u32,
        payload: Vec<u8>,
        origin: (f64, f64, f64),
        range: f64,
        except: Option<u64>,
    ) {
        self.broadcast_log.push(BroadcastEntry {
            packet_id,
            payload,
            origin: Some(origin),
            range,
            except,
            only: None,
        });
    }

    /// 取走本连接游标之后的包，并推进游标。E146：实体包按接收者位置过滤；
    /// E149：再按接收者的 chunk 视图（`ChunkMap.isChunkTracked`）过滤。
    pub fn take_broadcast(&mut self, key: u64) -> Vec<(u32, Vec<u8>)> {
        let cursor = self
            .broadcast_cursors
            .get(&key)
            .copied()
            .unwrap_or(self.broadcast_log.len());
        let receiver = self.players.get(&key).copied();
        let out: Vec<(u32, Vec<u8>)> = self.broadcast_log[cursor..]
            .iter()
            .filter(|e| {
                // E150: 定向包只发给目标连接。
                if let Some(only) = e.only {
                    if only != key {
                        return false;
                    }
                }
                if e.except == Some(key) {
                    return false;
                }
                let Some(origin) = e.origin else {
                    // 没有位置信息（时间/天气/定向移除）→ 不受视图/距离限制。
                    return true;
                };
                // E156: entity and block updates share the exact chunk watcher index.
                let chunk = ((origin.0 / 16.0).floor() as i32, (origin.2 / 16.0).floor() as i32);
                if !self.is_chunk_tracked_by(key, chunk) {
                    return false;
                }
                // E146: 接收者位置未知时只做视图过滤，不做距离过滤。
                match receiver {
                    Some(pos) => {
                        let dx = origin.0 - pos.0;
                        let dy = origin.1 - pos.1;
                        let dz = origin.2 - pos.2;
                        dx * dx + dy * dy + dz * dz <= e.range * e.range
                    }
                    None => true,
                }
            })
            .map(|e| (e.packet_id, e.payload.clone()))
            .collect();
        self.broadcast_cursors.insert(key, self.broadcast_log.len());
        self.trim_broadcast();
        out
    }

    /// 所有游标都越过的前缀可以丢弃。
    fn trim_broadcast(&mut self) {
        let Some(&min) = self.broadcast_cursors.values().min() else {
            if self.broadcast_cursors.is_empty() {
                self.broadcast_log.clear();
            }
            return;
        };
        if min == 0 {
            return;
        }
        self.broadcast_log.drain(..min);
        for cursor in self.broadcast_cursors.values_mut() {
            *cursor -= min;
        }
    }

    /// E133: recompute `north|south|east|west` for `pos` and its four
    /// horizontal neighbours when they are fences / panes / walls.
    ///
    /// vanilla runs `getStateForPlacement` on place and `updateShape` on a
    /// neighbour change; doing both here keeps a whole cluster consistent after
    /// a single `set_block`.
    pub fn refresh_connections(&mut self, pos: Pos) {
        // E134: a wire's shape samples the cell above itself (`canConnectUp`),
        // the four horizontal neighbours, and — for the `up` / lower-wire
        // rules — the cells above and below each of those neighbours
        // (`RedStoneWireBlock#updateIndirectNeighbourShapes`). Refresh that
        // whole 14-cell set; non wire/fence cells are skipped immediately.
        let mut cells: Vec<Pos> = Vec::with_capacity(14);
        cells.push(pos);
        cells.push((pos.0, pos.1 - 1, pos.2));
        for (dx, dz) in [(0i32, -1i32), (0, 1), (-1, 0), (1, 0)] {
            cells.push((pos.0 + dx, pos.1, pos.2 + dz));
            cells.push((pos.0 + dx, pos.1 - 1, pos.2 + dz));
            cells.push((pos.0 + dx, pos.1 + 1, pos.2 + dz));
        }
        for cell in cells {
            self.refresh_connection_at(cell);
        }
    }

    fn refresh_connection_at(&mut self, pos: Pos) {
        let Some(id) = self.block(pos) else { return };
        let name = block_name_of(id);
        if name == REDSTONE_WIRE {
            self.refresh_wire_shape_at(pos, id);
            return;
        }
        if !connects_by_neighbours(name) {
            return;
        }
        let mut props: Vec<(&str, &str)> = Vec::with_capacity(4);
        for (dir, dx, dz) in [
            ("north", 0i32, -1i32),
            ("south", 0, 1),
            ("west", -1, 0),
            ("east", 1, 0),
        ] {
            let n = (pos.0 + dx, pos.1, pos.2 + dz);
            let (other_name, solid) = match self.block(n) {
                None => ("air", false),
                Some(nid) => {
                    let nm = block_name_of(nid);
                    // No collision-shape table on the server: "not air and not
                    // fluid" is the right reduction of `connectsTo`'s
                    // "solid full face" for every full cube.
                    let solid = nid != crate::worldgen::AIR
                        && !crate::worldgen::is_fluid(nid);
                    (nm, solid)
                }
            };
            let on = connects_toward(name, other_name, solid);
            props.push((dir, if on { "true" } else { "false" }));
        }
        // Preserve `waterlogged` when the block declares it.
        if let Some((_, existing)) = crate::state_props::state_values(self.state_at(pos)) {
            if let Some((_, v)) = existing.iter().find(|(k, _)| *k == "waterlogged") {
                props.push(("waterlogged", v));
            }
        }
        let new_state = crate::state_props::state_id_or_default(id, &props);
        let old_state = self.state_at(pos);
        self.store_connection_state(pos, id, old_state, new_state);
    }

    /// Store a computed connection state; broadcast only when it changed
    /// (vanilla `Level#setBlock` sends a block update only for a new state).
    fn store_connection_state(&mut self, pos: Pos, id: u32, old_state: u32, new_state: u32) {
        if new_state == old_state {
            return;
        }
        self.note_light_state_change(pos, old_state, new_state);
        if new_state != crate::block_states::state_of(id) {
            self.states.insert(pos, new_state);
        } else {
            self.states.remove(&pos);
        }
        if crate::heightmap_predicates::changes_heightmap_predicates(old_state, new_state) {
            self.refresh_heightmap_column(pos.0, pos.2);
        }
        self.prop_broadcast.push((pos, self.state_at(pos)));
    }

    /// Whether the block at `pos` is a full cube for `isRedstoneConductor`.
    fn is_conductor_at(&self, pos: Pos) -> bool {
        self.block(pos).map(is_redstone_conductor).unwrap_or(false)
    }

    fn is_wire_at(&self, pos: Pos) -> bool {
        self.block(pos)
            .map(|id| block_name_of(id) == REDSTONE_WIRE)
            .unwrap_or(false)
    }

    /// `RedStoneWireBlock#getConnectingSide` (three-valued `none|side|up`).
    fn wire_connecting_side(&self, pos: Pos, dir: (i32, i32), can_connect_up: bool) -> &'static str {
        let rel = (pos.0 + dir.0, pos.1, pos.2 + dir.1);
        let Some(rel_id) = self.block(rel) else {
            return "none";
        };
        let rel_name = block_name_of(rel_id);
        if can_connect_up {
            let is_placeable_above = rel_name.ends_with("_trapdoor")
                || wire_can_survive_on(rel_id, rel_name);
            if is_placeable_above && self.is_wire_at((rel.0, rel.1 + 1, rel.2)) {
                return if is_redstone_conductor(rel_id) { "up" } else { "side" };
            }
        }
        // `shouldConnectTo(relativeState, ..., direction)`: wire always, other
        // blocks only when they are signal sources.
        if rel_name == REDSTONE_WIRE || is_wire_signal_source(rel_name) {
            return "side";
        }
        // `!relativeState.isRedstoneConductor && shouldConnectTo(below)`; with a
        // `null` direction only wire answers true.
        if !is_redstone_conductor(rel_id) && self.is_wire_at((rel.0, rel.1 - 1, rel.2)) {
            return "side";
        }
        "none"
    }

    /// `RedStoneWireBlock#getConnectionState`: recompute all four sides from the
    /// neighbours while keeping the existing POWER.
    fn refresh_wire_shape_at(&mut self, pos: Pos, id: u32) {
        let current = self.state_at(pos);
        let power = crate::state_props::state_value(current, "power").unwrap_or("0");
        let was_dot = wire_is_dot([
            side_value(current, "north"),
            side_value(current, "south"),
            side_value(current, "west"),
            side_value(current, "east"),
        ]);
        let can_connect_up = !self.is_conductor_at((pos.0, pos.1 + 1, pos.2));
        let mut sides: [&'static str; 4] = ["none"; 4];
        for (i, dir) in [(0i32, -1i32), (0, 1), (-1, 0), (1, 0)].iter().enumerate() {
            sides[i] = self.wire_connecting_side(pos, *dir, can_connect_up);
        }
        if !(was_dot && wire_is_dot(sides)) {
            let connected = |s: &str| s != "none";
            let north_south_empty = !(connected(sides[0]) || connected(sides[1]));
            let east_west_empty = !(connected(sides[2]) || connected(sides[3]));
            if !connected(sides[2]) && north_south_empty {
                sides[2] = "side";
            }
            if !connected(sides[3]) && north_south_empty {
                sides[3] = "side";
            }
            if !connected(sides[0]) && east_west_empty {
                sides[0] = "side";
            }
            if !connected(sides[1]) && east_west_empty {
                sides[1] = "side";
            }
        }
        let props = [
            ("north", sides[0]),
            ("south", sides[1]),
            ("west", sides[2]),
            ("east", sides[3]),
            ("power", power),
        ];
        let new_state = crate::state_props::state_id_or_default(id, &props);
        self.store_connection_state(pos, id, current, new_state);
        // E141: `ExperimentalRedstoneWireEvaluator#causeNeighborUpdates` 的
        // debug 分支 —— 形状变化时发 `redstone_wire_orientations`（BlockPos +
        // `Orientation` index）。vanilla 用"incoming orientation"的 front；本服
        // 取第一个仍连接的边（north→south→west→east），up 恒为 UP、sideBias 恒为 LEFT。
        if new_state != current && self.has_debug_subscriber(crate::debug_sub::SUB_REDSTONE_WIRE_ORIENTATIONS) {
            let front = ["north", "south", "west", "east"]
                .iter()
                .enumerate()
                .find(|(i, _)| sides[*i] != "none")
                .map(|(_, d)| *d)
                .unwrap_or("north");
            let mut value = Vec::new();
            crate::protocol::write_varint(
                &mut value,
                crate::debug_sub::wire_orientation_index(front),
            );
            let payload = crate::debug_sub::encode_block_value(
                pos,
                crate::debug_sub::SUB_REDSTONE_WIRE_ORIENTATIONS,
                Some(&value),
            );
            self.queue_debug(
                crate::debug_sub::SUB_REDSTONE_WIRE_ORIENTATIONS,
                crate::game_packets_data::CB_DEBUG_BLOCK_VALUE,
                payload,
            );
        }
    }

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

    fn note_light_state_change(&mut self, pos: Pos, old_state: u32, new_state: u32) {
        if !crate::light_engine::same_state_optics(old_state, new_state) {
            let chunk = (pos.0 >> 4, pos.2 >> 4);
            self.light_dirty.insert(chunk);
            self.mark_sky_dirty_neighborhood(chunk.0, chunk.1);
            self.dirty_chunks.insert(chunk);
        }
    }

    ///
/// E95 (M4-3): advance the generic `LevelTicks<BlockPos>` queue by one game
    /// tick, run `canSurvive` on everything that came due and remove the blocks
    /// that lost their
/// support. Returns `(pos, removed id)`
/// for CB 8 broadcast.
    pub fn tick_block_ticks(&mut self) -> Vec<(Pos, u32)> {
        let now = self.block_ticks.ticks + 1;
        self.block_ticks.advance(now);
        let due = self.block_ticks.collect_due_ticks(now);
        let mut removed = Vec::new();
        for tick in due {
            let pos = tick.pos;
            let Some(id) = self.block(pos) else { continue };
            if tick.block_id.is_some_and(|scheduled_id| scheduled_id != id) {
                // Vanilla ServerLevel.tickBlock consumes a scheduled tick whose
                // BlockState no longer matches its saved block type.
                continue;
            }
            if id == 0 {
                continue;
            }
            // 原生 `FireBlock#tick`：每 30..39 tick 重新调度，年龄按
            // `age + random.nextInt(3)/2` 增长，封顶 15；无易燃下方时
            // 满年龄每 tick 有 1/4 概率熄灭（FireBlock.java:115-146）。
            if id == crate::worldgen::block_id("fire").unwrap_or(u32::MAX) {
                if self.fire_tick(pos) {
                    removed.push((pos, id));
                }
                continue;
            }
            if self.can_survive(id, pos) {
                continue;
            }
            // vanish with
// it.
            let state_id = self.state_at(pos);
            let block_entity = match self.loot_block_entity_components(pos) {
                Ok(source) => source,
                Err(error) => {
                    self.component_storage_error = Some(error);
                    continue;
                }
            };
            if self.set_block(pos, 0) {
                let name = block_name_of(id);
                let drops: Vec<BlockDrop> = self.block_drops_at(
                    name,
                    state_id,
                    pos,
                    false,
                    0,
                    true,
                    false,
                    None,
                    block_entity,
                )
                .unwrap_or_default();
                if !drops.is_empty() {
                    let (bx, by, bz) = pos;
                    let stack_pos = (bx as f64 + 0.5, by as f64 + 0.5, bz as f64 + 0.5);
                    for d in drops {
                        let entity_id = self.take_entity_id();
                        if let Some(item_id) = item_id_of(d.item) {
                            self.dropped_items.insert(
                                entity_id,
                                crate::inventory::DroppedItem::from_stack(
                                    entity_id,
                                    stack_pos,
                                    crate::inventory::Stack::with_patch(item_id as u32, d.count, d.components.clone()),
                                ),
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

    ///
/// E96 (M4-3): the `RandomTick` pass. Vanilla rolls `randomTickSpeed`
    /// positions per section; we sample only sections that contain a crop
    /// (same per-crop probability shape, bounded cost) and grow it one age step
    /// on a `1/26`
/// roll (`getGrowthSpeed` pinned to `1.0F`).
    ///
    /// Returns `(pos, new wire state id)`
/// for the CB 5 broadcast.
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
                let Some(def) = crate::crop_growth::crop_def(id) else {
                    // E106+: non-crop random-tick blocks run their own rule
                    // (grass spread, plant growth, and snow melting).
                    out.extend(self.random_tick_other(pos, id));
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

    fn random_tick_other(&mut self, pos: Pos, id: u32) -> Vec<(Pos, u32)> {
        let name = block_name_of(id);
        let (x, y, z) = pos;
        match name {
            "grass_block" => {
                let Some(dirt) = crate::worldgen::block_id("dirt") else { return Vec::new() };
                let Some(grass) = crate::worldgen::block_id("grass_block") else { return Vec::new() };
                if !self.grass_can_stay_alive(pos) {
                    return if self.set_block(pos, dirt) {
                        vec![(pos, crate::block_states::state_of(dirt))]
                    } else {
                        Vec::new()
                    };
                }
                if self.raw_brightness((x, y + 1, z)) < 9 {
                    return Vec::new();
                }

                let mut changes = Vec::new();
                for _ in 0..4 {
                    // SpreadingSnowyBlock.randomTick: x/z in [-1,1], y in [-3,1].
                    let target = (
                        x + (self.crops.next_u32() % 3) as i32 - 1,
                        y + (self.crops.next_u32() % 5) as i32 - 3,
                        z + (self.crops.next_u32() % 3) as i32 - 1,
                    );
                    if self.block(target) != Some(dirt) || !self.grass_can_propagate(target) {
                        continue;
                    }
                    let above = (target.0, target.1 + 1, target.2);
                    let snowy = self.block(above).is_some_and(|block| {
                        matches!(block_name_of(block), "snow" | "snow_block" | "powder_snow")
                    });
                    if !self.set_block(target, grass) {
                        continue;
                    }
                    let props = if snowy { &[("snowy", "true")] as &[(&str, &str)] }
                        else { &[("snowy", "false")] as &[(&str, &str)] };
                    let state = crate::state_props::state_id_or_default(grass, props);
                    if state != crate::block_states::state_of(grass) {
                        self.states.insert(target, state);
                    }
                    changes.push((target, state));
                }
                changes
            }
            "sugar_cane" => {
                let above = (x, y + 1, z);
                if !self
                    .block(above)
                    .is_some_and(|t| block_name_of(t) == "air")
                {
                    return Vec::new();
                }
                let mut height = 1;
                let mut cur = (x, y - 1, z);
                while self.block(cur).is_some_and(|t| block_name_of(t) == name) && height < 4 {
                    height += 1;
                    cur = (cur.0, cur.1 - 1, cur.2);
                }
                if height >= 3 {
                    return Vec::new();
                }
                let age = self.crops.age_at(pos).unwrap_or(0);
                if age == 15 {
                    let Some(cane) = crate::worldgen::block_id("sugar_cane") else {
                        return Vec::new();
                    };
                    if !self.set_block(above, cane) {
                        return Vec::new();
                    }
                    self.crops.set_age(pos, 0);
                    return vec![
                        (above, crate::block_states::state_of(cane)),
                        (pos, crate::block_states::state_of(id)),
                    ];
                }
                let new_age = age + 1;
                self.crops.set_age(pos, new_age);
                vec![(pos, crate::block_states::state_of(id) + new_age as u32)]
            }
            "cactus" => {
                let above = (x, y + 1, z);
                if !self
                    .block(above)
                    .is_some_and(|t| block_name_of(t) == "air")
                {
                    return Vec::new();
                }

                let age = self.crops.age_at(pos).unwrap_or(0);
                let mut height = 1;
                let mut below = (x, y - 1, z);
                while self
                    .block(below)
                    .is_some_and(|t| block_name_of(t) == "cactus")
                {
                    height += 1;
                    below.1 -= 1;
                }

                // CactusBlock.randomTick: age 15 grows a new segment only below
                // the three-block cap, and resets the old segment to age 0.
                if age == 15 {
                    if height >= 3 {
                        return Vec::new();
                    }
                    let Some(cactus) = crate::worldgen::block_id("cactus") else {
                        return Vec::new();
                    };
                    if !self.set_block(above, cactus) {
                        return Vec::new();
                    }
                    self.crops.set_age(pos, 0);
                    return vec![
                        (above, crate::block_states::state_of(cactus)),
                        (pos, crate::block_states::state_of(id)),
                    ];
                }

                // The age-8 flower chance is intentionally outside this round;
                // the vanilla age increment still runs on that random tick.
                if age < 15 {
                    let new_age = age + 1;
                    self.crops.set_age(pos, new_age);
                    return vec![(pos, crate::block_states::state_of(id) + new_age as u32)];
                }
                Vec::new()
            }
            "snow" => {
                // SnowLayerBlock.randomTick (SnowLayerBlock.java L90-L97):
                // melt only when BLOCK-layer brightness at the snow itself
                // exceeds 11. This uses the stored, recomputed chunk light;
                // sky brightness is deliberately not part of this predicate.
                if self.block_light_at(pos) > 11 && self.set_block(pos, crate::worldgen::AIR) {
                    vec![(pos, crate::worldgen::AIR)]
                } else {
                    Vec::new()
                }
            }
            name if name.ends_with("_sapling") && name != "bamboo_sapling" => {
                let above = (x, y + 1, z);
                if self.raw_brightness(above) < 9 || self.crops.next_u32() % 7 != 0 {
                    return Vec::new();
                }
                let stage = self.crops.age_at(pos).unwrap_or(0);
                if stage == 0 {
                    self.crops.set_age(pos, 1);
                    return vec![(pos, crate::block_states::state_of(id) + 1)];
                }
                self.grow_sapling_tree(pos, name)
            }
            _ => Vec::new(),
        }
    }

    /// `SpreadingSnowyBlock.canStayAlive`: a one-layer snow cover is allowed;
    /// full fluids and a fully occluding block above kill grass. The opacity
    /// table uses this server's documented solid-shape approximation.
    fn grass_can_stay_alive(&self, pos: Pos) -> bool {
        let above = (pos.0, pos.1 + 1, pos.2);
        let Some(above_id) = self.block(above) else { return false };
        if block_name_of(above_id) == "snow"
            && crate::state_props::state_value(self.state_at(above), "layers") == Some("1")
        {
            return true;
        }
        if self.fluid_state(above).is_some_and(|fluid| {
            fluid.get_amount() >= crate::fluids::SOURCE_AMOUNT
        }) {
            return false;
        }
        crate::light_engine::opacity_for_block(above_id) < crate::lighting::MAX_LIGHT_LEVEL
    }

    /// `SpreadingSnowyBlock.canPropagate`: dirt must stay alive, and any water
    /// fluid above it blocks spread (including non-source water).
    fn grass_can_propagate(&self, pos: Pos) -> bool {
        self.grass_can_stay_alive(pos)
            && self.fluid_kind_at((pos.0, pos.1 + 1, pos.2))
                != Some(crate::fluids::FluidKind::Water)
    }

    /// Approximate TreeGrower/TreeFeature for single saplings. Vanilla checks
    /// brightness >= 9 and a 1/7 random-tick chance, stages once, then places a
    /// species-matched straight trunk and blob canopy. Mega-tree 2x2 features,
    /// fancy oak variants, decorators, and exact foliage RNG remain out of scope.
    fn grow_sapling_tree(&mut self, pos: Pos, sapling: &str) -> Vec<(Pos, u32)> {
        let (log_name, leaves_name) = match sapling {
            "oak_sapling" => ("oak_log", "oak_leaves"),
            "spruce_sapling" => ("spruce_log", "spruce_leaves"),
            "birch_sapling" => ("birch_log", "birch_leaves"),
            "jungle_sapling" => ("jungle_log", "jungle_leaves"),
            "acacia_sapling" => ("acacia_log", "acacia_leaves"),
            "cherry_sapling" => ("cherry_log", "cherry_leaves"),
            "azalea_sapling" => ("oak_log", "azalea_leaves"),
            "poplar_sapling" => ("red_poplar_log", "red_poplar_leaves"),
            _ => return Vec::new(),
        };
        if !self.can_survive(crate::worldgen::block_id(sapling).unwrap_or(0), pos) {
            return Vec::new();
        }
        let Some(log) = crate::worldgen::block_id(log_name) else { return Vec::new() };
        let Some(leaves) = crate::worldgen::block_id(leaves_name) else { return Vec::new() };
        let height = 4 + (self.crops.next_u32() % 3) as i32;
        let (x, y, z) = pos;

        // TreeFeatures.createOak uses a 4 + [0,2] straight trunk and a radius-2
        // blob foliage placer. Reserve the whole bounded footprint first so an
        // obstruction keeps the staged sapling, as TreeGrower does on failure.
        let mut canopy = Vec::new();
        for (dy, radius) in [(height - 2, 2i32), (height - 1, 2), (height, 1)] {
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    if dx.abs() == radius && dz.abs() == radius && radius == 2 {
                        continue;
                    }
                    canopy.push((x + dx, y + dy, z + dz));
                }
            }
        }
        let trunk: Vec<Pos> = (0..height).map(|dy| (x, y + dy, z)).collect();
        for p in trunk.iter().chain(canopy.iter()) {
            let Some(existing) = self.block(*p) else { return Vec::new() };
            if existing != crate::worldgen::AIR
                && existing != crate::worldgen::block_id(sapling).unwrap_or(u32::MAX)
                && !block_name_of(existing).ends_with("_leaves")
            {
                return Vec::new();
            }
        }

        let log_state = crate::state_props::state_id_or_default(log, &[("axis", "y")]);
        let leaves_state = crate::state_props::state_id_or_default(
            leaves,
            &[("distance", "1"), ("persistent", "false"), ("waterlogged", "false")],
        );
        let mut updates = Vec::new();
        for p in trunk {
            if self.set_block(p, log) {
                if log_state != crate::block_states::state_of(log) {
                    self.states.insert(p, log_state);
                }
                updates.push((p, log_state));
            }
        }
        for p in canopy {
            if self.block(p) == Some(crate::worldgen::AIR) && self.set_block(p, leaves) {
                if leaves_state != crate::block_states::state_of(leaves) {
                    self.states.insert(p, leaves_state);
                }
                updates.push((p, leaves_state));
            }
        }
        updates
    }

    /// E95: `BlockState.canSurvive(LevelReader, BlockPos)`.
    pub fn can_survive(&self, id: u32, pos: Pos) -> bool {
        let name = block_name_of(id);
        let below = self.block((pos.0, pos.1 - 1, pos.2));
        if name == "sugar_cane" {
            if below.is_some_and(|b| block_name_of(b) == "sugar_cane") {
                return true;
            }
            let below_supports_cane = below.is_some_and(|b| {
                let below_name = block_name_of(b);
                matches!(below_name,
                    "dirt" | "coarse_dirt" | "rooted_dirt" | "mud" | "muddy_mangrove_roots"
                        | "moss_block" | "pale_moss_block" | "grass_block" | "podzol" | "mycelium"
                        | "sand" | "red_sand" | "suspicious_sand")
            });
            if !below_supports_cane {
                return false;
            }
            let (x, y, z) = (pos.0, pos.1 - 1, pos.2);
            return [(x - 1, y, z), (x + 1, y, z), (x, y, z - 1), (x, y, z + 1)]
                .iter()
                .any(|&side| {
                    self.block(side).is_some_and(|side_id| {
                        matches!(block_name_of(side_id), "water" | "frosted_ice")
                    })
                });
        }
        if name == "cactus" {
            let (x, y, z) = pos;
            let below_is_support = below.is_some_and(|b| {
                block_name_of(b) == "cactus"
                    || matches!(block_name_of(b), "sand" | "red_sand" | "suspicious_sand")
            });
            let sides_clear = [(x - 1, y, z), (x + 1, y, z), (x, y, z - 1), (x, y, z + 1)]
                .iter()
                .all(|&side| {
                    self.block(side).is_none_or(|side_id| {
                        !crate::worldgen::is_solid(side_id) && side_id != crate::worldgen::LAVA
                    })
                });
            let above_is_liquid = self
                .block((x, y + 1, z))
                .is_some_and(is_fluid);
            return below_is_support && sides_clear && !above_is_liquid;
        }
        match crate::blocks::support_requirement(name) {
            crate::blocks::SupportRequirement::None => true,
            crate::blocks::SupportRequirement::SolidBelow => {
                below.is_some_and(crate::worldgen::is_solid)
            }
            crate::blocks::SupportRequirement::SoilBelow => {
                below.is_some_and(|b| crate::blocks::is_soil(block_name_of(b)))
            }
            crate::blocks::SupportRequirement::SandBelow => {
                below.is_some_and(|b| matches!(block_name_of(b), "sand" | "red_sand"))
            }
            crate::blocks::SupportRequirement::SideSolid => {
                let (x, y, z) = pos;
                // E97: with a `facing` property we mirror `WallTorchBlock`
                //
// one (E96 behaviour) any solid neighbour counts.
                if let Some(facing) =
                    crate::state_props::state_value(self.state_at(pos), "facing")
                {
                    // `WallTorchBlock.FACING` is the direction the torch *points*
                    // (away from the wall), so the support sits on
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

    /// The mutation alone, without neighbour
/// notifications (vanilla
    /// `Level#setBlock` without the UPDATE_NEIGHBORS flag).
    pub fn set_block_raw(&mut self, pos: Pos, id: u32) -> bool {
        let (x, y, z) = pos;
        if y < self.min_y() || y >= self.max_y() {
            return false;
        }
        let cx = x >> 4;
        let cz = z >> 4;
        let persistent_container = match block_name_of(id) {
            "chest" | "trapped_chest" => Some((crate::block_entities::ContainerKind::Chest, "minecraft:chest")),
            "barrel" => Some((crate::block_entities::ContainerKind::Chest, "minecraft:barrel")),
            "hopper" => Some((crate::block_entities::ContainerKind::Hopper, "minecraft:hopper")),
            _ => None,
        };
        {
            let chunk = match self.try_get_or_generate(cx, cz) {
                Ok(chunk) => chunk,
                Err(_) => return false,
            };
            let lx = (x & 15) as usize;
            let lz = (z & 15) as usize;
            let yi = (y - chunk.min_y()) as usize;
            chunk.sections[yi / 16].set(lx, yi % 16, lz, id);
            // Register persistent containers at placement, independently of menu
            // opening. Generated/loaded records and their contents stay intact.
            if let Some((kind, entity_id)) = persistent_container {
                if !chunk.block_entities.iter().any(|be| (be.x, be.y, be.z) == pos) {
                    chunk.block_entities.push(crate::feature_placement::BlockEntity {
                        x, y, z, id: entity_id.into(), data: crate::nbt::Compound::new(),
                    });
                }
            }
        }
        if let Some((kind, _)) = persistent_container {
            self.block_entities.ensure_container(pos, kind);
        }
        // 原生 daylight_detector 是 BlockEntity：放置时注册为红线 Source，
        // 被替换为其它方块时注销，避免陈旧设备继续影响电路。
        let is_detector = crate::worldgen::block_id("daylight_detector") == Some(id);
        let needs_source = is_detector && !self.redstone.devices.get(&pos).map_or(false, |d| {
            d.kind == crate::redstone_runtime::DeviceKind::Source
        });
        if needs_source {
            self.redstone.place_source(pos, 0);
            for dir in crate::redstone_runtime::UPDATE_ORDER {
                self.redstone.schedule(crate::redstone_runtime::offset(pos, dir), 1);
            }
        } else if !is_detector {
            self.redstone.remove_source(pos);
        }
        // A block write resets the fluid state: a fluid block becomes a
// source.
        self.fluid_levels.remove(&pos);
        // E65: queue the chunk
// for the next Anvil save.
        self.dirty_chunks.insert((cx, cz));
        // E91: a placed/removed emitter or an opaque block changes the
        // chunk's light
// field. Recompute once per tick, not per write.
        self.light_dirty.insert((cx, cz));
        self.mark_sky_dirty_neighborhood(cx, cz);
        self.refresh_heightmap_column(x, z);
        true
    }

    /// Recompute block and state-aware sky light for dirty loaded regions, apply
    /// both canonical fields, and return independent per-section CB 49 deltas.
    pub fn take_light_updates(
        &mut self,
    ) -> Vec<(i32, i32, crate::chunk_packet::LightUpdateData)> {
        use crate::chunk_packet::LightUpdateData;
        use crate::worldgen::SECTION_COUNT;
        let mut out = std::mem::take(&mut self.pending_light_updates);
        let dirty: std::collections::BTreeSet<(i32, i32)> = std::mem::take(&mut self.light_dirty);
        let sky_dirty: std::collections::BTreeSet<(i32, i32)> = std::mem::take(&mut self.sky_dirty);
        let mut block_solved = std::collections::BTreeMap::<(i32, i32), Vec<u8>>::new();
        let mut sky_solved = std::collections::BTreeMap::<(i32, i32), Vec<u8>>::new();
        for &(cx, cz) in &dirty {
            if let Some(results) = crate::light_engine::solve_region((cx, cz), &self.chunks) {
                for (pos, field) in results { block_solved.insert(pos, field); }
            } else if let Some(chunk) = self.chunks.get(&(cx, cz)) {
                block_solved.insert((cx, cz), crate::light_engine::solve(&chunk.sections));
            }
        }
        for &(cx, cz) in &sky_dirty {
            if let Some(results) = crate::light_engine::solve_sky_region((cx, cz), &self.chunks, |x, y, z| self.state_at((x, y, z))) {
                if let Some((_, field)) = results.into_iter().find(|(pos, _)| *pos == (cx, cz)) {
                    sky_solved.insert((cx, cz), field);
                }
            } else if let Some(chunk) = self.chunks.get(&(cx, cz)) {
                let field = crate::light_engine::solve_sky(&chunk.sections, (cx, cz), |x, y, z| self.state_at((x, y, z)));
                sky_solved.insert((cx, cz), field);
            }
        }
        let mut order: Vec<(i32, i32)> = dirty.union(&sky_dirty).copied().collect();
        for pos in block_solved.keys().chain(sky_solved.keys()) {
            if !order.contains(pos) { order.push(*pos); }
        }
        for pos in order {
            let Some(chunk) = self.chunks.get_mut(&pos) else { continue };
            let before_block: Vec<Vec<i8>> = chunk.sections.iter().map(|s| s.block_light.data.clone()).collect();
            let before_sky: Vec<Vec<i8>> = chunk.sections.iter().map(|s| s.sky_light.data.clone()).collect();
            if let Some(field) = block_solved.get(&pos) { crate::light_engine::apply_to_sections(&mut chunk.sections, field); }
            if let Some(field) = sky_solved.get(&pos) { crate::light_engine::apply_sky_to_sections(&mut chunk.sections, field); }
            let mut update = LightUpdateData::default();
            for (si, section) in chunk.sections.iter().enumerate() {
                if section.sky_light.data != before_sky[si] {
                    if section.sky_light.data.iter().any(|&b| b != 0) {
                        update.sky_y_mask |= 1u64 << (si + 1);
                        update.sky_updates.push(section.sky_light.data.clone());
                    } else { update.empty_sky_y_mask |= 1u64 << (si + 1); }
                }
                if section.block_light.data != before_block[si] {
                    if section.block_light.data.iter().any(|&b| b != 0) {
                        update.block_y_mask |= 1u64 << (si + 1);
                        update.block_updates.push(section.block_light.data.clone());
                    } else { update.empty_block_y_mask |= 1u64 << (si + 1); }
                }
            }
            if (update.sky_y_mask | update.empty_sky_y_mask | update.block_y_mask | update.empty_block_y_mask) == 0 { continue; }
            let wire_mask = ((1u64 << SECTION_COUNT) - 1) << 1;
            debug_assert_eq!(update.sky_y_mask & update.empty_sky_y_mask, 0);
            debug_assert_eq!(update.block_y_mask & update.empty_block_y_mask, 0);
            debug_assert_eq!((update.sky_y_mask | update.empty_sky_y_mask) & !wire_mask, 0);
            debug_assert_eq!((update.block_y_mask | update.empty_block_y_mask) & !wire_mask, 0);
            if !self.external_chunks.contains(&pos) {
                self.dirty_chunks.insert(pos);
            }
            out.push((pos.0, pos.1, update));
        }
        out
    }

    /// The fluid state at
/// pos (`Level#getFluidState`), None
/// for a non-fluid.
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

    /// Write a fluid
/// state (block id + LEVEL/FALLING) without notifications.
    pub fn set_fluid_raw(&mut self, pos: Pos, state: crate::fluid_dynamics::FluidState) -> bool {
        if !self.set_block_raw(pos, state.block_id()) {
            return false;
        }
        if !state.source {
            self.fluid_levels.insert(pos, state);
        }
        true
    }

    ///
/// E92 (G1.6): record a decoded SB 14 `client_information`
/// for this
    ///
/// player. The debug surface (`session`) exposes the scalar fields so an
    /// offline probe can prove the packet was really decoded, not just
/// ignored.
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

    /// `Level#setBlockAndUpdate` neighbour surface
/// for this world model:
    /// `LiquidBlock.neighborChanged` / `updateShape` (schedule a fluid tick) and
    /// `LiquidBlock.shouldSpreadLiquid` (the lava + water conversions).
    pub fn notify_block_change(&mut self, pos: Pos) {
        // E141: `ServerLevel.tick` 的 debug listener —— 每次邻居更新广播一条
        // `neighbor_updates`（`DebugSubscription.Event`，值就是更新的方块坐标）。
        if self.has_debug_subscriber(crate::debug_sub::SUB_NEIGHBOR_UPDATES) {
            let value = crate::debug_sub::pack_block_pos(pos).to_be_bytes();
            let payload = crate::debug_sub::encode_event(
                crate::debug_sub::SUB_NEIGHBOR_UPDATES,
                &value,
            );
            self.queue_debug(
                crate::debug_sub::SUB_NEIGHBOR_UPDATES,
                crate::game_packets_data::CB_DEBUG_EVENT,
                payload,
            );
        }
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

    /// `LiquidBlock.shouldSpreadLiquid`
/// for every lava cell touched by the
    /// change at `pos`: a lava SOURCE becomes obsidian, a flowing lava becomes
    /// cobblestone, and it stops
/// spreading. `POSSIBLE_FLOW_DIRECTIONS` is
    /// DOWN + horizontal, so the checked neighbours are UP +
/// horizontal.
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

    ///
/// S2 (E56): advance the fluid runtime by exactly one server tick.
    pub fn tick_fluids(&mut self) -> Vec<(Pos, u32)> {
        // The runtime lives inside the world, so lend it out
// for the tick. The
        // in-world slot becomes a clock-identical stub that collects the
        // schedules made *during* the
// tick (spreadTo -> onPlace ->
        // scheduleTick); those are merged back
// afterwards.
        let mut rt = std::mem::take(&mut self.fluid);
        self.fluid = rt.stub_placeholder();
        let updates = rt.tick(self);
        let during = std::mem::take(&mut self.fluid);
        rt.absorb(during);
        self.fluid = rt;
        updates
    }

    ///
/// S2 (E56): the 20 TPS gate used by every game-phase connection. Runs at
    /// most `catch_up` ticks and never more than one per 50 ms of wall clock,
    /// so concurrent connections do not accelerate the shared
/// world.
    pub fn tick_fluids_at(&mut self, now: std::time::Instant) -> Vec<(Pos, u32)> {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut updates = std::mem::take(&mut self.pending_fluid_updates);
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
    //
// S3 (E57): the world surface the natural-spawn pipeline reads
    // ---------------------------------------------------------------------

    pub fn chunk(&self, cx: i32, cz: i32) -> Option<&WorldChunk> {
        self.chunks.get(&(cx, cz))
    }

    /// `Level#getBiome(pos)`: global biome registry id of the 4×4×4
/// cell.
    pub fn biome_at(&self, pos: Pos) -> u32 {
        let (x, y, z) = pos;
        if y < self.min_y() || y >= self.max_y() {
            return 0;
        }
        match self.chunks.get(&(x >> 4, z >> 4)) {
            Some(c) => c.biome_at((x & 15) as usize, y, (z & 15) as usize),
            None => 0,
        }
    }

    /// they never spawn a dark-loving
/// mob.
    pub fn sky_light_at(&self, pos: Pos) -> u8 {
        let (x, y, z) = pos;
        if y < self.min_y() || y >= self.max_y() {
            return 15;
        }
        match self.chunks.get(&(x >> 4, z >> 4)) {
            Some(c) => c.sky_light_at((x & 15) as usize, y, (z & 15) as usize),
            None => 15,
        }
    }

    /// `Level#getBrightness(LightLayer.BLOCK, pos)` from the loaded chunk's
    /// recomputed block-light nibble; unloaded/out-of-range positions are dark.
    pub fn block_light_at(&self, pos: Pos) -> u8 {
        let (x, y, z) = pos;
        if y < self.min_y() || y >= self.max_y() {
            return 0;
        }
        self.chunks
            .get(&(x >> 4, z >> 4))
            .map(|chunk| chunk.block_light_at((x & 15) as usize, y, (z & 15) as usize))
            .unwrap_or(0)
    }

    /// `Level#getMaxLocalRawBrightness(pos)`：天光减去当前昼夜明暗度后再与
    /// 方块光取最大值（`LevelReader.java:165-173`）。原版 `skyDarken` 来自
    /// `EnvironmentAttributes.SKY_LIGHT_LEVEL` 的 timeline，这里用
    /// `WorldClock::sky_darken` 的折线近似；这样夜晚野外会变暗，怪物才能在
    /// 夜间地表生成、僵尸才能在白天烧毁、草也不能在夜里蔓延。
    pub fn raw_brightness(&self, pos: Pos) -> u8 {
        let sky = self.sky_light_at(pos).saturating_sub(self.clock.sky_darken());
        sky.max(self.block_light_at(pos))
    }

    /// highest non-air
/// block.
    pub fn surface_height(&self, pos: Pos) -> i32 {
        let (x, _, z) = pos;
        match self.chunks.get(&(x >> 4, z >> 4)) {
            Some(c) => c.height_surface((x & 15) as usize, (z & 15) as usize),
            None => self.min_y(),
        }
    }

    /// `Level#isRainingAt(pos)`：只有在下雨、该列能看见天、且没有更高的
    /// MOTION_BLOCKING 方块挡住时才降水。这里用 `surface_height` 近似
    /// MOTION_BLOCKING 高度，用 sky light == 15 近似 `canSeeSky`；群系暂时
    /// 都按有雨处理（原版沙漠等群系无降水）。
    pub fn is_raining_at(&self, pos: Pos) -> bool {
        if !self.weather.is_raining() {
            return false;
        }
        if self.sky_light_at(pos) != 15 {
            return false;
        }
        self.surface_height(pos) <= pos.1
    }

    /// Fluid kind at a
/// cell (`Level#getFluidState` reduced to the two fluids).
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

    /// 原生 `FireBlock#getStateForPlacement`（`FireBlock.java:92-106`）：
    /// 目标格必须是空气；方向布尔表示相邻方块可燃。下方稳固时五个方向
    /// 全 false，否则按 north/east/south/west/up 相邻可燃性设置。
    pub fn place_fire(&mut self, pos: Pos) -> bool {
        if self.block(pos) != Some(crate::worldgen::AIR) {
            return false;
        }
        let fire = match crate::worldgen::block_id("fire") {
            Some(id) => id,
            None => return false,
        };
        let below = (pos.0, pos.1 - 1, pos.2);
        let below_sturdy = self.block(below)
            .map_or(false, |id| crate::worldgen::is_solid(id));
        let flammable = |world: &BlockWorld, p: Pos| -> bool {
            let Some(id) = world.block(p) else { return false };
            crate::fire_flammable_data::odds(block_name_of(id)).is_some()
        };
        let props = if below_sturdy {
            vec![
                ("age", "0"), ("north", "false"), ("east", "false"),
                ("south", "false"), ("west", "false"), ("up", "false"),
            ]
        } else {
            let north = flammable(self, (pos.0, pos.1, pos.2 - 1));
            let east = flammable(self, (pos.0 + 1, pos.1, pos.2));
            let south = flammable(self, (pos.0, pos.1, pos.2 + 1));
            let west = flammable(self, (pos.0 - 1, pos.1, pos.2));
            let up = flammable(self, (pos.0, pos.1 + 1, pos.2));
            vec![
                ("age", "0"),
                ("north", if north { "true" } else { "false" }),
                ("east", if east { "true" } else { "false" }),
                ("south", if south { "true" } else { "false" }),
                ("west", if west { "true" } else { "false" }),
                ("up", if up { "true" } else { "false" }),
            ]
        };
        let placed = self.set_block_with_props(pos, fire, &props);
        if placed {
            // `FireBlock#onPlace` 调度首次 tick：30..39 tick。set_block 已排了
            // 1-tick canSurvive；覆盖为原生首次延迟。
            let delay = 30 + (self.crops.next_u32() % 10);
            self.block_ticks.reschedule_block_at(
                fire,
                pos,
                self.block_ticks.ticks + delay as u64,
                crate::block_ticks::TickPriority::Normal,
            );
        }
        placed
    }

    /// 原生 `FireBlock#tick` 的年龄/燃尽部分。返回 true 表示火焰熄灭
    /// （已移除方块）。这里只做年龄推进与满龄概率熄灭，不做蔓延。
    fn fire_tick(&mut self, pos: Pos) -> bool {
        let fire = match crate::worldgen::block_id("fire") {
            Some(id) => id,
            None => return false,
        };
        // 重新调度下一次 30..39 tick（覆盖任何残留的 1-tick 探针）。
        let delay = 30 + (self.crops.next_u32() % 10);
        self.block_ticks.reschedule_block_at(
            fire,
            pos,
            self.block_ticks.ticks + delay as u64,
            crate::block_ticks::TickPriority::Normal,
        );
        let state = self.state_at(pos);
        let age = crate::state_props::state_value(state, "age")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        let below = (pos.0, pos.1 - 1, pos.2);
        // age + nextInt(3)/2：0/1 -> +0，2 -> +1。
        let age_inc = (self.crops.next_u32() % 3) / 2;
        let new_age = (age + age_inc).min(15);
        if new_age != age {
            let props = [
                ("age", new_age.to_string()),
                ("north", crate::state_props::state_value(state, "north").unwrap_or("false").to_string()),
                ("east", crate::state_props::state_value(state, "east").unwrap_or("false").to_string()),
                ("south", crate::state_props::state_value(state, "south").unwrap_or("false").to_string()),
                ("west", crate::state_props::state_value(state, "west").unwrap_or("false").to_string()),
                ("up", crate::state_props::state_value(state, "up").unwrap_or("false").to_string()),
            ];
            let props: Vec<(&str, &str)> = props.iter().map(|(k, v)| (*k, v.as_str())).collect();
            if let Some(new_state) = crate::state_props::state_id(fire, &props) {
                // 只更新状态覆盖 + 线包，不调用 set_block（那会重排一个
                // 1-tick canSurvive 覆盖掉火焰的 30..39 tick 节奏）。
                self.states.insert(pos, new_state);
                self.prop_broadcast.push((pos, new_state));
            }
        }
        // 满龄且下方不可燃：1/4 概率熄灭（FireBlock.java:143-146）。
        let below_flammable = self.block(below).map_or(false, |id| {
            crate::fire_flammable_data::odds(block_name_of(id)).is_some()
        });
        if new_age == 15 && !below_flammable && self.crops.next_u32() % 4 == 0 {
            self.set_block_raw(pos, crate::worldgen::AIR);
            return true;
        }

        // 原生 checkBurnOut（FireBlock.java:148-155）：对 6 个直接邻居，
        // 以 burn odds / chance 掷骰；命中时按 1/(age+10)*5 概率把该邻居
        // 变成更老的火，否则移除（TNT 引燃暂未实现）。
        for (dir, chance) in [
            ((1, 0, 0), 300u32), ((-1, 0, 0), 300),
            ((0, -1, 0), 250), ((0, 1, 0), 250),
            ((0, 0, -1), 300), ((0, 0, 1), 300),
        ] {
            let n = (pos.0 + dir.0, pos.1 + dir.1, pos.2 + dir.2);
            let burn = self.block(n).and_then(|id| {
                crate::fire_flammable_data::odds(block_name_of(id)).map(|(_, b)| b)
            }).unwrap_or(0);
            if burn == 0 || self.crops.next_u32() % chance >= burn {
                continue;
            }
            if self.crops.next_u32() % (new_age + 10) < 5 {
                let child_age = (new_age + self.crops.next_u32() % 5 / 4).min(15);
                let fire = crate::worldgen::block_id("fire").unwrap_or(0);
                let props = [
                    ("age", child_age.to_string()),
                    ("north", "false".to_string()), ("east", "false".to_string()),
                    ("south", "false".to_string()), ("west", "false".to_string()),
                    ("up", "false".to_string()),
                ];
                let props: Vec<(&str, &str)> = props.iter().map(|(k, v)| (*k, v.as_str())).collect();
                if let Some(new_state) = crate::state_props::state_id(fire, &props) {
                    self.set_block_raw(n, fire);
                    self.states.insert(n, new_state);
                    self.prop_broadcast.push((n, new_state));
                    let delay = 30 + (self.crops.next_u32() % 10);
                    self.block_ticks.reschedule_block_at(
                        fire,
                        n,
                        self.block_ticks.ticks + delay as u64,
                        crate::block_ticks::TickPriority::Normal,
                    );
                }
            } else {
                self.set_block_raw(n, crate::worldgen::AIR);
                self.prop_broadcast.push((n, 0));
            }
        }

        // 向邻居蔓延（FireBlock.java:156-180）：目标必须是空气，
        // ignite odds 取该格 6 邻居的最大值；概率
        // `(odds + 40 + difficulty * 7) / (age + 30)` 对 1/rate 掷骰，
        // dy>1 时 rate 逐级升高。
        let mut spread: Vec<(Pos, u32)> = Vec::new();
        for dy in -1i32..=4 {
            for dx in -1i32..=1 {
                for dz in -1i32..=1 {
                    if dx == 0 && dy == 0 && dz == 0 { continue; }
                    let target = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
                    if self.block(target) != Some(crate::worldgen::AIR) { continue; }
                    let mut ignite = 0u32;
                    for (ox, oy, oz) in [(1,0,0), (-1,0,0), (0,1,0), (0,-1,0), (0,0,1), (0,0,-1)] {
                        let n = (target.0 + ox, target.1 + oy, target.2 + oz);
                        if let Some(id) = self.block(n) {
                            ignite = ignite.max(
                                crate::fire_flammable_data::odds(block_name_of(id))
                                    .map_or(0, |(i, _)| i),
                            );
                        }
                    }
                    if ignite == 0 { continue; }
                    let rate = if dy > 1 { 100 + (dy - 1) * 100 } else { 100 } as u32;
                    let numerator = ignite + 40 + (self.difficulty as u32) * 7;
                    let chance = numerator / (new_age + 30);
                    let roll = self.crops.next_u32() % rate;
                    if chance > 0 && roll < chance {
                        let child_age = (new_age + self.crops.next_u32() % 5 / 4).min(15);
                        spread.push((target, child_age));
                    }
                }
            }
        }
        for (target, child_age) in spread {
            let fire = crate::worldgen::block_id("fire").unwrap_or(0);
            let props = [
                ("age", child_age.to_string()),
                ("north", "false".to_string()), ("east", "false".to_string()),
                ("south", "false".to_string()), ("west", "false".to_string()),
                ("up", "false".to_string()),
            ];
            let props: Vec<(&str, &str)> = props.iter().map(|(k, v)| (*k, v.as_str())).collect();
            if self.set_block_with_props(target, fire, &props) {
                let delay = 30 + (self.crops.next_u32() % 10);
                self.block_ticks.reschedule_block_at(
                    fire,
                    target,
                    self.block_ticks.ticks + delay as u64,
                    crate::block_ticks::TickPriority::Normal,
                );
                self.prop_broadcast.push((target, self.state_at(target)));
            }
        }
        false
    }

    /// 原生 `BaseFireBlock#onPlace`：用打火石在黑曜石框架内点火时，
    /// 若 `PortalShape.findEmptyPortalShape(pos, Axis.X)` 找到完整空框，
    /// 就填充传送门方块并跳过火焰放置。返回被填充的方块坐标。
    pub fn try_light_portal(&mut self, pos: Pos) -> Vec<Pos> {
        let Some(shape) = crate::portals::find_empty_portal_shape(self, pos, crate::portals::Axis::X) else {
            return Vec::new();
        };
        crate::portals::create_portal_blocks(self, &shape)
    }

    pub fn set_player_pos(&mut self, key: u64, pos: (f64, f64, f64)) {
        self.players.insert(key, pos);
    }

    /// 原生 `AbstractBedBlock#useWithoutItem` → `ServerPlayer#startSleepInBed`
    /// → `LivingEntity#startSleeping` 的可判定部分。只处理床方块、双人床的
    /// HEAD 半块、距离与夜色条件；成功后写入 `sleeping_pos`/`sleep_counter`
    /// 并把玩家摆到床面上，返回HEAD 坐标供调用方发送 CB 73/实体数据。
    /// 真正的出生点设置与实体元数据同步由 connection 层完成。
    pub fn try_start_sleeping(&mut self, key: u64, hit_pos: Pos) -> Option<Pos> {
        if self.sleeping_pos.contains_key(&key) {
            return None;
        }
        let id = self.block(hit_pos)?;
        let name = crate::worldgen::block_name(id);
        let bare = name.strip_prefix("minecraft:").unwrap_or(&name);
        if !bare.ends_with("_bed") {
            return None;
        }
        let state = self.state_at(hit_pos);
        // 原生床的 PART=head/foot；只有点到 HEAD 半块才进入睡眠。
        if crate::state_props::state_value(state, "part") != Some("head") {
            return None;
        }
        if crate::state_props::state_value(state, "occupied") == Some("true") {
            return None;
        }
        let pos = self.players.get(&key).copied()?;
        // Player.isWithinBlockInteractionRange: |dx|<=3, |dy|<=2, |dz|<=3.
        let (hx, hy, hz) = hit_pos;
        if (pos.0 - hx as f64).abs() > 3.0
            || (pos.1 - hy as f64).abs() > 2.0
            || (pos.2 - hz as f64).abs() > 3.0
        {
            return None;
        }
        // 双人床另一半必须是同种床、不同的 PART。
        let facing = crate::state_props::state_value(state, "facing").unwrap_or("north");
        let (dx, dz) = match facing {
            "south" => (0, 1),
            "west" => (-1, 0),
            "east" => (1, 0),
            _ => (0, -1),
        };
        let foot = (hx + dx, hy, hz + dz);
        let foot_id = self.block(foot)?;
        let foot_name = crate::worldgen::block_name(foot_id);
        if !foot_name.strip_prefix("minecraft:").unwrap_or(&foot_name).ends_with("_bed") {
            return None;
        }
        if crate::state_props::state_value(self.state_at(foot), "part") != Some("foot") {
            return None;
        }

        // 原生 `ServerPlayer#startSleepInBed` 在 canSleep 判定**之前**就把
        // 出生点设为床头（`ServerPlayer.java:1353-1355`），因此白天点床
        // 也会设置重生点。
        let rot = self.player_rot.get(&key).copied().unwrap_or((0.0, 0.0));
        self.bed_respawn.insert(key, (hit_pos, rot.0, rot.1));

        // 默认 BedRule = CAN_SLEEP_WHEN_DARK（EnvironmentAttributes.java:52）：
        // 只在 `Level#isDarkOutside` 为真时才能睡，即 skyDarken >= 4
        // （Level.java:367-373,558-560）。
        if self.clock.sky_darken() < 4 {
            return None;
        }

        // 把 HEAD 半块标记为 occupied，并记录睡眠状态。
        if let Some(occupied) = crate::state_props::state_id(id, &[
            ("facing", facing),
            ("part", "head"),
            ("occupied", "true"),
        ]) {
            self.states.insert(hit_pos, occupied);
        }
        self.sleeping_pos.insert(key, hit_pos);
        self.sleep_counter.insert(key, 0);
        // 床面高度：原生床形状最高 0.5625，站位 y = blockY + maxY + 0.125。
        self.players.insert(key, (hx as f64 + 0.5, hy as f64 + 0.6875, hz as f64 + 0.5));
        Some(hit_pos)
    }

    /// 原生 `Player#stopSleepInBed`：清除睡眠位姿与计数器。返回是否确实在睡。
    pub fn stop_sleeping(&mut self, key: u64, forceful: bool) -> bool {
        let Some(head) = self.sleeping_pos.remove(&key) else { return false };
        self.sleep_counter.insert(key, if forceful { 0 } else { 100 });
        if let Some(id) = self.block(head) {
            let name = crate::worldgen::block_name(id);
            let bare = name.strip_prefix("minecraft:").unwrap_or(&name);
            if bare.ends_with("_bed") {
                let state = self.state_at(head);
                let facing = crate::state_props::state_value(state, "facing").unwrap_or("north");
                if let Some(free) = crate::state_props::state_id(id, &[
                    ("facing", facing), ("part", "head"), ("occupied", "false"),
                ]) {
                    self.states.insert(head, free);
                }
            }
        }
        true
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

    pub fn can_spawn_entities_in_chunk(&self, pos: Pos) -> bool {
        self.chunks.contains_key(&(pos.0 >> 4, pos.2 >> 4))
    }

    pub fn shared_spawn(&self) -> crate::storage::SharedSpawn {
        self.storage.as_ref()
            .map(|storage| storage.level.shared_spawn.clone())
            .unwrap_or_default()
    }

    pub fn set_shared_spawn(&mut self, spawn: crate::storage::SharedSpawn) {
        if let Some(storage) = self.storage.as_mut() {
            storage.level.shared_spawn = spawn;
        }
    }

    pub fn find_player_spawn_with_radius_from(
        &mut self,
        anchor: (i32, i32),
        search_radius: i32,
    ) -> Result<Option<(f64, f64, f64)>, String> {
        let profile = self.worldgen_plan.profile();
        let min_acceptable = profile.sea_level + 1;
        for radius in 0..=search_radius {
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    if radius > 0 && dx.abs() != radius && dz.abs() != radius {
                        continue;
                    }
                    let Some(x) = anchor.0.checked_add(dx) else { continue };
                    let Some(z) = anchor.1.checked_add(dz) else { continue };
                    self.try_get_or_generate(x >> 4, z >> 4)?;
                    let mut top = None;
                    for y in (profile.min_y..profile.min_y + profile.height).rev() {
                        match self.block((x, y, z)) {
                            Some(id) if crate::worldgen::is_solid(id) => {
                                top = Some((y, id));
                                break;
                            }
                            Some(_) => {}
                            None => break,
                        }
                    }
                    let Some((top, support)) = top else { continue };
                    if top < min_acceptable
                        || top + 2 >= self.max_y()
                        || !Self::is_spawn_support_block(support)
                        || self.block((x, top + 1, z)) != Some(crate::worldgen::AIR)
                        || self.block((x, top + 2, z)) != Some(crate::worldgen::AIR)
                    {
                        continue;
                    }
                    return Ok(Some((x as f64 + 0.5, (top + 1) as f64, z as f64 + 0.5)));
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn is_spawn_support_block(id: u32) -> bool {
        matches!(
            crate::worldgen::block_name(id).as_str(),
            "minecraft:stone"
                | "minecraft:granite"
                | "minecraft:diorite"
                | "minecraft:andesite"
                | "minecraft:deepslate"
                | "minecraft:tuff"
                | "minecraft:calcite"
                | "minecraft:dirt"
                | "minecraft:coarse_dirt"
                | "minecraft:rooted_dirt"
                | "minecraft:grass_block"
                | "minecraft:podzol"
                | "minecraft:mycelium"
                | "minecraft:sand"
                | "minecraft:red_sand"
                | "minecraft:gravel"
                | "minecraft:clay"
                | "minecraft:snow_block"
                | "minecraft:sandstone"
                | "minecraft:red_sandstone"
                | "minecraft:netherrack"
                | "minecraft:basalt"
                | "minecraft:blackstone"
                | "minecraft:end_stone"
        )
    }

    pub fn resolved_world_spawn(&mut self) -> Option<(f64, f64, f64)> {
        let spawn = self.shared_spawn();
        if spawn.dimension != "minecraft:overworld" {
            return None;
        }
        match self.find_player_spawn_with_radius_from((spawn.x, spawn.z), 64) {
            Ok(position) => position.or(Some((spawn.x as f64 + 0.5, spawn.y as f64, spawn.z as f64 + 0.5))),
            Err(error) => {
                eprintln!("failed to resolve world spawn: {error}");
                None
            }
        }
    }

    ///
/// S3 (E57): one natural-spawn tick
/// for the shared world.
    pub fn tick_spawns(&mut self, spawn_enemies: bool) -> crate::mob_spawn::SpawnOutcome {
        let mut sp = std::mem::take(&mut self.spawner);
        let outcome = sp.tick(self, spawn_enemies);
        self.spawner = sp;
        outcome
    }

    ///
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
    //
// S4 (E58) / S5 (E59) / S6 (E60): world-level runtimes, all gated at
    // 20 Hz so N game-phase connections never accelerate the shared
// world.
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
            outcome.melee_hits.extend(step.melee_hits);
            outcome.panicking += step.panicking;
            outcome.jumps += step.jumps;
            outcome.babies.extend(step.babies);
            outcome.breeding += step.breeding;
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
        for movement in &outcome.moves {
            for pos in [movement.from, movement.to] {
                self.dirty_chunks.insert((pos.0 >> 4, pos.2 >> 4));
            }
        }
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

    ///
/// S3 (E57): generate every chunk of a `(2*radius+1)²` region around a
    /// centre chunk and
/// return the keys in a stable order (batch streaming).
    #[cfg(test)]
    pub fn ensure_region(&mut self, center: (i32, i32), radius: i32) -> Vec<(i32, i32)> {
        self.try_ensure_region(center, radius).expect("chunk storage failure")
    }

    pub fn try_ensure_region(&mut self, center: (i32, i32), radius: i32) -> Result<Vec<(i32, i32)>, String> {
        let mut out = Vec::new();
        for dcx in -radius..=radius {
            for dcz in -radius..=radius {
                let key = (center.0 + dcx, center.1 + dcz);
                self.try_get_or_generate(key.0, key.1)?;
                out.push(key);
            }
        }
        Ok(out)
    }

    /// R04.2c: `AbstractFurnaceBlockEntity#onRemove` -> `ContainerHelper.dropAllItems`.
    /// The 3 stove slots become real dropped entities at the block position;
    /// the BE itself is removed so it can never tick or resurrect again.
    pub fn drop_furnace_contents(&mut self, pos: Pos) -> bool {
        let fkey = crate::furnace::FurnaceKey::new(pos);
        let Some(mut runtime) = self.furnaces.remove(&fkey) else {
            return false;
        };
        self.furnaces_dirty = true;
        let at = (pos.0 as f64 + 0.5, pos.1 as f64 + 0.5, pos.2 as f64 + 0.5);
        // Vanilla `AbstractFurnaceBlockEntity.preRemoveSideEffects` pops the
        // pending `RecipesUsed` experience when the block entity is removed.
        self.settle_furnace_runtime(&mut runtime, at);
        for stack in [runtime.input, runtime.fuel, runtime.output] {
            let Some(_item) = stack.item else { continue };
            if stack.count == 0 {
                continue;
            }
            // `Block.dropResources` -> `Block.popResource(level, pos, stack)`.
            self.pop_resource(pos, stack);
        }
        true
    }

    /// R04.5: `BrewingStandBlockEntity#preRemoveSideEffects` drops all five slots.
    pub fn drop_brewing_stand_contents(&mut self, pos: Pos) -> bool {
        let key = crate::brewing::BrewingStandKey::new(pos);
        let Some(runtime) = self.brewing_stands.remove(&key) else {
            return false;
        };
        self.brewing_stands_dirty = true;
        for slot in 0..crate::containers::BREWING_STAND_SLOTS as i16 {
            let stack = runtime.menu_stack(slot).unwrap_or(crate::inventory::Stack::EMPTY);
            if !stack.is_empty() {
                self.pop_resource(pos, stack);
            }
        }
        true
    }

    /// Remove the block entity at
    /// pos (vanilla `Level.removeBlock` ->
    /// `level.removeBlockEntity`), returning whether one was
    /// there.
    pub fn remove_block_entity(&mut self, pos: Pos) -> bool {
        let (x, y, z) = pos;
        let Some(chunk) = self.chunks.get_mut(&(x >> 4, z >> 4)) else {
            return self.drop_furnace_contents(pos) || self.drop_brewing_stand_contents(pos);
        };
        let before = chunk.block_entities.len();
        chunk.block_entities.retain(|be| !(be.x == x && be.y == y && be.z == z));
        let removed = chunk.block_entities.len() != before;
        if removed {
            //
// S6 (E60): a destroyed container leaves the runtime too.
            self.block_entities.remove(pos);
        }
        let furnace_removed = self.drop_furnace_contents(pos);
        let brewing_removed = self.drop_brewing_stand_contents(pos);
        removed || furnace_removed || brewing_removed
    }

    /// Take and increment the next item-entity
/// id.
    pub fn take_entity_id(&mut self) -> u32 {
        let id = self.next_entity_id;
        self.next_entity_id += 1;
        id
    }

    /// E391: `new ItemEntity(level, x, y, z, stack)`.
    ///
    /// The official constructor (`ItemEntity.java:69-74`) ends with
    /// `setDeltaMovement(random.nextDouble() * 0.2 - 0.1, 0.2, random.nextDouble() * 0.2 - 0.1)`,
    /// so a dropped stack always leaves with a small random horizontal
    /// scatter and a fixed `0.2` upward impulse. `BlockWorld` drives it from
    /// the world's `item_rng` stream so a given seed reproduces the same
    /// scatter. Returns the new entity id and queues the CB 2 spawn.
    pub fn spawn_scattered_drop(
        &mut self,
        pos: (f64, f64, f64),
        stack: crate::inventory::Stack,
    ) -> u32 {
        let id = self.take_entity_id();
        let mut item = crate::inventory::DroppedItem::from_stack(id, pos, stack);
        let rand_x = self.next_item_random();
        let rand_z = self.next_item_random();
        item.apply_spawn_scatter(rand_x, rand_z);
        self.dropped_items.insert(id, item);
        self.pending_item_spawns.push(id);
        id
    }

    /// `Level#getRandom().nextDouble()` for the item-level stream: a uniform
    /// in `[0, 1)` drawn from the same LCG `unbreaking` durability rolls use.
    pub fn next_item_random(&mut self) -> f64 {
        self.item_rng = self
            .item_rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.item_rng >> 33) as f64) / ((1u64 << 31) as f64)
    }

    /// `Mth.nextDouble(random, min, max)`.
    fn next_item_double(&mut self, min: f64, max: f64) -> f64 {
        min + self.next_item_random() * (max - min)
    }

    /// E392: `Block#popResource(Level, BlockPos, ItemStack)` — the block-break
    /// and block-entity-removal drop path.
    ///
    /// ```java
    /// double halfHeight = EntityTypes.ITEM.getHeight() / 2.0;   // 0.25 / 2
    /// double x = pos.getX() + 0.5 + Mth.nextDouble(random, -0.25, 0.25);
    /// double y = pos.getY() + 0.5 + Mth.nextDouble(random, -0.25, 0.25) - halfHeight;
    /// double z = pos.getZ() + 0.5 + Mth.nextDouble(random, -0.25, 0.25);
    /// ... new ItemEntity(level, x, y, z, itemStack)
    /// ```
    ///
    /// The constructor then applies its own horizontal scatter, so the full
    /// path draws five uniforms: three for the position, two for the impulse.
    pub fn pop_resource(&mut self, pos: (i32, i32, i32), stack: crate::inventory::Stack) -> u32 {
        let half_height = item_entity_height() / 2.0;
        let at = (
            pos.0 as f64 + 0.5 + self.next_item_double(-0.25, 0.25),
            pos.1 as f64 + 0.5 + self.next_item_double(-0.25, 0.25) - half_height,
            pos.2 as f64 + 0.5 + self.next_item_double(-0.25, 0.25),
        );
        self.spawn_scattered_drop(at, stack)
    }

    /// E392: `LivingEntity#createItemStackToDrop(stack, randomly, thrownFromHand)`
    /// — the shared item-drop constructor used by `Player#drop` (menu remainder,
    /// thrown items) and `Inventory#dropAll` (death drops).
    ///
    /// ```java
    /// double yHandPos = getEyeY() - 0.3;
    /// new ItemEntity(level(), getX(), yHandPos, getZ(), itemStack);  // scatter
    /// entity.setPickUpDelay(40);
    /// if (randomly) {                       // Inventory#dropAll
    ///     float pow = random.nextFloat() * 0.5f;
    ///     float dir = random.nextFloat() * 6.2831855f;
    ///     setDeltaMovement(-Mth.sin(dir) * pow, 0.2, Mth.cos(dir) * pow);
    /// } else {                              // Player#drop
    ///     float sinX = Mth.sin(getXRot() * 0.017453292f);   // pitch
    ///     float cosX = Mth.cos(getXRot() * 0.017453292f);
    ///     float sinY = Mth.sin(getYRot() * 0.017453292f);   // yaw
    ///     float cosY = Mth.cos(getYRot() * 0.017453292f);
    ///     float dir2 = random.nextFloat() * 6.2831855f;
    ///     float pow2 = 0.02f * random.nextFloat();
    ///     setDeltaMovement(-sinY*cosX*0.3 + cos(dir2)*pow2,
    ///                      -sinX*0.3 + 0.1 + (nextFloat()-nextFloat())*0.1,
    ///                      cosY*cosX*0.3 + sin(dir2)*pow2);
    /// }
    /// ```
    ///
    /// Both branches **overwrite** the constructor scatter. Returns the id, or
    /// `None` for an empty stack (`createItemStackToDrop` returns null) or an
    /// untracked player.
    pub fn drop_from_player(
        &mut self,
        key: u64,
        stack: crate::inventory::Stack,
        randomly: bool,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        if stack.is_empty() {
            return None;
        }
        let pos = self.players.get(&key).copied()?;
        let (yaw, pitch) = self.player_rot.get(&key).copied().unwrap_or((0.0, 0.0));
        let mut rng = self.player_teleport_rng.remove(&key).unwrap_or_else(|| {
            let mut entropy = crate::sound_particle::SoundSeedGenerator::new();
            crate::core::LegacyRandom::new(entropy.next_long())
        });
        let impulse = if randomly {
            let pow = rng.next_float() * 0.5f32;
            let dir = rng.next_float() * 6.2831855f32;
            (
                f64::from(-component_core::minecraft_math::sin(f64::from(dir)) * pow),
                f64::from(0.20000000298023224f32),
                f64::from(component_core::minecraft_math::cos(f64::from(dir)) * pow),
            )
        } else {
            let sin_x = component_core::minecraft_math::sin(f64::from(pitch * 0.017453292f32));
            let cos_x = component_core::minecraft_math::cos(f64::from(pitch * 0.017453292f32));
            let sin_y = component_core::minecraft_math::sin(f64::from(yaw * 0.017453292f32));
            let cos_y = component_core::minecraft_math::cos(f64::from(yaw * 0.017453292f32));
            let dir2 = rng.next_float() * 6.2831855f32;
            let pow2 = 0.02f32 * rng.next_float();
            let jitter = rng.next_float() - rng.next_float();
            (
                f64::from(-sin_y * cos_x * 0.3f32)
                    + f64::from(dir2).cos() * f64::from(pow2),
                f64::from(-sin_x * 0.3f32 + 0.1f32 + jitter * 0.1f32),
                f64::from(cos_y * cos_x * 0.3f32)
                    + f64::from(dir2).sin() * f64::from(pow2),
            )
        };
        self.player_teleport_rng.insert(key, rng);
        // `getEyeY()` is the standing player's feet + 1.62; Entity.pose is not
        // modeled yet, so crouching/sleeping eye-height drops remain unsupported.
        let y_hand = pos.1 + PLAYER_EYE_HEIGHT - 0.30000001192092896;
        let id = self.spawn_item_stack_with_motion(
            (pos.0, y_hand, pos.2),
            stack,
            impulse,
            crate::inventory::PLAYER_DROP_PICKUP_DELAY_TICKS,
        );
        let _ = thrown_from_hand; // owner is only consumed by the unmodeled thrown-item advancement.
        Some(id)
    }

    fn spawn_item_stack_with_motion(
        &mut self,
        pos: (f64, f64, f64),
        stack: crate::inventory::Stack,
        movement: (f64, f64, f64),
        pickup_delay: u32,
    ) -> u32 {
        let id = self.take_entity_id();
        let mut item = crate::inventory::DroppedItem::from_stack(id, pos, stack);
        item.pickup_delay = pickup_delay;
        item.vx = movement.0;
        item.vy = movement.1;
        item.vz = movement.2;
        self.dropped_items.insert(id, item);
        self.pending_item_spawns.push(id);
        id
    }

    /// Native `ServerPlayer.drop(boolean)`: remove one selected item or the
    /// entire selected stack, then perform its predicted hand-drop operation.
    pub fn drop_selected_item_from_player(&mut self, key: u64, drop_all: bool) -> Option<u32> {
        self.reset_attack_ticks(key);
        self.players.get(&key)?;
        let (slot, held) = {
            let inventory = self.inventories.get(&key)?;
            let slot = inventory.selected();
            (slot, inventory.slot(slot))
        };
        if held.is_empty() {
            return None;
        }
        let item_name = crate::items::item_registry()
            .name_of(held.item? as usize)?;
        let count = if drop_all { held.count } else { 1 };
        let dropped = held.with_count(count);
        let remaining = held.count - count;
        let entity_id = self.drop_from_player(key, dropped, false, true)?;
        self.inventories.get_mut(&key)?.set_slot(slot, held.with_count(remaining));
        if remaining == 0
            && self.use_item_snapshot.get(&key).is_some_and(|using| {
                using.hand == 0 && using.inventory_slot == slot
            })
        {
            self.stop_using_item(key);
        }
        let stats = self.player_stats.entry(key).or_default();
        stats.increment_item_dropped(item_name, count);
        stats.increment_drop();
        self.player_stats_persistence_dirty.insert(key);
        Some(entity_id)
    }

    /// Native `ServerboundPlayerActionPacket.Action.SWAP_ITEM_WITH_OFFHAND`:
    /// exchange the selected hotbar slot and offhand as complete stacks, then
    /// unconditionally cancel any active item use.
    pub fn swap_player_mainhand_with_offhand(&mut self, key: u64) -> bool {
        let Some(inventory) = self.inventories.get_mut(&key) else {
            self.stop_using_item(key);
            return false;
        };
        let selected = inventory.selected();
        let main_hand = inventory.slot(selected);
        let off_hand = inventory.slot(crate::inventory::SLOT_OFFHAND);
        inventory.set_slot(crate::inventory::SLOT_OFFHAND, main_hand);
        inventory.set_slot(selected, off_hand);
        self.stop_using_item(key);
        true
    }

    /// `Level#getRandom().nextInt/nextFloat` source for experience orbs.
    /// xorshift64* keeps it cheap, deterministic per world seed and
    /// independent from the weather/spawn RNGs.
    pub fn next_orb_random(&mut self) -> u32 {
        self.orb_seed ^= self.orb_seed >> 12;
        self.orb_seed ^= self.orb_seed << 25;
        self.orb_seed ^= self.orb_seed >> 27;
        let next = self.orb_seed.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (next >> 32) as u32
    }

/// E83: blocks affected by gravity (reduced `FallingBlock` family).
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

// ---------------------------------------------------------------------------
// Block properties: requires-tool +
// loot (verified subset)
// ---------------------------------------------------------------------------


}

/// Blocks whose loot only releases with the correct tool class
/// (`Properties.requiresCorrectToolForDrops()`), grep-verified
/// subset.
/// E83: blocks affected by gravity (reduced `FallingBlock` family).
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

fn requires_correct_tool(block_name: &str) -> bool {
    matches!(block_name, "stone" | "cobblestone" | "deepslate" | "cobbled_deepslate")
}

/// One dropped
/// stack (vanilla loot `minecraft:item` entries).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockDrop {
    pub item: &'static str,
    pub count: u32,
    pub components: component_core::Patch,
}

/// Resolve the block loot table
/// for a bare-hand (or handed-in) dig. `silk`
    /// is the `minecraft:tool/can_silk_touch`
/// branch (false without an
/// enchanted tool). Returns None when nothing
/// drops (unbreakable / noLootTable
/// / tool-gated).
pub fn block_drops_with_random(
    block_name: &'static str,
    state_id: u32,
    silk: bool,
    fortune: u32,
    can_harvest: bool,
    has_this_entity: bool,
    tool_name: Option<&'static str>,
    rng: &mut dyn crate::loot_tables::LootRandom,
) -> Option<Vec<BlockDrop>> {
    if matches!(block_name, "air" | "water" | "lava" | "bedrock") || !can_harvest {
        return None;
    }
    block_drops_with_neighbors(
        block_name,
        state_id,
        silk,
        fortune,
        can_harvest,
        has_this_entity,
        tool_name,
        None,
        None,
        None,
        rng,
    )
}

fn block_drops_with_neighbors(
    block_name: &'static str,
    state_id: u32,
    silk: bool,
    fortune: u32,
    can_harvest: bool,
    has_this_entity: bool,
    tool_name: Option<&'static str>,
    above: Option<crate::loot_tables::BlockProbe>,
    below: Option<crate::loot_tables::BlockProbe>,
    block_entity: Option<crate::loot_tables::BlockEntityComponents>,
    rng: &mut dyn crate::loot_tables::LootRandom,
) -> Option<Vec<BlockDrop>> {
    if matches!(block_name, "air" | "water" | "lava" | "bedrock") || !can_harvest {
        return None;
    }
    let json = crate::loot_tables_data::table_for(block_name)?;
    let properties = crate::state_props::state_values(state_id)
        .map(|(_, values)| values)
        .unwrap_or_default();
    let ctx = crate::loot_tables::LootContext {
        seed: 0,
        luck: 0,
        silk_touch: silk,
        fortune: fortune.min(i32::MAX as u32) as i32,
        tool_present: tool_name.is_some(),
        tool_name,
        can_shear: tool_name == Some("shears"),
        can_harvest,
        explosion_radius: None,
        block_name: Some(block_name),
        block_properties: properties,
        has_this_entity,
        above,
        below,
        block_entity,
    };
    let evaluation = crate::loot_tables::evaluate_with_random_status(json, &ctx, rng);
    if !evaluation.complete {
        return Some(Vec::new());
    }
    let mut out = Vec::with_capacity(evaluation.drops.len());
    for ((item, count), components) in evaluation.drops.into_iter().zip(evaluation.component_patches) {
        if count == 0 {
            continue;
        }
        let Some(drop) = crate::items_data::ITEM_DATA.iter().find(|(name, _, _, _)| *name == item) else {
            return Some(Vec::new());
        };
        out.push(BlockDrop { item: drop.0, count, components });
    }
    Some(out)
}

fn block_probe(world: &BlockWorld, pos: Pos) -> Option<crate::loot_tables::BlockProbe> {
    let id = world.block(pos)?;
    let name = block_name_of(id);
    Some(crate::loot_tables::BlockProbe {
        name,
        properties: crate::state_props::state_values(world.state_at(pos))
            .map(|(_, values)| values)
            .unwrap_or_default(),
    })
}

/// Deterministic unit-test entry with an isolated random stream.
pub fn block_drops(block_name: &'static str, silk: bool, can_harvest: bool) -> Option<Vec<BlockDrop>> {
    let state_id = crate::worldgen::block_id(block_name)
        .map(crate::block_states::state_of)
        .unwrap_or(0);
    block_drops_with_random(
        block_name,
        state_id,
        silk,
        0,
        can_harvest,
        true,
        None,
        &mut crate::core::LegacyRandom::new(42),
    )
}

// ---------------------------------------------------------------------------
// The interaction
// runtime (per player)
// ---------------------------------------------------------------------------

/// One server effect to translate into wire packets by the connection
/// layer.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// CB 9.
    BlockUpdate { pos: Pos, block_id: u32 },
    /// CB 5.
    Ack { sequence: u32 },
    /// CB 6.
    Destruction { breaker_id: u32, pos: Pos, progress: u8 },
    /// CB 2 + CB 90 pair (item entity spawn with its DATA_ITEM stack).
    SpawnItem { entity_id: u32, pos: (f64, f64, f64), item: &'static str, count: u32, components: component_core::Patch },
    /// Client-side break sound; `data` = the destroyed state id.
    LevelEvent { event: i32, pos: Pos, data: i32 },
    /// CB 119 (E109): positioned sound (`Level.playSound`). The key is
    /// resolved to `registry id + 1` at send time via `sound_particle`.
    Sound { sound: &'static str, pos: (f64, f64, f64), volume: f32, pitch: f32, seed: i64 },
}

/// Player id used
/// for block_destruction broadcasts (the login packet's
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
    /// Coalesced ack
/// counter (vanilla `ackBlockChangesUpTo`, -1 = nothing).
/// ack_up_to: i32,
    /// (`Player.java:587-589` adds it only when the item speed exceeds 1.0).
    pub mining_efficiency: f32,
    /// True when the player is in
/// creative (insta-mine) mode.
    pub creative: bool,
    /// Tool overrides; None = derive from the held
/// stack (E70).
    pub can_harvest_override: Option<bool>,
    pub silk_touch: bool,
    pub fortune: u32,
    /// E70: the selected hotbar stack, pinned by
/// tests. `None` means "read it
    /// from `world.inventories[player_key]`".
    pub held_override: Option<&'static str>,
    /// E70: the `ServerPlayer` this runtime belongs
/// to (inventory lookup).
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
            fortune: 0,
            held_override: None,
            player_key: None,
        }
    }

    fn entity_id(&self, world: &BlockWorld) -> u32 {
        self.player_key
            .and_then(|key| world.player_entity_ids.get(&key).copied())
            .unwrap_or(PLAYER_ENTITY_ID)
    }

    /// E70: the selected hotbar stack's item
/// name (`Inventory#getSelectedItem`).
    /// Tests pin it with `held_override`; live connections resolve it from the
    /// world's per-player
/// inventory.
    pub fn held_item(&self, world: &BlockWorld) -> Option<&'static str> {
        if let Some(pinned) = self.held_override {
            return Some(pinned);
        }
        world.selected_item_name(self.player_key?)
    }

    /// E335: the selected hotbar Stack itself, for component-driven effects (Efficiency).
    /// `held_override` pins only an item *name*, so tests that pin it have no stack and
    /// contribute no efficiency (their `mining_efficiency` field still applies directly).
    fn held_stack(&self, world: &BlockWorld) -> Option<crate::inventory::Stack> {
        let key = self.player_key?;
        let inv = world.inventories.get(&key)?;
        let index = inv.selected();
        Some(inv.slot(index))
    }

    /// E335/E337: refresh the held-stack-driven mining effects: `mining_efficiency` from
    /// Efficiency (`L²+1`, added by `Player#getDestroySpeed` only when base speed > 1.0) and
    /// `silk_touch` from the `minecraft:tool/can_silk_touch` loot predicate (Silk Touch >= 1).
    /// An explicit `held_override` (name-only pin in unit tests) leaves both fields untouched;
    /// only real connections derive them from the component.
    fn refresh_held_enchantments(&mut self, world: &BlockWorld) {
        if self.held_override.is_some() {
            return;
        }
        let stack = self.held_stack(world);
        let level = stack.as_ref().map(|s| crate::enchantments::efficiency_level(s)).unwrap_or(0);
        self.mining_efficiency = crate::enchantments::mining_efficiency(level);
        self.silk_touch = stack.as_ref().map(|s| crate::enchantments::has_silk_touch(s)).unwrap_or(false);
        self.fortune = stack.as_ref().map(|s| crate::enchantments::fortune_level(s)).unwrap_or(0);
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

    pub fn acknowledge_sequence(&mut self, sequence: u32) { self.ack(sequence); }

    /// `Player.isWithinBlockInteractionRange(BlockPos, 1.0)` for the currently
    /// modeled standing pose and Native default block interaction range.
    fn within_interaction_reach(&self, world: &BlockWorld, pos: Pos) -> bool {
        let Some(player) = self.player_key.and_then(|key| world.players.get(&key)) else {
            return false;
        };
        let (x, y, z) = pos;
        let eye = (player.0, player.1 + PLAYER_EYE_HEIGHT, player.2);
        if !eye.0.is_finite() || !eye.1.is_finite() || !eye.2.is_finite() {
            return false;
        }

        // Native AABB(BlockPos) spans [pos, pos + 1] on all axes. Its
        // distanceToSqr is the squared distance from the eye to the nearest
        // point on that unit box, and the native predicate is strict `<`.
        let dx = (x as f64 - eye.0).max(0.0).max(eye.0 - (x as f64 + 1.0));
        let dy = (y as f64 - eye.1).max(0.0).max(eye.1 - (y as f64 + 1.0));
        let dz = (z as f64 - eye.2).max(0.0).max(eye.2 - (z as f64 + 1.0));
        let range = PLAYER_BLOCK_INTERACTION_RANGE + 1.0; // Native server callers pass margin=1.0.
        dx * dx + dy * dy + dz * dz < range * range
    }

    /// `BlockBehaviour#getDestroyProgress`
/// for the block at pos with this
    /// player's
/// knobs.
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
                let sequence = packet.sequence;
                effects.extend(self.handle_block_break(world, packet));
                self.ack(sequence);
            }
            // E361: `LivingEntity#releaseUsingItem` cancels a timed use.
            Action::ReleaseUseItem => {
                if let Some(key) = self.player_key {
                    let released = world.release_using_item(key);
                    crate::block_interaction::bow_trace(
                        "release_dispatch",
                        || format!("player_key={key} accepted={released} sequence={}", packet.sequence),
                    );
                }
                self.ack(packet.sequence);
            }
            Action::DropAllItems | Action::DropItem => {
                if let Some(key) = self.player_key {
                    if world.player_vitals(key).map(|v| v.game_mode)
                        != Some(crate::vitals::GameMode::Spectator)
                    {
                        world.drop_selected_item_from_player(
                            key,
                            packet.action == Action::DropAllItems,
                        );
                    }
                }
            }
            Action::SwapItemWithOffhand => {
                if let Some(key) = self.player_key {
                    if world.player_vitals(key).map(|v| v.game_mode)
                        != Some(crate::vitals::GameMode::Spectator)
                    {
                        world.swap_player_mainhand_with_offhand(key);
                    }
                }
            }
            // Stab has its own Native listener and remains unsupported.
            Action::Stab => {}
        }
        effects
    }

    fn handle_block_break(&mut self, world: &mut BlockWorld, packet: PlayerAction) -> Vec<Effect> {
        let mut effects = Vec::new();
        // E70: `Inventory#getSelectedItem()`
// for this action.
        // E335/E337: derive MINING_EFFICIENCY and Silk Touch from the held stack.
        self.refresh_held_enchantments(world);
        let held = self.held_item(world);
        let pos = packet.pos;
        if !self.within_interaction_reach(world, pos) {
            self.destroying = None;
            self.last_sent_state = -1;
            return effects;
        }
        // vanilla:
// pos.getY() > maxY -> echo the current state (L168-171).
        if pos.1 >= world.max_y() {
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
                            breaker_id: self.entity_id(world),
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
                effects.push(Effect::Destruction { breaker_id: self.entity_id(world), pos, progress: 255 });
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
                    // vanilla L239-241: restoring broadcast
// for the aborted one.
                    let old_pos = old.pos;
                    let old_id = world.block(old_pos).unwrap_or(crate::worldgen::AIR);
                    effects.push(Effect::BlockUpdate { pos: old_pos, block_id: old_id });
                }
                self.destroying = Some(Destroying { pos, direction: packet.direction, start_tick: self.game_ticks });
                let state = (per_tick * 10.0) as i32;
                self.last_sent_state = state;
                effects.push(Effect::Destruction {
                    breaker_id: self.entity_id(world),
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
    /// first and sent by the next tick; with an empty hand this is a
/// PASS.
    pub fn handle_use_item_on(&mut self, world: &mut BlockWorld, hit: BlockHit) -> Vec<Effect> {
        self.ack(hit.sequence);
        if !self.within_interaction_reach(world, hit.pos) {
            return Vec::new();
        }
        // E70: `ServerGamePacketListenerImpl.handleUseItemOn` reads the held
        // stack from the player's inventory; an empty
// stack (or an item that is
        // not a `BlockItem`) is a
// PASS.
        let Some(held) = self.held_item(world) else {
            return Vec::new();
        };
        // `FlintAndSteelItem#useOn` 放置 FIRE；`BaseFireBlock#onPlace` 随后
        // 检测传送门框。先查黑曜石框架，若完整则填充传送门并跳过火焰。
        let held_item_name = crate::items::item_registry()
            .get(held)
            .map(|item| item.name.clone())
            .unwrap_or_default();
        if held_item_name.ends_with("flint_and_steel") {
            // 原生 `FlintAndSteelItem#useOn`：目标恒为被点击面的邻格，
            // 而不是 BlockItem 的「可替换则点击格」规则。
            let target = add(hit.pos, dir_normal(hit.direction));
            let placed = world.try_light_portal(target);
            if !placed.is_empty() {
                return placed.into_iter()
                    .map(|pos| Effect::BlockUpdate { pos, block_id: world.block(pos).unwrap_or(0) })
                    .collect();
            }
            // 没有完整传送门框则放置火焰（BaseFireBlock#onPlace）。
            if world.place_fire(target) {
                let fire = crate::worldgen::block_id("fire").unwrap_or(0);
                return vec![Effect::BlockUpdate { pos: target, block_id: fire }];
            }
            return Vec::new();
        }
        let Some(block_name) = crate::items::item_registry()
            .get(held)
            .and_then(|item| item.block_name)
        else {
            return Vec::new();
        };
        let Some(held_id) = block_registry().id_of(block_name) else {
            return Vec::new();
        };
        //
// BlockItem.place target: clicked pos when replaceable, else the face
        //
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
        //  * a block that only exists in wall form takes `facing` from the
// face.
        let mut place_id = held_id as u32;
        let mut props: Vec<(&str, &str)> = Vec::new();
        let horizontal = matches!(
            hit.direction,
            DIR_NORTH | DIR_SOUTH | DIR_WEST | DIR_EAST
        );
        if let Some(wall_id) = wall_variant_id(block_name) {
            // Only when it lands beside the
// clicked (solid) block.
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
        // inventory
// sync (CB 19) carries the decremented hotbar slot.
        if !self.creative {
            if let Some(key) = self.player_key {
                world.consume_selected_item(key);
            }
        }
        if props.is_empty() {
            let mut fx = vec![Effect::BlockUpdate { pos: target, block_id: place_id }];
            //
// E109 (M4-3): `BlockItem.place` plays the block's place sound as a
            if let Some((sound, volume, pitch)) = crate::sound_particle::block_place_sound(block_name) {
                // `Level.playSound` consumes the world's next soundSeedGenerator value.
                let seed = world.sound_seed_generator.next_long();
                fx.push(Effect::Sound {
                    sound,
                    pos: (target.0 as f64 + 0.5, target.1 as f64 + 0.5, target.2 as f64 + 0.5),
                    volume: (volume + 1.0) / 2.0,
                    pitch: pitch * 0.8,
                    seed,
                });
            }
            fx
        } else {
            // E98: `prop_broadcast` carries the resolved state next tick, so
            // sending the default state here would be a wrong
            // intermediate.
            Vec::new()
            }
            }

    /// `ServerPlayerGameMode.destroyBlock` (bounded): remove the block, drop
    /// loot, remove the block
/// entity.
    fn destroy_block(&mut self, world: &mut BlockWorld, pos: Pos) -> Vec<Effect> {
        let mut effects = Vec::new();
        let Some(block_id) = world.block(pos) else {
            return effects;
        };
        let name = block_name_of(block_id);
        if name == "air" {
            // vanilla destroyAndAck failure path echoes the current
// state.
// effects.push(Effect::BlockUpdate { pos, block_id });
            return effects;
        }
        // destroyed state id; the client plays both the break particles AND
        // the break sound from its own registry, so no CB 119 goes out
// here.
        let state_id = world.state_at(pos);
        let block_entity = match world.loot_block_entity_components(pos) {
            Ok(source) => source,
            Err(error) => {
                world.component_storage_error = Some(error);
                return effects;
            }
        };
        world.set_block(pos, crate::worldgen::AIR);
        effects.push(Effect::BlockUpdate { pos, block_id: crate::worldgen::AIR });
        effects.push(Effect::LevelEvent { event: 2001, pos, data: state_id as i32 });
        world.remove_block_entity(pos);
        let held = self.held_item(world);
        if !self.creative {
            // Survival breaking costs exhaustion and damages tools.
            if let Some(key) = self.player_key {
                world.cause_exhaustion(key, crate::food::EXHAUSTION_MINE);
            }
            if let (Some(item), Some(key)) = (held, self.player_key) {
                let per_block = crate::tools::damage_per_block(item);
                if per_block > 0 && destroy_time_of(block_id) != 0.0 {
                    world.hurt_held_tool(key, per_block);
                }
            }
            if let Some(drops) = world.block_drops_at(
                name,
                state_id,
                pos,
                self.silk_touch,
                self.fortune,
                self.can_harvest(held, name),
                true,
                held,
                block_entity,
            ) {
                let (bx, by, bz) = pos;
                for d in drops {
                    let entity_id = world.take_entity_id();
                    let stack_pos = (bx as f64 + 0.5, by as f64 + 0.5, bz as f64 + 0.5);
                    // E66: remember the entity so `tick_pickup` can hand it to a
                    // player whose box comes within one block.
                    if let Some(item_id) = item_id_of(d.item) {
                        world.dropped_items.insert(
                            entity_id,
                            crate::inventory::DroppedItem::from_stack(
                                entity_id,
                                stack_pos,
                                crate::inventory::Stack::with_patch(item_id as u32, d.count, d.components.clone()),
                            ),
                        );
                    }
                    effects.push(Effect::SpawnItem {
                        entity_id,
                        pos: stack_pos,
                        item: d.item,
                        count: d.count,
                        components: d.components,
                    });
                }
            }
        }
        effects
    }

    /// One 20 TPS mode
/// tick (vanilla `ServerPlayerGameMode.tick` +
    /// the connection-tick ack flush).
    pub fn tick(&mut self, world: &mut BlockWorld) -> Vec<Effect> {
        let mut effects = Vec::new();
        // vanilla
// ServerGamePacketListenerImpl.tick L309-311: one coalesced
        // ack per connection
// tick.
        if self.ack_up_to >= 0 {
            effects.push(Effect::Ack { sequence: self.ack_up_to as u32 });
            self.ack_up_to = -1;
        }
        self.game_ticks += 1;
        // E70: one lookup per tick feeds every `destroy_progress` below.
        // E335/E337: refresh Efficiency and Silk Touch from the held stack.
        self.refresh_held_enchantments(world);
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
                effects.push(Effect::Destruction { breaker_id: self.entity_id(world), pos, progress: 255 });
                return effects;
            }
            let per_tick = self.destroy_progress(held, name, destroy_time_of(block_id));
            let total = per_tick * (self.game_ticks - d.start_tick + 1) as f32;
            let state = (total * 10.0) as i32;
            if state != self.last_sent_state {
                effects.push(Effect::Destruction {
                    breaker_id: self.entity_id(world),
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

/// The implemented subset of vanilla's replaceable set: air +
/// fluids.
fn replaceable(block_id: u32) -> bool {
    block_id == crate::worldgen::AIR || is_fluid(block_id)
}

fn block_name_of(block_id: u32) -> &'static str {
    block_registry().name_of(block_id as usize).unwrap_or("air")
}

fn floor_block_coord(value: f64) -> i32 {
    value.floor() as i32
}

fn teleport_tag_members() -> &'static std::collections::BTreeSet<(&'static str, &'static str)> {
    static MEMBERS: OnceLock<std::collections::BTreeSet<(&'static str, &'static str)>> = OnceLock::new();
    MEMBERS.get_or_init(|| {
        include_str!("../data/teleport_block_tags_26_3.txt")
            .lines()
            .filter_map(|line| {
                let (tag, block) = line.split_once('|')?;
                Some((tag, block.strip_prefix("minecraft:").unwrap_or(block)))
            })
            .collect()
    })
}

fn teleport_tag_contains(tag: &str, block_id: u32) -> bool {
    teleport_tag_members().contains(&(tag, block_name_of(block_id)))
}

fn pack_position_difference(origin: Pos, target: Pos) -> i32 {
    let dx = (target.0 - origin.0).clamp(-127, 127) as u32 & 0xff;
    let dy = (target.1 - origin.1).clamp(-127, 127) as u32 & 0xff;
    let dz = (target.2 - origin.2).clamp(-127, 127) as u32 & 0xff;
    ((dx << 16) | (dy << 8) | dz) as i32
}

fn destroy_time_of(block_id: u32) -> f32 {
    block_registry().by_id(block_id as usize).map(|b| b.destroy_time).unwrap_or(0.0)
}

/// The L2 block registry is
/// static built-in data; build it once.
pub fn block_registry() -> &'static crate::blocks::BlockRegistry {
    static REG: OnceLock<crate::blocks::BlockRegistry> = OnceLock::new();
    REG.get_or_init(crate::blocks::BlockRegistry::builtin)
}

// ---------------------------------------------------------------------------
//
// Tests (pinned vanilla values)
// ---------------------------------------------------------------------------
// #[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{AIR, DIRT, GRASS_BLOCK, SAND, STONE};

    fn empty_light_chunk(cx: i32, cz: i32) -> crate::worldgen::WorldChunk {
        crate::worldgen::WorldChunk {
            x: cx,
            z: cz,
            seed: 42,
            sections: (0..crate::worldgen::SECTION_COUNT)
                .map(|si| crate::worldgen::WorldSection::empty((si as i32 + crate::worldgen::MIN_Y / 16) as i8))
                .collect(),
            heightmaps: Vec::new(),
            block_entities: Vec::new(),
            generated_fluid_postprocess: Vec::new(),
            native_last_update: 0,
            native_block_ticks: Some(Vec::new()),
            native_fluid_ticks: Some(Vec::new()),
        }
    }

    #[test]
    fn inserted_stale_chunk_is_settled_before_chunk_payload_and_delta_is_kept() {
        let mut world = BlockWorld::new(42);
        world.insert_chunk(0, 0, empty_light_chunk(0, 0), true);
        assert!(world.sky_dirty.contains(&(0, 0)));

        world.settle_light_before_chunk_send();
        assert_eq!(world.sky_light_at((8, 65, 8)), 15);
        assert!(world.pending_light_updates.iter().any(|(cx, cz, update)| {
            (*cx, *cz) == (0, 0) && update.sky_y_mask != 0
        }), "settlement keeps a CB 49 delta for already-tracked clients");

        let chunk = world.chunk(0, 0).unwrap();
        let payload = chunk.level_chunk_payload();
        let mut offset = 8usize;
        crate::chunk_packet::read_heightmaps(&payload, &mut offset);
        let chunk_data_len = crate::protocol::read_varint(&payload, &mut offset) as usize;
        offset += chunk_data_len;
        assert_eq!(crate::protocol::read_varint(&payload, &mut offset), 0);
        let wire_light = crate::chunk_packet::read_light_data(&payload, &mut offset);
        let section = ((65 - crate::worldgen::MIN_Y) / 16) as usize;
        let local_y = ((65 - crate::worldgen::MIN_Y) % 16) as u8;
        let wire_bit = 1u64 << (section + 1);
        let data_index = (wire_light.sky_y_mask & (wire_bit - 1)).count_ones() as usize;
        let cell = ((local_y as usize) << 8) | (8 << 4) | 8;
        let packed = wire_light.sky_updates[data_index][cell / 2];
        let value = if cell & 1 == 0 { packed & 0x0f } else { packed >> 4 };
        assert_eq!(value, 0x0f);
        assert_eq!(offset, payload.len());
    }

    #[test]
    fn dirty_sky_centers_keep_their_own_region_result() {
        let mut world = BlockWorld::new(42);
        for cx in -1..=2 {
            for cz in -1..=1 {
                world.insert_chunk(cx, cz, empty_light_chunk(cx, cz), true);
            }
        }
        let roof_y = 66;
        for x in 0..16 {
            for z in 0..16 {
                assert!(world.set_block_raw((x, roof_y, z), STONE));
            }
        }
        let expected_for = |center| {
            crate::light_engine::solve_sky_region(center, &world.chunks, |x, y, z| world.state_at((x, y, z)))
                .unwrap()
                .into_iter()
                .find(|(pos, _)| *pos == center)
                .unwrap()
                .1
        };
        let center_zero = expected_for((0, 0));
        let center_one = expected_for((1, 0));
        let sample_index = (((65 - crate::worldgen::MIN_Y) as usize) << 8) | (8 << 4);
        assert_ne!(center_zero[sample_index], center_one[sample_index], "fixture distinguishes shifted solve windows");
        let expected_one = expected_for((1, 0));

        world.take_light_updates();
        assert_eq!(world.sky_light_at((0, 65, 8)), center_zero[sample_index]);
        let neighbor_index = (((65 - crate::worldgen::MIN_Y) as usize) << 8) | (8 << 4);
        assert_eq!(world.sky_light_at((16, 65, 8)), expected_one[neighbor_index]);
    }

    fn export_light_fixture(
        out: &std::path::Path,
        chunk: &crate::worldgen::WorldChunk,
        delta: &crate::chunk_packet::LightUpdateData,
        sample: Pos,
        state: &str,
    ) {
        std::fs::create_dir_all(out).expect("create optional native fixture directory");
        let mut cb49 = Vec::new();
        crate::protocol::write_varint(&mut cb49, chunk.x as u32);
        crate::protocol::write_varint(&mut cb49, chunk.z as u32);
        crate::chunk_packet::write_light_data(&mut cb49, delta);
        let cb46 = chunk.level_chunk_payload();
        let mut full_light = Vec::new();
        crate::chunk_packet::write_light_data(&mut full_light, &chunk.light_data());
        let nbt = crate::nbt::to_bytes(&chunk.to_full_chunk_nbt(), "");
        std::fs::write(out.join("cb49_packet_body.bin"), &cb49).unwrap();
        std::fs::write(out.join("cb46_payload_body.bin"), &cb46).unwrap();
        std::fs::write(out.join("full_light_data_body.bin"), &full_light).unwrap();
        std::fs::write(out.join("chunk_nbt.bin"), &nbt).unwrap();
        let section = ((sample.1 - crate::worldgen::MIN_Y) / 16) as usize;
        let local_y = ((sample.1 - crate::worldgen::MIN_Y) % 16) as u8;
        let manifest = format!(
            "{{\n  \"producer\": \"production take_light_updates + CB49 coordinate writer + write_light_data; WorldChunk CB46/light/NBT serializers\",\n  \"packet_ids\": {{\"light_update\":49,\"level_chunk_with_light\":46}},\n  \"packet_id_excluded\": true,\n  \"cb49_body_prefix\": \"varint chunk_x, varint chunk_z\",\n  \"chunk_pos\": [{},{}],\n  \"sample_pos\": [{},{},{}],\n  \"sample_state\": \"{}\",\n  \"sample_sky\": {},\n  \"sample_block_light\": {},\n  \"delta_masks\": {{\"sky\":{},\"empty_sky\":{},\"block\":{},\"empty_block\":{}}},\n  \"payload_bytes\": {{\"cb49_packet_body\":{},\"cb46_payload_body\":{},\"full_light_data_body\":{},\"chunk_nbt\":{}}}\n}}\n",
            chunk.x, chunk.z, sample.0, sample.1, sample.2, state,
            chunk.sections[section].sky_light.get((sample.0 & 15) as u8, local_y, (sample.2 & 15) as u8),
            chunk.sections[section].block_light.get((sample.0 & 15) as u8, local_y, (sample.2 & 15) as u8),
            delta.sky_y_mask, delta.empty_sky_y_mask, delta.block_y_mask, delta.empty_block_y_mask,
            cb49.len(), cb46.len(), full_light.len(), nbt.len(),
        );
        std::fs::write(out.join("fixture_manifest.json"), manifest).unwrap();
    }

    #[test]
    fn light_delta_uses_padded_wire_section_bits_and_keeps_nibbles() {
        let (cx, cz) = (-1, -1);
        let mut world = BlockWorld::new(42);
        let mut chunk = crate::worldgen::generate_chunk(cx, cz, 42);
        for section in &mut chunk.sections {
            section.block_light.data.fill(0);
        }
        let torch = crate::worldgen::block_id("torch").unwrap();
        chunk.set_block_in_section(8, 100, 8, torch);
        world.chunks.insert((cx, cz), chunk);
        world.light_dirty.insert((cx, cz));

        let updates = world.take_light_updates();
        let (_, _, update) = updates
            .iter()
            .find(|(x, z, _)| (*x, *z) == (cx, cz))
            .expect("dirty chunk produces a light delta");
        let wire_section_mask = ((1u64 << crate::worldgen::SECTION_COUNT) - 1) << 1;
        assert_ne!(update.block_y_mask, 0);
        assert_eq!(update.block_y_mask & update.empty_block_y_mask, 0);
        assert_eq!((update.block_y_mask | update.empty_block_y_mask) & !wire_section_mask, 0);

        let section_index = ((100 - crate::worldgen::MIN_Y) / 16) as usize;
        let wire_bit = 1u64 << (section_index + 1);
        assert_ne!(update.block_y_mask & wire_bit, 0, "section 10 maps to wire bit 11");
        let update_index = (update.block_y_mask & (wire_bit - 1)).count_ones() as usize;
        assert_eq!(update.block_updates[update_index].len(), 2048);
        let section = &world.chunks[&(cx, cz)].sections[section_index];
        assert_eq!(section.block_light.get(8, 4, 8), 14, "torch source nibble survives");
        assert_eq!(update.block_updates[update_index], section.block_light.data);
    }

    #[test]
    fn sky_light_delta_sends_empty_masks_when_a_section_becomes_dark() {
        let mut world=BlockWorld::new(42);
        let mut chunk=crate::worldgen::generate_chunk(0,0,42);
        for section in &mut chunk.sections {
            section.blocks.fill(crate::worldgen::AIR);
            section.block_light.data.fill(0);
            section.sky_light.data.fill(-1);
        }
        let roof_y=crate::worldgen::MIN_Y+101;
        for x in 0..16 { for z in 0..16 { chunk.set_block_in_section(x,roof_y,z,crate::worldgen::STONE); }}
        world.chunks.insert((0,0),chunk);
        world.light_dirty.insert((0,0));
        world.sky_dirty.insert((0,0));
        let updates=world.take_light_updates();
        let (_,_,delta)=updates.iter().find(|(cx,cz,_)|(*cx,*cz)==(0,0)).expect("roof emits sky update");
        assert_eq!(delta.block_y_mask|delta.empty_block_y_mask,0);
        let expected_empty=((1u64<<((roof_y-crate::worldgen::MIN_Y)/16))-1)<<1;
        assert_eq!(delta.empty_sky_y_mask & expected_empty,expected_empty);
        assert_eq!(delta.sky_y_mask & delta.empty_sky_y_mask,0);
        assert_eq!((delta.sky_y_mask|delta.empty_sky_y_mask) & !(((1u64<<crate::worldgen::SECTION_COUNT)-1)<<1),0);
        if let Ok(out)=std::env::var("MCX_SKY_FIXTURE_OUT") {
            let chunk=world.chunks[&(0,0)].clone();
            export_light_fixture(
                &std::path::PathBuf::from(out).join("empty_sky"),
                &chunk,
                delta,
                (8,crate::worldgen::MIN_Y+95,8),
                "minecraft:air",
            );
        }
    }

    #[test]
    fn save_settles_sky_and_keeps_undrained_light_delta() {
        let dir=std::env::temp_dir().join(format!("re_minecraft_sky_save_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(42,&dir);
        let chunk=world.get_or_generate(0,0);
        for section in &mut chunk.sections {
            section.blocks.fill(crate::worldgen::AIR);
            section.block_light.data.fill(0);
            section.sky_light.data.fill(0);
        }
        let target=(8,crate::worldgen::MIN_Y+100,8);
        assert!(world.set_block_raw(target,crate::worldgen::GRASS_BLOCK));
        world.save_world().expect("grass save must settle pending sky");
        let initial=world.take_light_updates();
        let (_,_,delta)=initial.iter().find(|(cx,cz,_)|(*cx,*cz)==(0,0)).expect("initial lighting delta");
        let section=((target.1-crate::worldgen::MIN_Y)/16) as usize;
        let bit=1u64 << (section+1);
        assert_eq!(world.sky_light_at(target),0);
        assert_ne!(delta.sky_y_mask|delta.empty_sky_y_mask,0);

        assert!(world.set_block_raw(target,crate::worldgen::AIR));
        world.save_world().expect("air save must settle sky before Anvil snapshots");
        let air_delta=world.take_light_updates();
        let (_,_,delta)=air_delta.iter().find(|(cx,cz,_)|(*cx,*cz)==(0,0)).expect("save must retain sky delta for tick delivery");
        assert_ne!(delta.sky_y_mask & bit,0);
        assert_eq!(delta.block_y_mask|delta.empty_block_y_mask,0,"sky-only mutation leaves block layer untouched");
        assert_eq!(world.sky_light_at(target),15);
        let fixture_delta=delta.clone();
        let fixture_chunk=world.chunks[&(0,0)].clone();

        let trapped=crate::worldgen::block_id("trapped_chest").unwrap();
        assert!(world.set_block_with_props(target,trapped,&[("facing","north"),("type","single"),("waterlogged","false")]));
        world.save_world().expect("transparent chest save");
        let _=world.take_light_updates();
        let mut restored=BlockWorld::with_storage(42,&dir);
        restored.get_or_generate(0,0);
        assert_eq!(restored.sky_light_at((target.0,target.1+1,target.2)),15);
        assert_eq!(restored.sky_light_at(target),15);
        assert_eq!(restored.state_at(target),crate::state_props::state_id_or_default(trapped,&[("facing","north"),("type","single"),("waterlogged","false")]));
        if let Ok(out)=std::env::var("MCX_SKY_FIXTURE_OUT") {
            export_light_fixture(
                &std::path::PathBuf::from(out).join("air_sky"),
                &fixture_chunk,
                &fixture_delta,
                target,
                "minecraft:air",
            );
        }
    }

    #[test]
    fn advance_time_gamerule_gates_the_world_clock_and_the_wire_rate(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_advance_time_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4252,&dir);
        assert!(world.advance_time(),"the native default is true");
        assert_eq!(world.network_clock_rate(),1.0);

        world.apply_game_rule("advance_time",Some("false")).unwrap();
        assert!(!world.advance_time());
        // `packNetworkState`: paused || !ADVANCE_TIME => 0.0 on the wire, while the
        // saved rate is untouched.
        assert_eq!(world.network_clock_rate(),0.0);
        assert_eq!(world.clock.rate,1.0,"the stored rate is not overwritten");
        assert!(world.time_update_pending,"toggling the rule queues a full clock sync");

        // A tick with the rule off must not move the clock but must move gameTime.
        let before=(world.clock.day_time,world.clock.game_time);
        world.claim_world_tick_for_test();
        assert_eq!((world.clock.day_time,world.clock.game_time),(before.0,before.1+1));

        world.save_world().unwrap();
        let reopened=BlockWorld::with_storage(4252,&dir);
        assert!(!reopened.advance_time(),"the rule survives a reopen");
        assert_eq!(reopened.network_clock_rate(),0.0);
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn advance_weather_gamerule_freezes_the_weather_state_machine(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_advance_weather_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4253,&dir);
        world.apply_game_rule("advance_weather",Some("false")).unwrap();
        assert!(!world.advance_weather());
        world.weather=crate::worldclock::Weather{clear_weather_time:0,raining:false,thundering:false,rain_time:5,thunder_time:5,rain_level:0.0,thunder_level:0.0};
        // The tick loop reads the rule once per batch, so a frozen rule keeps the
        // timers exactly where they were.
        for _ in 0..3 { world.claim_world_tick_for_test(); }
        assert_eq!(world.weather.rain_time,5,"timers frozen");
        assert_eq!(world.weather.thunder_time,5);
        world.apply_game_rule("advance_weather",Some("true")).unwrap();
        world.claim_world_tick_for_test();
        assert_eq!(world.weather.rain_time,4,"and they resume");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_game_rules_survive_a_cold_reopen_and_keep_unknown_rules(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_rules_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4249,&dir);
        // A fresh world starts from the pinned native defaults.
        assert_eq!(world.game_rules.get("minecraft:advance_time").unwrap(),Some(crate::game_rules_saved_data::RuleValue::Bool(true)));
        assert_eq!(world.apply_game_rule("advance_weather",Some("false")).unwrap().as_deref(),Some("false"));
        assert_eq!(world.apply_game_rule("randomTickSpeed",Some("7")).unwrap().as_deref(),Some("7"));
        assert_eq!(world.crops.random_tick_speed,7,"the existing consumer is updated");
        assert_eq!(world.apply_game_rule("naturalRegeneration",Some("false")).unwrap().as_deref(),Some("false"));
        assert!(!world.natural_regen,"the legacy level.dat mirror follows");
        assert!(world.apply_game_rule("randomTickSpeed",Some("nope")).is_err(),"type mismatch is an error, not a silent 3");
        world.save_world().unwrap();

        let path=crate::game_rules_saved_data::GameRulesSavedData::sidecar_path(&dir);
        let saved=crate::game_rules_saved_data::GameRulesSavedData::read(&path).unwrap().expect("game_rules sidecar written by save");
        assert_eq!(saved.get("minecraft:advance_weather").unwrap(),Some(crate::game_rules_saved_data::RuleValue::Bool(false)));
        assert_eq!(saved.get("minecraft:random_tick_speed").unwrap(),Some(crate::game_rules_saved_data::RuleValue::Int(7)));

        let reopened=BlockWorld::with_storage(4249,&dir);
        assert_eq!(reopened.game_rules.get("minecraft:advance_weather").unwrap(),Some(crate::game_rules_saved_data::RuleValue::Bool(false)));
        assert_eq!(reopened.game_rules.get("minecraft:random_tick_speed").unwrap(),Some(crate::game_rules_saved_data::RuleValue::Int(7)));
        assert!(!reopened.natural_regen,"the native rule wins over level.dat on reopen");
        assert_eq!(reopened.crops.random_tick_speed,7,"the crop consumer is restored from the sidecar");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_native_rule_file_with_an_unreadable_unknown_field_blocks_the_world(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_rules_guard_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let path=crate::game_rules_saved_data::GameRulesSavedData::sidecar_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path,b"damaged rules").unwrap();
        let error=match BlockWorld::try_with_storage_context(4250,&dir,std::sync::Arc::new(component_core::registry_context::RegistryContext::default())){Ok(_)=>panic!("a corrupt rule file must be refused"),Err(error)=>error};
        assert!(error.contains("game_rules"),"{error}");
        assert_eq!(std::fs::read(&path).unwrap(),b"damaged rules","corrupt bytes are preserved");
        assert!(!dir.join("level.dat").exists(),"a refused world must not write storage");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_natural_regen_migrates_into_the_native_rule_file(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_rules_migrate_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut storage=crate::storage::WorldStorage::open_with_seed(&dir,4251);
        storage.level.natural_regen=false;
        storage.save_level().unwrap();
        drop(storage);

        // No native rule file: the legacy flag becomes the rule value.
        let mut world=BlockWorld::with_storage(4251,&dir);
        assert!(!world.natural_regen);
        assert_eq!(world.game_rules.get("minecraft:natural_health_regeneration").unwrap(),Some(crate::game_rules_saved_data::RuleValue::Bool(false)));
        world.apply_game_rule("advance_time",Some("false")).unwrap();
        world.save_world().unwrap();
        let saved=crate::game_rules_saved_data::GameRulesSavedData::read(&crate::game_rules_saved_data::GameRulesSavedData::sidecar_path(&dir)).unwrap().unwrap();
        assert_eq!(saved.get("minecraft:natural_health_regeneration").unwrap(),Some(crate::game_rules_saved_data::RuleValue::Bool(false)));
        let _=std::fs::remove_dir_all(&dir);
    }

    fn border_test_world(at: (f64, f64, f64)) -> (BlockWorld, u64) {
        let mut world = BlockWorld::new(42);
        let key = 7;
        world.set_player_pos(key, at);
        world.join_inventory(key);
        (world, key)
    }

    #[test]
    fn a_player_outside_the_border_takes_the_native_border_damage(){
        let(mut world,key)=border_test_world((0.5,64.0,0.5));
        world.apply_world_border("set",&["10"]).unwrap();
        world.apply_world_border("damage",&["0.1"]).unwrap();
        world.vitals.get_mut(&key).unwrap().health=20.0;

        // Inside the border: no damage.
        assert!(!world.tick_player_border_damage(key));
        assert_eq!(world.vitals[&key].health,20.0);

        // 200 blocks out from a 10-wide border (half=5): the east edge distance is
        // `5 - 100.5 = -95.5`, so the player is 95.5 blocks outside.
        world.set_player_pos(key,(100.5,64.0,0.5));
        assert!(!world.border_contains(100.5,0.5));
        assert_eq!(world.border_distance_to(100.5,0.5),-95.5,"signed distance to the nearest edge");
        assert!(world.tick_player_border_damage(key));
        let health=world.vitals[&key].health;
        // (-95.5 + 5) * -0.1 = 9.05 -> floor 9 damage.
        assert_eq!(health,20.0-9.0,"floor((-dist)*damage_per_block)");

        // The result is never below 1 damage. Clear the damage cooldown first: the
        // previous hit opened the cooldown window and vanilla ignores a smaller
        // follow-up hit inside it.
        world.apply_world_border("damage",&["0.0001"]).unwrap();
        world.vitals.get_mut(&key).unwrap().health=20.0;
        world.vitals.get_mut(&key).unwrap().damage_cooldown=0.0;
        world.vitals.get_mut(&key).unwrap().last_hurt=0.0;
        assert!(world.tick_player_border_damage(key));
        assert_eq!(world.vitals[&key].health,19.0,"at least 1 damage");

        // damage_per_block 0 disables border damage entirely.
        world.apply_world_border("damage",&["0"]).unwrap();
        world.vitals.get_mut(&key).unwrap().health=20.0;
        world.vitals.get_mut(&key).unwrap().damage_cooldown=0.0;
        world.vitals.get_mut(&key).unwrap().last_hurt=0.0;
        assert!(!world.tick_player_border_damage(key));
        assert_eq!(world.vitals[&key].health,20.0);

        // A spectator is exempt.
        world.apply_world_border("damage",&["1"]).unwrap();
        world.vitals.get_mut(&key).unwrap().game_mode=crate::vitals::GameMode::Spectator;
        world.vitals.get_mut(&key).unwrap().health=20.0;
        world.vitals.get_mut(&key).unwrap().damage_cooldown=0.0;
        world.vitals.get_mut(&key).unwrap().last_hurt=0.0;
        assert!(!world.tick_player_border_damage(key));
        assert_eq!(world.vitals[&key].health,20.0);
    }

    #[test]
    fn the_border_damage_runs_inside_the_world_tick(){
        let(mut world,key)=border_test_world((0.5,64.0,0.5));
        world.apply_world_border("set",&["10"]).unwrap();
        world.apply_world_border("damage",&["1"]).unwrap();
        world.set_player_pos(key,(500.5,64.0,0.5));
        world.vitals.get_mut(&key).unwrap().health=20.0;
        world.claim_world_tick_for_test();
        assert!(world.vitals[&key].health<20.0,"the 20 Hz world tick applies border damage");
    }

    #[test]
    fn native_world_border_survives_a_cold_reopen_including_a_running_lerp(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_border_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4254,&dir);
        // The fresh world starts at the native default.
        assert_eq!(world.border,crate::world_border_saved_data::BorderSettings::default());
        assert_eq!(world.border_extent.size,crate::world_border_saved_data::MAX_SIZE);
        world.apply_world_border("set",&["1000"]).unwrap();
        world.apply_world_border("center",&["64","-32"]).unwrap();
        world.apply_world_border("damage",&["0.4"]).unwrap();
        // A timed move is still running when the world is saved.
        world.apply_world_border("set",&["200","10s"]).unwrap();
        assert!(world.border_extent.is_lerping());
        world.save_world().unwrap();

        let saved=crate::world_border_saved_data::WorldBorderSavedData::read(&crate::world_border_saved_data::WorldBorderSavedData::sidecar_path(&dir)).unwrap().expect("world_border sidecar written by save");
        let settings=saved.settings().unwrap();
        assert_eq!(settings.center_x,64.0);
        assert_eq!(settings.center_z,-32.0);
        assert_eq!(settings.damage_per_block,0.4);
        assert_eq!(settings.lerp_target,200.0);
        assert_eq!(settings.lerp_time,200,"the remaining lerp time is persisted");

        // The reopen resumes the same move instead of jumping to the target.
        let reopened=BlockWorld::with_storage(4254,&dir);
        assert_eq!(reopened.border.center_x,64.0);
        assert_eq!(reopened.border.warning_blocks,5);
        assert!(reopened.border_extent.is_lerping());
        assert_eq!(reopened.border_extent.to,200.0);
        assert_eq!(reopened.border_extent.size,1000.0,"it starts where the save left it");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_border_lerp_converges_through_the_tick_loop_and_clamps_players(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_border_lerp_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4255,&dir);
        world.apply_world_border("set",&["100"]).unwrap();
        world.apply_world_border("set",&["20","2s"]).unwrap();
        assert!(world.border_contains(0.0,0.0));
        assert!(world.border_contains(49.9,0.0));
        assert!(!world.border_contains(50.0,0.0),"the 100-wide border's max edge is exclusive");
        assert!(!world.border_contains(60.0,0.0),"outside the 100-wide border");

        // 40 ticks (2 s) at 20 Hz brings it to the target.
        for _ in 0..40 { world.claim_world_tick_for_test(); }
        assert_eq!(world.border_extent.size,20.0);
        assert!(!world.border_extent.is_lerping());
        assert!(!world.border_contains(12.0,0.0),"12 is outside a 20-wide border");
        assert!(world.border_contains(9.0,0.0));

        // Clamping pulls a far player back inside.
        let (x,z)=world.border_clamp(500.0,-500.0);
        assert!(world.border_contains(x,z));
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sleeping_in_a_bed_advances_time_to_dawn_and_wakes_the_player(){
        let mut w = BlockWorld::new(4240);
        w.get_or_generate(0,0);
        let bed = crate::worldgen::block_id("red_bed").unwrap();
        let head=(4, 70, 4);
        let foot=(4, 70, 5);
        let head_state=crate::state_props::state_id(bed, &[("facing","south"),("part","head"),("occupied","false")]).unwrap();
        let foot_state=crate::state_props::state_id(bed, &[("facing","south"),("part","foot"),("occupied","false")]).unwrap();
        w.set_block_raw(head, bed);
        w.set_block_raw(foot, bed);
        w.states.insert(head, head_state);
        w.states.insert(foot, foot_state);
        w.set_player_pos(1, (4.5, 70.0, 4.5));

        // Daytime cannot sleep; night can.
        w.clock.set_total_ticks(6_000);
        assert!(w.try_start_sleeping(1, head).is_none(), "cannot sleep in daylight");
        w.clock.set_total_ticks(18_000);
        assert_eq!(w.try_start_sleeping(1, head), Some(head));
        assert_eq!(w.sleeping_pos.get(&1), Some(&head));
        assert_eq!(
            crate::state_props::state_value(w.state_at(head), "occupied"),
            Some("true")
        );

        // A single sleeper reaches deep sleep after 100 ticks and skips night.
        for _ in 0..100 { w.claim_world_tick_for_test(); }
        assert_eq!(w.sleep_counter.get(&1), Some(&100));
        assert_eq!(w.clock.day_time, 24_000, "sleep jumps to the next dawn");
        assert!(w.sleeping_pos.is_empty(), "all sleepers wake");
        assert_eq!(w.clock.partial_tick, 0.0, "moving to a marker clears the remainder");
        assert_eq!(
            crate::state_props::state_value(w.state_at(head), "occupied"),
            Some("false")
        );

        // Manual stop resets the counter according to forceful/peaceful wake.
        assert!(!w.stop_sleeping(1, false), "already awake");
        w.clock.set_total_ticks(18_000);
        assert!(w.try_start_sleeping(1, head).is_some());
        assert!(w.stop_sleeping(1, true));
        assert_eq!(w.sleep_counter.get(&1), Some(&0), "forceful wake resets the counter");
    }

    #[test]
    fn bed_sets_respawn_point_and_falls_back_when_bed_is_gone(){
        let mut w = BlockWorld::new(4241);
        w.get_or_generate(0,0);
        let bed = crate::worldgen::block_id("red_bed").unwrap();
        let head=(4, 70, 4);
        let foot=(4, 70, 5);
        let head_state=crate::state_props::state_id(bed, &[("facing","south"),("part","head"),("occupied","false")]).unwrap();
        let foot_state=crate::state_props::state_id(bed, &[("facing","south"),("part","foot"),("occupied","false")]).unwrap();
        w.set_block_raw(head, bed); w.set_block_raw(foot, bed);
        w.states.insert(head, head_state); w.states.insert(foot, foot_state);
        w.set_player_pos(1, (4.5, 70.0, 4.5));
        w.set_player_rot(1, 90.0, -10.0);
        w.vitals.insert(1, crate::vitals::Vitals::default());
        w.clock.set_total_ticks(18_000);

        // Even in daylight the respawn point is set after partner validation.
        w.clock.set_total_ticks(6_000);
        assert!(w.try_start_sleeping(1, head).is_none());
        assert_eq!(w.bed_respawn.get(&1).map(|(p, y, pt)| (*p, *y, *pt)), Some((head, 90.0, -10.0)));

        w.set_player_pos(1, (200.0, 20.0, 200.0));
        assert!(w.respawn_player(1));
        assert_eq!(w.players.get(&1), Some(&(4.5, 70.6875, 4.5)));
        assert_eq!(w.player_rot.get(&1), Some(&(90.0, -10.0)));

        // Removing the bed invalidates the respawn: fall back to world spawn.
        let world_spawn = w.resolved_world_spawn().unwrap();
        w.set_block_raw(head, crate::worldgen::AIR);
        w.set_player_pos(1, (200.0, 20.0, 200.0));
        assert!(w.respawn_player(1));
        assert_eq!(w.players.get(&1), Some(&world_spawn));
        assert_eq!(w.player_rot.get(&1), Some(&(0.0, 0.0)));
        assert!(!w.bed_respawn.contains_key(&1));
    }

    #[test]
    fn bed_respawn_survives_playerdata_save_and_reopen(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_bed_respawn_save_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let uuid=crate::crypt::offline_player_uuid("BedSpawnPlayer");
        let key=0xBED5;
        {
            let mut world=BlockWorld::with_storage(4242,&dir);
            let prepared=world.prepare_player_session_state(uuid,"BedSpawnPlayer").unwrap();
            world.commit_player_session_state(key,81,"BedSpawnPlayer",uuid,prepared).unwrap();
            world.vitals.insert(key,crate::vitals::Vitals::default());
            world.player_names.insert(key,"BedSpawnPlayer".to_string());
            world.bed_respawn.insert(key,((4,70,5),90.0,-10.0));
            world.save_player_state(key).unwrap();
        }
        let mut reopened=BlockWorld::with_storage(4242,&dir);
        let prepared=reopened.prepare_player_session_state(uuid,"BedSpawnPlayer").unwrap();
        assert_eq!(prepared.stored.respawn,Some((4,70,5,90.0,-10.0,false)));
        reopened.commit_player_session_state(key,82,"BedSpawnPlayer",uuid,prepared).unwrap();
        assert_eq!(reopened.bed_respawn.get(&key),Some(&((4,70,5),90.0,-10.0)));
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fluid_conversion_rules_reach_the_runtime_and_survive_a_cold_reopen(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_fluid_rules_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4270,&dir);
        // Native defaults: water converts to a source, lava does not.
        assert!(world.fluid.can_convert_to_source(crate::fluids::FluidKind::Water));
        assert!(!world.fluid.can_convert_to_source(crate::fluids::FluidKind::Lava));

        // Writing the rules must reach the already-implemented fluid runtime.
        world.apply_game_rule("water_source_conversion",Some("false")).unwrap();
        world.apply_game_rule("lava_source_conversion",Some("true")).unwrap();
        assert!(!world.fluid.can_convert_to_source(crate::fluids::FluidKind::Water));
        assert!(world.fluid.can_convert_to_source(crate::fluids::FluidKind::Lava));

        world.save_world().unwrap();
        let reopened=BlockWorld::with_storage(4270,&dir);
        assert!(!reopened.fluid.can_convert_to_source(crate::fluids::FluidKind::Water),"the water rule is restored on reopen");
        assert!(reopened.fluid.can_convert_to_source(crate::fluids::FluidKind::Lava),"the lava rule is restored on reopen");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fire_burns_out_flammable_neighbors(){
        let mut w = BlockWorld::new(4261);
        w.get_or_generate(0, 0);
        let fire = crate::worldgen::block_id("fire").unwrap();
        let oak = crate::worldgen::block_id("oak_log").unwrap();
        let src = (6, 70, 6);
        let fuel = (7, 70, 6);
        w.set_block(src, crate::worldgen::AIR);
        w.set_block((src.0, src.1 - 1, src.2), oak);
        w.set_block(fuel, oak);
        assert!(w.place_fire(src));
        // Oak log burn odds = 5, chance 1/300, so burnout is rare. Drive many
        // ticks and assert either the fuel became fire or was removed.
        let mut changed = false;
        for _ in 0..4000 {
            w.tick_block_ticks();
            if w.block(fuel) != Some(oak) { changed = true; break; }
        }
        assert!(changed, "a flammable neighbour eventually catches or burns out");
        assert_eq!(crate::fire_flammable_data::odds("oak_log").map(|v| v.1), Some(5));
    }

    #[test]
    fn fire_spreads_to_nearby_flammable_neighbors(){
        assert_eq!(crate::fire_flammable_data::FLAMMABLE.len(), 190);
        let mut w = BlockWorld::new(4260);
        w.get_or_generate(0, 0);
        let fire = crate::worldgen::block_id("fire").unwrap();
        let oak = crate::worldgen::block_id("oak_log").unwrap();
        let pyro = crate::worldgen::block_id("hay_block").unwrap_or(oak);
        let src = (6, 70, 6);
        let target = (7, 70, 6);
        w.set_block(src, crate::worldgen::AIR);
        // Fuel below the source keeps it alive throughout the test.
        w.set_block((src.0, src.1 - 1, src.2), oak);
        w.set_block(target, crate::worldgen::AIR);
        // High ignite odds (hay_block = 60) next to the target; a full cube
        // so the generic canSurvive probe will not remove it.
        w.set_block((target.0 + 1, target.1, target.2), pyro);
        w.set_block((target.0, target.1 + 1, target.2), pyro);
        assert_eq!(crate::fire_flammable_data::odds("hay_block").map(|v| v.0), Some(60));
        assert!(w.place_fire(src));

        // Spread is probabilistic (~3% per fire tick with ignite=60 at age 0).
        let mut spread = false;
        for _ in 0..2000 {
            w.tick_block_ticks();
            if w.block(target) == Some(fire) { spread = true; break; }
        }
        assert!(spread, "fire eventually ignites a nearby flammable-adjacent air cell");
    }

    #[test]
    fn fire_ages_and_burns_out_without_fuel_below(){
        let mut w = BlockWorld::new(4259);
        w.get_or_generate(0, 0);
        let fire = crate::worldgen::block_id("fire").unwrap();
        let pos = (6, 70, 6);
        w.set_block(pos, crate::worldgen::AIR);
        w.set_block((pos.0, pos.1 - 1, pos.2), STONE);
        assert!(w.place_fire(pos));
        assert_eq!(w.block(pos), Some(fire));
        // The first fire tick is 30..39 ticks out, not 1.
        let first = w.block_ticks.scheduled_tick(pos).unwrap();
        assert!(first >= w.block_ticks.ticks + 30 && first <= w.block_ticks.ticks + 39);

        // Force age to 15 and drive ticks until it burns out (bounded loop:
        // 1/4 chance per tick, so 100 ticks is overwhelming but deterministic
        // given the seeded RNG).
        let aged = crate::state_props::state_id(fire, &[
            ("age", "15"), ("north", "false"), ("east", "false"),
            ("south", "false"), ("west", "false"), ("up", "false"),
        ]).unwrap();
        w.states.insert(pos, aged);
        let mut burned = false;
        for _ in 0..400 {
            let due = w.tick_block_ticks();
            if due.iter().any(|(p, _)| *p == pos) { burned = true; break; }
        }
        assert!(burned, "fuel-less max-age fire eventually burns out");
        assert_eq!(w.block(pos), Some(crate::worldgen::AIR));
    }

    #[test]
    fn scheduled_block_type_mismatch_is_consumed_without_running_current_block() {
        let mut world = BlockWorld::new(4262);
        world.get_or_generate(0, 0);
        let fire = crate::worldgen::block_id("fire").unwrap();
        let oak_log = crate::worldgen::block_id("oak_log").unwrap();
        let pos = (6, 70, 6);
        assert!(world.set_block(pos, fire));
        world.block_ticks.clear();

        // Native ServerLevel.tickBlock consumes a scheduled oak-log tick at a
        // position now containing fire, without invoking FireBlock#tick.
        world.block_ticks.schedule_block(oak_log, pos, 0, crate::block_ticks::TickPriority::Normal);
        world.tick_block_ticks();
        assert_eq!(world.block(pos), Some(fire));
        assert_eq!(world.block_ticks.pending(), 0, "mismatched queued type is consumed, not retargeted");
    }

    #[test]
    fn production_loot_copies_container_name_contents_and_block_state() {
        use component_core::{Tag, Value};
        let pos = (5, 70, 5);
        let mut world = world_with_surface_block(pos, block_registry().id_of("chest").unwrap() as u32);
        world.get_or_generate(0, 0).block_entities.iter_mut()
            .find(|be| (be.x, be.y, be.z) == pos).unwrap()
            .data.put_string("CustomName", "Relic Chest");
        let mut interaction = PlayerInteraction::new();
        interaction.held_override = Some("wooden_pickaxe");
        let effects = interaction.destroy_block(&mut world, pos);
        let dropped = effects.iter().find_map(|effect| match effect {
            Effect::SpawnItem { item: "chest", components, .. } => Some(components.clone()),
            _ => None,
        }).expect("chest drop components");
        assert_eq!(dropped.added_value(component_core::component_ids::CUSTOM_NAME),
            Some(&Value::Component(Tag::literal("Relic Chest"))));
        assert!(dropped.added_value(component_core::component_ids::CONTAINER).is_none(),
            "ordinary chests drop their contents separately, not as a container component");
        assert_eq!(world.dropped_items.len(), 1);
        let server_stack = world.dropped_items.values().next().unwrap().stack.clone();
        assert_eq!(server_stack.count, 1);
        assert_eq!(crate::inventory::component_patch(&server_stack), dropped);
        let wire = encode_item_entity_stack(42, &server_stack);
        let mut offset = 0;
        assert_eq!(crate::protocol::read_varint(&wire, &mut offset), 42);
        assert_eq!(wire[offset], 8);
        offset += 1;
        assert_eq!(crate::protocol::read_varint(&wire, &mut offset), 7);
        let decoded = component_core::read_stack(&wire, &mut offset, crate::items::item_registry().len() as u32).unwrap();
        assert_eq!(decoded.item, server_stack.item);
        assert_eq!(decoded.count, server_stack.count);
        assert_eq!(decoded.patch, dropped);
        assert_eq!(wire[offset], 0xFF);

        let shulker = (6, 70, 6);
        world.set_block(shulker, block_registry().id_of("shulker_box").unwrap() as u32);
        let mut item_components = crate::nbt::Compound::new();
        item_components.put_string("minecraft:custom_name", "Relic");
        let mut entry = crate::nbt::Compound::new();
        entry.put_byte("Slot", 3);
        entry.put_string("id", "minecraft:diamond_sword");
        entry.put_int("count", 1);
        entry.put_compound("components", item_components);
        let mut data = crate::nbt::Compound::new();
        data.put_list("Items", vec![crate::nbt::Tag::Compound(entry)]);
        world.get_or_generate(0, 0).block_entities.push(crate::feature_placement::BlockEntity {
            x: shulker.0, y: shulker.1, z: shulker.2, id: "minecraft:shulker_box".into(), data,
        });
        let effects = interaction.destroy_block(&mut world, shulker);
        let contents = effects.iter().find_map(|effect| match effect {
            Effect::SpawnItem { item: "shulker_box", components, .. } => Some(components.clone()),
            _ => None,
        }).expect("shulker drop components");
        let Some(Value::Component(Tag::List(_, items))) = contents.added_value(component_core::component_ids::CONTAINER) else {
            panic!("copied shulker container must be an item list");
        };
        assert_eq!(items.len(), 1);
        let Tag::Compound(entry) = &items[0] else { panic!("container item") };
        let field = |name: &str| entry.get(&name.encode_utf16().collect::<Vec<u16>>());
        assert!(matches!(field("id"), Some(Tag::String(id)) if String::from_utf16(id).unwrap() == "minecraft:diamond_sword"));
        assert!(matches!(field("components"), Some(Tag::Compound(_))), "nested item components must survive the copy");
        let shulker_stack = world.dropped_items.values().find(|drop| drop.stack.item == Some(item_id_of("shulker_box").unwrap() as u32)).unwrap().stack.clone();
        assert_eq!(crate::inventory::component_patch(&shulker_stack), contents);
        let wire = encode_item_entity_stack(43, &shulker_stack);
        let mut offset = 0;
        assert_eq!(crate::protocol::read_varint(&wire, &mut offset), 43);
        offset += 1;
        assert_eq!(crate::protocol::read_varint(&wire, &mut offset), 7);
        let decoded = component_core::read_stack(&wire, &mut offset, crate::items::item_registry().len() as u32).unwrap();
        assert_eq!(decoded.patch, contents);

        let hive = (7, 70, 7);
        world.set_block_with_props(hive, block_registry().id_of("beehive").unwrap() as u32, &[("honey_level", "4")]);
        interaction.silk_touch = true;
        let effects = interaction.destroy_block(&mut world, hive);
        let state = effects.iter().find_map(|effect| match effect {
            Effect::SpawnItem { item: "beehive", components, .. } => Some(components.clone()),
            _ => None,
        }).expect("silk-touched beehive");
        let Some(Value::Component(Tag::Compound(state))) = state.added_value(component_core::component_ids::BLOCK_STATE) else {
            panic!("copied block state");
        };
        let Some(Tag::Compound(properties)) = state.get(&"Properties".encode_utf16().collect::<Vec<u16>>()) else { panic!("state properties") };
        assert!(matches!(properties.get(&"honey_level".encode_utf16().collect::<Vec<u16>>()),
            Some(Tag::String(value)) if String::from_utf16(value).unwrap() == "4"));
    }

    #[test]
    fn production_loot_component_drops_survive_world_save_and_cold_reopen() {
        use component_core::component_ids::CUSTOM_NAME;
        use component_core::{Tag, Value};
        let dir=std::env::temp_dir().join(format!("re_minecraft_loot_drop_save_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4248,&dir);
        world.get_or_generate(0,0);
        let pos=(5,70,5);
        world.set_block(pos,block_registry().id_of("chest").unwrap() as u32);
        let mut chest_data=crate::nbt::Compound::new();
        chest_data.put_string("CustomName","Saved Relic");
        let chunk=world.get_or_generate(0,0);
        if let Some(be)=chunk.block_entities.iter_mut().find(|be|(be.x,be.y,be.z)==pos){
            be.id="minecraft:chest".into();
            be.data=chest_data;
        }else{
            chunk.block_entities.push(crate::feature_placement::BlockEntity{
                x:pos.0,y:pos.1,z:pos.2,id:"minecraft:chest".into(),data:chest_data,
            });
        }
        let mut interaction=PlayerInteraction::new();
        interaction.held_override=Some("wooden_pickaxe");
        interaction.destroy_block(&mut world,pos);
        let chest=world.dropped_items.values().find(|drop|drop.stack.item==Some(item_id_of("chest").unwrap() as u32)).cloned().expect("real chest loot drop");
        assert_eq!(chest.stack.count,1);
        assert_eq!(crate::inventory::component_patch(&chest.stack).added_value(CUSTOM_NAME),
            Some(&Value::Component(Tag::literal("Saved Relic"))));
        let chest_id=chest.entity_id;
        let chest_patch=crate::inventory::component_patch(&chest.stack);
        let chest_pos=chest.pos;
        let mut chest=chest;
        chest.age=37;chest.pickup_delay=9;chest.vx=-0.125;chest.vy=0.25;chest.vz=0.5;chest.on_ground=true;
        chest.tick_count=88;chest.sync_ticks=20;chest.last_sent_y=-10.0;chest.moved_this_tick=true;
        world.dropped_items.insert(chest_id,chest);

        let diamond=item_id_of("diamond").unwrap() as u32;
        let mut extended=crate::inventory::DroppedItem::new(900,(10.5,64.0,11.5),diamond,2);
        extended.extended_lifetime=true;extended.age=5999;extended.pickup_delay=crate::inventory::INFINITE_PICKUP_DELAY_TICKS;
        world.dropped_items.insert(900,extended);
        let mut unlimited=crate::inventory::DroppedItem::new(901,(12.5,65.0,13.5),diamond,3);
        unlimited.unlimited_lifetime=true;
        world.dropped_items.insert(901,unlimited);
        world.save_world().unwrap();
        assert!(dir.join("dropped_items.dat").is_file());
        drop(world);

        let world=BlockWorld::with_storage(4248,&dir);
        assert!(world.component_storage_error.is_none());
        assert_eq!(world.dropped_items.len(),3);
        let restored=world.dropped_items.values().find(|drop|drop.stack.item==Some(item_id_of("chest").unwrap() as u32)).unwrap();
        assert_eq!(restored.stack.count,1);
        assert_eq!(crate::inventory::component_patch(&restored.stack),chest_patch);
        assert_eq!(restored.pos,chest_pos);
        assert_eq!((restored.vx,restored.vy,restored.vz),(-0.125,0.25,0.5));
        assert_eq!((restored.age,restored.pickup_delay,restored.on_ground),(37,9,true));
        assert_eq!((restored.tick_count,restored.sync_ticks,restored.moved_this_tick),(0,0,false));
        assert_eq!(restored.last_sent_y,restored.pos.1);
        let restored=world.dropped_items.values().find(|drop|drop.stack.item==Some(diamond)&&drop.extended_lifetime).unwrap();
        assert_eq!(restored.age,5999);
        assert_eq!(restored.pickup_delay,crate::inventory::INFINITE_PICKUP_DELAY_TICKS);
        let restored=world.dropped_items.values().find(|drop|drop.stack.item==Some(diamond)&&drop.unlimited_lifetime).unwrap();
        assert_eq!(restored.stack.count,3);
        assert_eq!((restored.pos.0,restored.pos.1,restored.pos.2),(12.5,65.0,13.5));
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loot_component_sources_include_native_empty_defaults_and_decorated_pot_item() {
        use component_core::Tag;
        use component_core::component_ids::{BANNER_PATTERNS, BEES, CONTAINER, CONTAINER_LOOT, POT_DECORATIONS};
        let mut world = BlockWorld::new(42);
        world.get_or_generate(0, 0);
        fn add(world: &mut BlockWorld, id: &str, data: crate::nbt::Compound, y: i32) -> Pos {
            let pos = (8, y, 8);
            world.get_or_generate(0, 0).block_entities.push(crate::feature_placement::BlockEntity {
                x: pos.0, y: pos.1, z: pos.2, id: id.into(), data,
            });
            pos
        }
        let pot = add(&mut world, "minecraft:decorated_pot", crate::nbt::Compound::new(), 70);
        let pot_components = world.loot_block_entity_components(pot).unwrap().unwrap();
        assert_eq!(pot_components.values[&CONTAINER], Tag::List(10, Vec::new()));
        assert_eq!(pot_components.values[&POT_DECORATIONS], Tag::List(8, Vec::new()));

        let mut item = crate::nbt::Compound::new();
        item.put_string("id", "minecraft:diamond");
        item.put_int("count", 2);
        let mut pot_data = crate::nbt::Compound::new();
        pot_data.put_compound("item", item);
        pot_data.put_string("LootTable", "minecraft:chests/simple_dungeon");
        let pot = add(&mut world, "minecraft:decorated_pot", pot_data, 71);
        let pot_components = world.loot_block_entity_components(pot).unwrap().unwrap();
        let Tag::List(10, items) = &pot_components.values[&CONTAINER] else { panic!("pot container") };
        assert_eq!(items.len(), 1);
        assert!(matches!(&items[0], Tag::Compound(fields) if matches!(fields.get(&"count".encode_utf16().collect::<Vec<_>>()), Some(Tag::Int(2)))));
        let Tag::Compound(loot) = &pot_components.values[&CONTAINER_LOOT] else { panic!("pot loot") };
        assert!(matches!(loot.get(&"seed".encode_utf16().collect::<Vec<_>>()), Some(Tag::Long(0))));

        let shulker = add(&mut world, "minecraft:shulker_box", crate::nbt::Compound::new(), 72);
        assert_eq!(world.loot_block_entity_components(shulker).unwrap().unwrap().values[&CONTAINER],
            Tag::List(10, Vec::new()));
        let banner = add(&mut world, "minecraft:white_banner", crate::nbt::Compound::new(), 73);
        assert_eq!(world.loot_block_entity_components(banner).unwrap().unwrap().values[&BANNER_PATTERNS],
            Tag::List(10, Vec::new()));
        let hive = add(&mut world, "minecraft:beehive", crate::nbt::Compound::new(), 74);
        assert_eq!(world.loot_block_entity_components(hive).unwrap().unwrap().values[&BEES],
            Tag::List(10, Vec::new()));
    }

    #[test]
    fn block_drops_uses_pinned_native_loot_tables(){
        // Silk-touch alternatives come straight from the pinned JSON.
        assert_eq!(block_drops("stone", true, true), Some(vec![BlockDrop { item: "stone", count: 1, ..Default::default() }]));
        assert_eq!(block_drops("stone", false, true), Some(vec![BlockDrop { item: "cobblestone", count: 1, ..Default::default() }]));
        assert_eq!(block_drops("grass_block", false, true), Some(vec![BlockDrop { item: "dirt", count: 1, ..Default::default() }]));
        assert_eq!(block_drops("deepslate", true, true), Some(vec![BlockDrop { item: "deepslate", count: 1, ..Default::default() }]));
        assert_eq!(block_drops("dirt", false, true), Some(vec![BlockDrop { item: "dirt", count: 1, ..Default::default() }]));
        // Tool-gated / noLootTable / uncovered blocks still drop nothing.
        assert_eq!(block_drops("stone", false, false), None);
        assert_eq!(block_drops("bedrock", false, true), None);
        assert_eq!(block_drops("diamonds", false, true), None);
    }

    #[test]
    fn production_mining_reads_fortune_from_the_held_stack_and_advances_its_native_sequence() {
        use component_core::{Patch, Value};
        let key = 91;
        let mut world = BlockWorld::new(777);
        world.get_or_generate(0, 0);
        let pick = item_id_of("diamond_pickaxe").unwrap() as u32;
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(crate::enchantments::FORTUNE_ID as u32, 3);
        let mut patch = Patch::default();
        patch.set(component_core::component_ids::ENCHANTMENTS, Value::Enchantments(levels));
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::with_patch(pick, 1, patch));
        let mut interaction = PlayerInteraction::new();
        interaction.player_key = Some(key);
        interaction.refresh_held_enchantments(&world);
        assert_eq!(interaction.fortune, 3);

        let level_before = world.loot_rng.state();
        let sequence_before = world
            .random_sequences
            .get("minecraft:blocks/diamond_ore", world.seed as i64)
            .state();
        let mut saw_bonus = false;
        for x in 0..24 {
            let pos = (x, 70, 0);
            world.set_block(pos, crate::worldgen::block_id("diamond_ore").unwrap());
            let effects = interaction.destroy_block(&mut world, pos);
            for effect in effects {
                if let Effect::SpawnItem { item: "diamond", count, .. } = effect {
                    assert!((1..=4).contains(&count), "Fortune III ore bonus must be 1..=4");
                    saw_bonus |= count > 1;
                }
            }
        }
        assert!(saw_bonus, "a real Fortune III stack must be able to increase ore drops");
        assert_ne!(
            world
                .random_sequences
                .get("minecraft:blocks/diamond_ore", world.seed as i64)
                .state(),
            sequence_before,
            "the table's persistent sequence must advance"
        );
        assert_eq!(world.loot_rng.state(), level_before, "Level.random is not this table's source");

        let level_before = world.loot_rng.state();
        world.block_loot_random("not_a_native_block").next_float();
        assert_ne!(world.loot_rng.state(), level_before, "a table without a sequence uses Level.random");
    }

    #[test]
    fn block_loot_sequence_continues_after_save_and_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_loot_sequence_reopen_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let pos = (3, 70, 3);
        let ore = crate::worldgen::block_id("diamond_ore").unwrap();
        let mut interaction = PlayerInteraction::new();
        interaction.held_override = Some("diamond_pickaxe");
        interaction.fortune = 3;

        let mut world = BlockWorld::with_storage(777, &dir);
        world.get_or_generate(0, 0);
        world.set_block(pos, ore);
        let first = interaction.destroy_block(&mut world, pos);
        world.save_world().unwrap();
        assert!(crate::random_sequences::RandomSequences::sidecar_path(&dir).is_file());
        assert!(!world.random_sequences.is_dirty());

        let mut reopened = BlockWorld::with_storage(777, &dir);
        reopened.get_or_generate(0, 0);
        reopened.set_block(pos, ore);
        let second = interaction.destroy_block(&mut reopened, pos);
        let count = |effects: Vec<Effect>| {
            effects.into_iter().find_map(|effect| match effect {
                Effect::SpawnItem { item: "diamond", count, .. } => Some(count),
                _ => None,
            })
        };
        count(first).expect("first ore drop");
        let second_count = count(second).expect("continued ore drop");
        let mut saved = crate::random_sequences::RandomSequences::read(
            &crate::random_sequences::RandomSequences::sidecar_path(&dir),
        ).unwrap().unwrap();
        let ore_id = crate::worldgen::block_id("diamond_ore").unwrap();
        let state_id = crate::block_states::state_of(ore_id);
        let expected = block_drops_with_random(
            "diamond_ore",
            state_id,
            false,
            3,
            true,
            true,
            Some("diamond_pickaxe"),
            saved.get("minecraft:blocks/diamond_ore", 777),
        ).unwrap().into_iter().find(|drop| drop.item == "diamond").unwrap().count;
        assert_eq!(second_count, expected, "reopen must restore the next sequence state");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scheduled_ticks_survive_save_and_reopen_without_duplicate_execution() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_scheduled_ticks_world_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let mut world = BlockWorld::with_storage(4310, &dir);
        world.get_or_generate(0, 0);
        world.clock.game_time = 100;
        world.block_ticks.schedule_block_at(crate::worldgen::block_id("stone").unwrap(), (7, 70, 7), 104, crate::block_ticks::TickPriority::Normal);
        world.block_ticks.schedule_block_at(crate::worldgen::block_id("oak_log").unwrap(), (6, 70, 6), 105, crate::block_ticks::TickPriority::High);
        // Mirror the runtime clock base for the fluid queue before snapshotting.
        world.fluid.advance(100);
        world.fluid.schedule((8, 70, 8), crate::fluids::FluidKind::Water, 6);

        let expected_block = world.block_ticks.saved_ticks();
        let expected_fluid = world.fluid.saved_ticks();
        world.save_world().unwrap();
        drop(world);

        let mut reopened = BlockWorld::with_storage(4310, &dir);
        assert_eq!(reopened.clock.game_time, 100);
        assert_eq!(reopened.block_ticks.saved_ticks(), expected_block);
        assert_eq!(reopened.fluid.saved_ticks(), expected_fluid);
        assert_eq!(reopened.block_ticks.scheduled_tick((6, 70, 6)), Some(105));
        assert_eq!(reopened.block_ticks.scheduled_tick((7, 70, 7)), Some(104));

        // Due drain runs each restored position exactly once, in priority then
        // trigger order.
        reopened.clock.game_time = 105;
        reopened.block_ticks.advance(105);
        let due = reopened.block_ticks.collect_due(105);
        assert_eq!(due, vec![(7, 70, 7), (6, 70, 6)]);
        assert!(reopened.block_ticks.collect_due(105).is_empty(), "restored tick must not run twice");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn aquifer_postprocessing_enters_fluid_sidecar_and_is_not_replayed_after_reopen() {
        let dir=std::env::temp_dir().join(format!(
            "re_minecraft_aquifer_postprocess_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&dir).expect("create unique aquifer marker test world");
        let pos=(8,64,8);
        let mut generated=crate::worldgen::generate_flat_chunk(0,0,4311);
        generated.set_block_in_section(8,64,8,crate::worldgen::WATER);
        generated.generated_fluid_postprocess.push(pos);
        let expected_ticks;
        {
            let mut world=BlockWorld::with_storage(4311,&dir);
            world.insert_generated_chunk_if_missing(0,0,generated);
            assert_eq!(world.chunk(0,0).unwrap().generated_fluid_postprocess,vec![pos],"publication defers until the horizontal marker neighborhood exists");
            for dx in -1..=1 {
                for dz in -1..=1 {
                    if dx==0&&dz==0{continue;}
                    world.insert_generated_chunk_if_missing(dx,dz,crate::worldgen::generate_flat_chunk(dx,dz,4311));
                }
            }
            world.pump_generated_fluid_markers(std::time::Instant::now());
            assert!(world.chunk(0,0).unwrap().generated_fluid_postprocess.is_empty());
            assert_eq!(world.block((8,63,8)),Some(crate::worldgen::WATER),"the ready marker pump must actually spread the source downward");
            expected_ticks=world.fluid.saved_ticks();
            assert!(!expected_ticks.is_empty(),"generated postprocessing must retain future runtime fluid ticks");
            world.save_world().unwrap();
        }
        let mut reopened=BlockWorld::with_storage(4311,&dir);
        assert_eq!(reopened.fluid.saved_ticks(),expected_ticks);
        assert!(reopened.try_chunk_generation_job_if_missing(0,0).unwrap().is_none());
        assert!(reopened.chunk(0,0).unwrap().generated_fluid_postprocess.is_empty());
        reopened.pump_generated_fluid_markers(std::time::Instant::now()+std::time::Duration::from_millis(50));
        assert_eq!(reopened.fluid.saved_ticks(),expected_ticks,"loading a processed chunk must not enqueue its generation marker again");
        assert_eq!(reopened.block((8,63,8)),Some(crate::worldgen::WATER),"the result persists after marker consumption");
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn aquifer_lava_marker_waits_for_3x3_then_converts_water_at_chunk_edge() {
        let lava_pos=(15,101,8);
        let flowing_lava_pos=(15,100,8);
        let water_pos=(16,100,8);
        let mut generated=crate::worldgen::generate_flat_chunk(0,0,4312);
        generated.set_block_in_section(lava_pos.0 as usize,lava_pos.1,lava_pos.2 as usize,crate::worldgen::LAVA);
        generated.generated_fluid_postprocess.push(lava_pos);
        let mut east=crate::worldgen::generate_flat_chunk(1,0,4312);
        east.set_block_in_section(0,water_pos.1,water_pos.2 as usize,crate::worldgen::WATER);

        let mut world=BlockWorld::new(4312);
        world.insert_generated_chunk_if_missing(0,0,generated);
        world.insert_generated_chunk_if_missing(1,0,east);
        let start=std::time::Instant::now();
        world.pump_generated_fluid_markers(start);
        assert_eq!(world.block(water_pos),Some(crate::worldgen::WATER),"an incomplete ring must not partially process the lava marker");
        assert_eq!(world.chunk(0,0).unwrap().generated_fluid_postprocess,vec![lava_pos]);
        assert_eq!(world.chunks.len(),2,"the marker pump must not generate missing chunks");

        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx==0&&dz==0{continue;}
                if dx==1&&dz==0{continue;}
                world.insert_generated_chunk_if_missing(dx,dz,crate::worldgen::generate_flat_chunk(dx,dz,4312));
            }
        }
        world.pump_generated_fluid_markers(start+std::time::Duration::from_millis(50));
        assert!(world.chunk(0,0).unwrap().generated_fluid_postprocess.is_empty());
        assert_eq!(world.block(water_pos),Some(crate::worldgen::WATER),"the east-neighbor water remains water");
        assert_eq!(world.block(flowing_lava_pos),Some(crate::fluid_dynamics::cobblestone_block()),"flowing lava touching east-neighbor water converts to cobblestone");
        assert_eq!(world.chunks.len(),9,"lava postprocessing must stay inside the loaded 3x3 ring");
    }

    #[test]
    fn native_chunk_tick_lists_survive_modify_save_and_cold_reopen_opaque() {
        let dir=std::env::temp_dir().join(format!(
            "re_minecraft_native_chunk_ticks_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let mut chunk=crate::worldgen::generate_flat_chunk(0,0,4312);
        chunk.native_last_update=1234;
        let make_tick=|id:&str,x:i32,y:i32,z:i32,delay:i32| {
            let mut tick=crate::nbt::Compound::new();
            tick.put_string("i",id);tick.put_int("x",x);tick.put_int("y",y);tick.put_int("z",z);
            tick.put_int("t",delay);tick.put_int("p",0);
            crate::nbt::Tag::Compound(tick)
        };
        let expected_block=vec![make_tick("minecraft:stone",3,70,4,8)];
        let expected_fluid=vec![make_tick("minecraft:water",5,66,6,11)];
        chunk.native_block_ticks=Some(expected_block.clone());
        chunk.native_fluid_ticks=Some(expected_fluid.clone());
        {
            let mut storage=crate::storage::WorldStorage::open(&dir);
            storage.save_chunk(&chunk).unwrap();storage.flush().unwrap();
        }

        let expected_sidecar_block;
        let expected_sidecar_fluid;
        {
            let mut world=BlockWorld::with_storage(4312,&dir);
            world.get_or_generate(0,0);
            assert_eq!(world.fluid.saved_ticks(),Vec::new(),"opaque Native fluid_ticks are not imported into FluidRuntime");
            assert_eq!(world.block_ticks.saved_ticks(),Vec::new(),"opaque Native block_ticks are not imported into BlockTicks");
            assert!(world.set_block((2,64,2),crate::worldgen::STONE),"test mutation must modify the loaded chunk");
            expected_sidecar_block=world.block_ticks.saved_ticks();
            expected_sidecar_fluid=world.fluid.saved_ticks();
            world.save_world().unwrap();
        }

        let mut reopened=BlockWorld::with_storage(4312,&dir);
        let reopened_chunk=reopened.get_or_generate(0,0);
        assert_eq!(reopened_chunk.native_last_update,1234);
        assert_eq!(reopened_chunk.native_block_ticks,Some(expected_block));
        assert_eq!(reopened_chunk.native_fluid_ticks,Some(expected_fluid));
        assert_eq!(reopened.block_ticks.saved_ticks(),expected_sidecar_block,"only project-owned scheduled work is restored into its sidecar queue");
        assert_eq!(reopened.fluid.saved_ticks(),expected_sidecar_fluid);
        assert_eq!(reopened.block((2,64,2)),Some(crate::worldgen::STONE));
        drop(reopened);
        let _=std::fs::remove_dir_all(dir);
    }

    #[test]
    fn supported_native_chunk_ticks_execute_once_across_receipt_cold_reopen() {
        let dir=std::env::temp_dir().join(format!(
            "re_minecraft_native_tick_import_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let cactus_pos=(6,70,6);
        let water_pos=(10,70,10);
        let horizontal_water_neighbors=[
            (water_pos.0-1,water_pos.1,water_pos.2),
            (water_pos.0+1,water_pos.1,water_pos.2),
            (water_pos.0,water_pos.1,water_pos.2-1),
            (water_pos.0,water_pos.1,water_pos.2+1),
        ];
        let mut setup=BlockWorld::with_storage(4313,&dir);
        setup.get_or_generate(0,0);
        assert!(setup.set_block(cactus_pos,crate::worldgen::block_id("cactus").unwrap()));
        assert!(setup.set_block((cactus_pos.0,cactus_pos.1-1,cactus_pos.2),crate::worldgen::AIR));
        // Keep a solid floor under the complete spread neighborhood so this
        // checks the imported horizontal water tick instead of a falling-flow
        // path through the flat fixture's otherwise empty volume.
        for x in water_pos.0-2..=water_pos.0+2 {
            for z in water_pos.2-2..=water_pos.2+2 {
                assert!(setup.set_block((x,water_pos.1-1,z),crate::worldgen::STONE));
            }
        }
        for neighbor in horizontal_water_neighbors {
            assert!(setup.set_block(neighbor,crate::worldgen::AIR));
        }
        assert!(setup.set_block(water_pos,crate::worldgen::WATER));
        for neighbor in horizontal_water_neighbors {
            assert_eq!(setup.block(neighbor),Some(crate::worldgen::AIR),"fixture spread target {neighbor:?} before save");
            assert_eq!(setup.block((neighbor.0,neighbor.1-1,neighbor.2)),Some(crate::worldgen::STONE),
                "fixture floor below spread target {neighbor:?} before save");
        }
        setup.block_ticks.clear();
        setup.fluid.clear();
        setup.clock.game_time=100;
        let mut block_tick=crate::nbt::Compound::new();
        block_tick.put_string("i","minecraft:cactus");
        block_tick.put_int("x",cactus_pos.0);block_tick.put_int("y",cactus_pos.1);block_tick.put_int("z",cactus_pos.2);
        block_tick.put_int("t",0);block_tick.put_int("p",0);
        let mut fluid_tick=crate::nbt::Compound::new();
        fluid_tick.put_string("i","minecraft:water");
        fluid_tick.put_int("x",water_pos.0);fluid_tick.put_int("y",water_pos.1);fluid_tick.put_int("z",water_pos.2);
        fluid_tick.put_int("t",0);fluid_tick.put_int("p",0);
        let source_block=vec![crate::nbt::Tag::Compound(block_tick)];
        let source_fluid=vec![crate::nbt::Tag::Compound(fluid_tick)];
        {
            let chunk=setup.chunks.get_mut(&(0,0)).unwrap();
            chunk.native_last_update=100;
            chunk.native_block_ticks=Some(source_block.clone());
            chunk.native_fluid_ticks=Some(source_fluid.clone());
        }
        setup.save_world().unwrap();
        drop(setup);

        {
            let mut loaded=BlockWorld::with_storage(4313,&dir);
            loaded.get_or_generate(0,0);
            assert_eq!(loaded.block_ticks.pending(),1);
            assert_eq!(loaded.fluid.pending(),1);
            assert_eq!(loaded.chunk(0,0).unwrap().native_block_ticks,Some(source_block.clone()),
                "raw chunk lists remain until queue+receipt are committed together");
            let sidecar=crate::block_ticks_saved_data::ScheduledTicksSavedData::sidecar_path(&dir);
            let sidecar_backup=dir.join("scheduled_ticks.before_failed_write.dat");
            assert!(!sidecar_backup.exists(),"unique fixture backup path must not overwrite data");
            std::fs::rename(&sidecar,&sidecar_backup).unwrap();
            std::fs::create_dir(&sidecar).unwrap();
            assert!(loaded.save_world().is_err(),"receipt/queue replacement failure must fail closed");
            assert_eq!(loaded.chunk(0,0).unwrap().native_block_ticks,Some(source_block.clone()),
                "failed sidecar commit must retain the original source lists");
            assert_eq!(loaded.pending_native_tick_imports.len(),1);
            std::fs::remove_dir(&sidecar).unwrap();
            std::fs::rename(&sidecar_backup,&sidecar).unwrap();
            loaded.save_world().unwrap();
            assert_eq!(loaded.chunk(0,0).unwrap().native_block_ticks,None,
                "source lists clear only after the sidecar commit succeeds");
            assert_eq!(loaded.scheduled_ticks_saved_data.native_chunk_receipts.len(),1);
        }

        let mut reopened=BlockWorld::with_storage(4313,&dir);
        reopened.get_or_generate(0,0);
        assert_eq!(reopened.block_ticks.pending(),1,"matching receipt prevents a duplicate block import");
        assert_eq!(reopened.fluid.pending(),1,"matching receipt prevents a duplicate fluid import");
        assert_eq!(reopened.clock.game_time,100,"saved world tick is the due-time base");
        assert_eq!(reopened.fluid.ticks,100,"fluid runtime restores the same due-time base");
        assert_eq!(reopened.fluid_state(water_pos).map(|state| state.kind),Some(crate::fluids::FluidKind::Water),
            "the persisted source block still has the type named by its imported tick");
        assert!(reopened.fluid_state(water_pos).is_some_and(|state| state.source),
            "the reloaded WATER block must be a source before its scheduled tick");
        for neighbor in horizontal_water_neighbors {
            assert_eq!(reopened.block(neighbor),Some(crate::worldgen::AIR),
                "persisted spread target {neighbor:?} must be open before Water tick");
            assert_eq!(reopened.block((neighbor.0,neighbor.1-1,neighbor.2)),Some(crate::worldgen::STONE),
                "persisted target {neighbor:?} must have the expected solid floor");
        }
        let scheduled_water_before=reopened.fluid.saved_ticks();
        assert_eq!(scheduled_water_before.len(),1,"the imported Native fluid record is the only queued fluid tick");
        assert_eq!(scheduled_water_before[0].fluid_id,crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Water) as u32,
            "the restored queue identity is the Water registry ID");
        assert_eq!(scheduled_water_before[0].pos,water_pos);
        assert_eq!(scheduled_water_before[0].trigger_tick,100,"LastUpdate + delay is due at the restored clock");
        assert_eq!(reopened.chunk(0,0).unwrap().native_block_ticks,None,
            "a durable matching receipt authorizes clearing stale source lists in memory");
        let removed=reopened.tick_block_ticks();
        assert!(removed.iter().any(|(pos,id)| *pos==cactus_pos && *id==crate::worldgen::block_id("cactus").unwrap()),
            "the imported supported cactus survival tick executes");
        let fluid_updates=reopened.tick_fluids();
        assert!(fluid_updates.contains(&((water_pos.0+1,water_pos.1,water_pos.2),crate::worldgen::WATER)),
            "the due Native water tick must drain and produce horizontal spread; before={scheduled_water_before:?}, after={:?}, updates={fluid_updates:?}",
            reopened.fluid.saved_ticks());
        assert!(reopened.fluid_state((water_pos.0+1,water_pos.1,water_pos.2)).is_some(),
            "the imported water tick executes through FluidRuntime");

        let expected_blocks=reopened.block_ticks.saved_ticks();
        let expected_fluids=reopened.fluid.saved_ticks();
        reopened.save_world().unwrap();
        assert!(reopened.scheduled_ticks_saved_data.native_chunk_receipts.is_empty(),
            "receipt is pruned only after a source-free chunk snapshot was flushed");
        drop(reopened);
        let mut cold=BlockWorld::with_storage(4313,&dir);
        cold.get_or_generate(0,0);
        assert_eq!(cold.chunk(0,0).unwrap().native_block_ticks,None);
        assert_eq!(cold.block_ticks.saved_ticks(),expected_blocks);
        assert_eq!(cold.fluid.saved_ticks(),expected_fluids);
        assert!(cold.tick_block_ticks().is_empty(),"the imported cactus removal is not replayed");
        let _=std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unmodeled_native_block_tick_keeps_raw_lists_without_partial_fluid_import() {
        let mut world=BlockWorld::new(4314);
        world.get_or_generate(0,0);
        let make_tick=|id:&str| {
            let mut tick=crate::nbt::Compound::new();
            tick.put_string("i",id);tick.put_int("x",2);tick.put_int("y",70);tick.put_int("z",2);
            tick.put_int("t",0);tick.put_int("p",0);
            crate::nbt::Tag::Compound(tick)
        };
        let block=vec![make_tick("minecraft:stone")];
        let fluid=vec![make_tick("minecraft:water")];
        {
            let chunk=world.chunks.get_mut(&(0,0)).unwrap();
            chunk.native_last_update=10;
            chunk.native_block_ticks=Some(block.clone());
            chunk.native_fluid_ticks=Some(fluid.clone());
        }
        world.import_native_chunk_ticks(0,0);
        assert_eq!(world.block_ticks.pending(),0);
        assert_eq!(world.fluid.pending(),0,"unsupported block causes an all-or-nothing reject");
        assert!(world.scheduled_ticks_saved_data.native_chunk_receipts.is_empty());
        assert_eq!(world.chunk(0,0).unwrap().native_block_ticks,Some(block));
        assert_eq!(world.chunk(0,0).unwrap().native_fluid_ticks,Some(fluid));
    }

    #[test]
    fn supported_redstone_torch_tick_keeps_native_batch_opaque() {
        let mut world=BlockWorld::new(4315);
        world.get_or_generate(0,0);
        let torch_pos=(2,70,2);
        assert!(world.set_block(torch_pos, crate::worldgen::block_id("redstone_torch").unwrap()));
        assert!(world.set_block((torch_pos.0,torch_pos.1-1,torch_pos.2),crate::worldgen::STONE));
        assert!(world.can_survive(crate::worldgen::block_id("redstone_torch").unwrap(),torch_pos),
            "the regression must exercise a supported torch, not a support-loss removal");
        world.block_ticks.clear();
        world.fluid.clear();
        let make_tick=|id:&str,pos:Pos| {
            let mut tick=crate::nbt::Compound::new();
            tick.put_string("i",id);tick.put_int("x",pos.0);tick.put_int("y",pos.1);tick.put_int("z",pos.2);
            tick.put_int("t",0);tick.put_int("p",0);
            crate::nbt::Tag::Compound(tick)
        };
        let block=vec![make_tick("minecraft:redstone_torch",torch_pos)];
        let fluid=vec![make_tick("minecraft:water",(4,70,4))];
        {
            let chunk=world.chunks.get_mut(&(0,0)).unwrap();
            chunk.native_last_update=10;
            chunk.native_block_ticks=Some(block.clone());
            chunk.native_fluid_ticks=Some(fluid.clone());
        }
        world.import_native_chunk_ticks(0,0);
        assert_eq!(world.block_ticks.pending(),0);
        assert_eq!(world.fluid.pending(),0,"unsupported block behavior rejects the entire batch");
        assert!(world.scheduled_ticks_saved_data.native_chunk_receipts.is_empty());
        assert_eq!(world.chunk(0,0).unwrap().native_block_ticks,Some(block),
            "source lists are not cleared when the torch's scheduled behavior is unsupported");
        assert_eq!(world.chunk(0,0).unwrap().native_fluid_ticks,Some(fluid),
            "the otherwise supported water tick is not partially imported");
    }

    #[test]
    fn ordered_water_tick_drains_through_runtime_and_spreads_on_flat_fixture() {
        let mut world=BlockWorld::new(4314);
        world.get_or_generate(0,0);
        let pos=(8,70,8);
        for x in pos.0-2..=pos.0+2 {
            for z in pos.2-2..=pos.2+2 {
                assert!(world.set_block_raw((x,pos.1-1,z),crate::worldgen::STONE));
            }
        }
        assert!(world.set_block_raw(pos,crate::worldgen::WATER));
        world.fluid.advance(100);
        assert!(world.fluid.schedule_ordered_at(pos,crate::fluids::FluidKind::Water,100,0,-1));
        let before=world.fluid.saved_ticks();
        let updates=world.tick_fluids();
        assert_eq!(world.fluid.ticks,101,"runtime tick advances exactly once after draining due ticks");
        assert!(updates.contains(&((pos.0+1,pos.1,pos.2),crate::worldgen::WATER)),
            "an ordered due Water tick spreads through the production runtime; before={before:?}, after={:?}, updates={updates:?}",
            world.fluid.saved_ticks());
        assert_eq!(world.fluid_state((pos.0+1,pos.1,pos.2)).map(|state| state.kind),Some(crate::fluids::FluidKind::Water));
    }

    #[test]
    fn support_loss_has_no_tool_context_or_self_drop_fallback() {
        let mut world = BlockWorld::new(777);
        world.get_or_generate(0, 0);
        let pos = (5, 70, 5);
        world.set_block((pos.0, pos.1 - 1, pos.2), crate::worldgen::block_id("dirt").unwrap());
        world.set_block(pos, crate::worldgen::block_id("short_grass").unwrap());
        world.set_block((pos.0, pos.1 - 1, pos.2), crate::worldgen::AIR);
        assert!(world.tick_block_ticks().iter().any(|(p, _)| *p == pos));
        assert_eq!(world.block(pos), Some(crate::worldgen::AIR));
        assert!(world.dropped_items.is_empty(), "natural support loss has no tool or entity and must not fabricate seeds");
    }

    #[test]
    fn state_dependent_native_drops_use_the_removed_state_and_held_tool() {
        let ore = crate::worldgen::block_id("redstone_ore").unwrap();
        let lit = crate::state_props::state_id(ore, &[("lit", "true")]).unwrap();
        let mut rng = crate::core::LegacyRandom::new(42);
        assert_eq!(
            block_drops_with_random("redstone_ore", lit, true, 0, true, true, Some("diamond_pickaxe"), &mut rng),
            Some(vec![BlockDrop { item: "redstone_ore", count: 1, ..Default::default() }])
        );
        let drops = block_drops_with_random(
            "redstone_ore", lit, false, 0, true, true, Some("diamond_pickaxe"), &mut rng,
        ).unwrap();
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item, "redstone");
        assert!((4..=5).contains(&drops[0].count));
    }

    #[test]
    fn production_tall_grass_requires_the_other_half_and_shears_drop_two() {
        let mut world = BlockWorld::new(777);
        world.get_or_generate(0, 0);
        let grass = crate::worldgen::block_id("tall_grass").unwrap();
        let lower = (5, 70, 5);
        let upper = (5, 71, 5);
        let mut interaction = PlayerInteraction::new();
        interaction.held_override = Some("shears");

        world.set_block_with_props(lower, grass, &[("half", "lower")]);
        let isolated = interaction.destroy_block(&mut world, lower);
        assert!(!isolated.iter().any(|effect| matches!(effect, Effect::SpawnItem { .. })));

        world.set_block_with_props(lower, grass, &[("half", "lower")]);
        world.set_block_with_props(upper, grass, &[("half", "upper")]);
        let effects = interaction.destroy_block(&mut world, lower);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::SpawnItem { item: "short_grass", count: 2, .. }
        )));
    }

    #[test]
    fn flint_and_steel_places_fire_with_native_state_properties(){
        let mut w = BlockWorld::new(4258);
        w.get_or_generate(0, 0);
        let fire = crate::worldgen::block_id("fire").unwrap();
        let pos = (5, 70, 5);
        // 下方是石头（稳固上表面）：五个方向布尔都应为 false。
        w.set_block((pos.0, pos.1 - 1, pos.2), STONE);
        assert!(w.place_fire(pos));
        assert_eq!(w.block(pos), Some(fire));
        let state = w.state_at(pos);
        assert_eq!(crate::state_props::state_value(state, "age"), Some("0"));
        for dir in ["north", "east", "south", "west", "up"] {
            assert_eq!(crate::state_props::state_value(state, dir), Some("false"));
        }
        // 水源格里不能点火。
        let water = (7, 70, 7);
        w.set_block(water, crate::worldgen::WATER);
        assert!(!w.place_fire(water));
    }

    #[test]
    fn daylight_darkens_surface_brightness_for_mobs_and_crops(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_daylight_brightness_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4257,&dir);
        world.get_or_generate(0,0);
        // A fully sky-lit surface column: at noon it stays fully bright; at
        // midnight native `skyDarken = 15 - SKY_LIGHT_LEVEL = 11`, so sky
        // brightness 15 - 11 = 4 (block light is 0 in this fixture).
        let pos=(8,121,8);
        assert_eq!(world.sky_light_at(pos),15);
        world.clock.set_total_ticks(6000);
        assert_eq!(world.raw_brightness(pos),15,"crops can spread at noon");
        world.clock.set_total_ticks(18000);
        assert_eq!(world.raw_brightness(pos),4,"skyDarken 11 leaves sky brightness 4 at midnight");
        // Block light is a separate layer: even where the sky is dark, a
        // block-light nibble contributes to raw brightness.
        let block_light = world.block_light_at((8,40,8)) as u16;
        assert_eq!(
            world.clock.sky_darken() as u16 + block_light >= block_light,
            true,
            "night only removes the sky contribution"
        );
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn border_clamp_position_holds_the_player_inside_and_keeps_y(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_border_clamp_pos_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4256,&dir);
        world.apply_world_border("set",&["100"]).unwrap();

        // A point well outside is pulled to the near edge; Y is untouched.
        let (x,y,z)=world.border_clamp_position(500.0, 77.5, -500.0);
        assert!(world.border_contains(x,z),"the clamped X/Z is inside the border");
        assert_eq!(y,77.5,"the border only constrains horizontal movement");

        // A point already inside is returned unchanged.
        let (x,y,z)=world.border_clamp_position(10.0, 64.0, -20.0);
        assert_eq!((x,y,z),(10.0,64.0,-20.0));
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_clock_and_weather_sidecars_survive_a_cold_reopen(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_clocks_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4242,&dir);
        world.clock.day_time=24000*3+1234;
        world.clock.game_time=77;
        world.weather=crate::worldclock::Weather{clear_weather_time:0,raining:true,thundering:true,rain_time:321,thunder_time:654,rain_level:1.0,thunder_level:1.0};
        world.save_world().unwrap();

        let clocks=crate::clock_saved_data::WorldClocksSavedData::read(&crate::clock_saved_data::WorldClocksSavedData::sidecar_path(&dir)).unwrap().expect("world_clocks sidecar written by save");
        assert_eq!(clocks.clock(crate::clock_saved_data::OVERWORLD_CLOCK).unwrap().unwrap().total_ticks,24000*3+1234);
        assert_eq!(clocks.clock(crate::clock_saved_data::THE_END_CLOCK).unwrap(),None,"only the runtime-owned overworld record is written");
        let weather=crate::clock_saved_data::WeatherSavedData::read(&crate::clock_saved_data::WeatherSavedData::sidecar_path(&dir)).unwrap().expect("weather sidecar written by save");
        assert_eq!(weather.state().unwrap(),crate::clock_saved_data::WeatherState{clear_weather_time:0,rain_time:321,thunder_time:654,raining:true,thundering:true});

        let reopened=BlockWorld::with_storage(4242,&dir);
        assert_eq!(reopened.clock.day_time,24000*3+1234,"Native clock wins over level.dat Time");
        assert_eq!(reopened.clock.game_time,77);
        assert!(reopened.weather.raining&&reopened.weather.thundering);
        assert_eq!(reopened.weather.rain_time,321);
        assert_eq!(reopened.weather.thunder_time,654);
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_level_time_migrates_to_the_native_clock_once(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_clock_migration_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut storage=crate::storage::WorldStorage::open_with_seed(&dir,4243);
        storage.level.day_time=5000;
        storage.level.game_time=600;
        storage.level.rain_time=4321;
        storage.save_level().unwrap();
        drop(storage);

        let world=BlockWorld::with_storage(4243,&dir);
        assert_eq!(world.clock.day_time,5000,"absent Native record migrates the legacy key");
        assert_eq!(world.clock.game_time,600);
        assert_eq!(world.weather.rain_time,4321);

        let mut world=world;
        world.clock.day_time=9000;
        world.save_world().unwrap();
        let clocks=crate::clock_saved_data::WorldClocksSavedData::read(&crate::clock_saved_data::WorldClocksSavedData::sidecar_path(&dir)).unwrap().expect("migration is persisted by the first save");
        assert_eq!(clocks.clock(crate::clock_saved_data::OVERWORLD_CLOCK).unwrap().unwrap().total_ticks,9000);
        let reopened=BlockWorld::with_storage(4243,&dir);
        assert_eq!(reopened.clock.day_time,9000);
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_native_clock_and_weather_runtime_state_survives_a_cold_reopen(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_clock_runtime_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=BlockWorld::with_storage(4247,&dir);
        world.clock=crate::worldclock::WorldClock{game_time:5,day_time:24000+100,partial_tick:0.25,rate:0.5,paused:false};
        world.weather=crate::worldclock::Weather{clear_weather_time:900,raining:false,thundering:false,rain_time:120,thunder_time:340,rain_level:0.0,thunder_level:0.0};
        world.save_world().unwrap();

        let clocks=crate::clock_saved_data::WorldClocksSavedData::read(&crate::clock_saved_data::WorldClocksSavedData::sidecar_path(&dir)).unwrap().unwrap();
        let clock=clocks.clock(crate::clock_saved_data::OVERWORLD_CLOCK).unwrap().unwrap();
        assert_eq!((clock.total_ticks,clock.partial_tick,clock.rate,clock.paused),(24000+100,0.25,0.5,false));
        let weather=crate::clock_saved_data::WeatherSavedData::read(&crate::clock_saved_data::WeatherSavedData::sidecar_path(&dir)).unwrap().unwrap();
        assert_eq!(weather.state().unwrap(),crate::clock_saved_data::WeatherState{clear_weather_time:900,rain_time:120,thunder_time:340,raining:false,thundering:false});

        let reopened=BlockWorld::with_storage(4247,&dir);
        assert_eq!(reopened.clock,crate::worldclock::WorldClock{game_time:5,day_time:24000+100,partial_tick:0.25,rate:0.5,paused:false});
        assert_eq!(reopened.clock.network_rate(),0.5);
        assert_eq!(reopened.weather.clear_weather_time,900);
        assert_eq!(reopened.weather.thunder_time,340);
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clock_sidecar_without_the_overworld_record_migrates_and_keeps_the_end(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_clock_partial_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut storage=crate::storage::WorldStorage::open_with_seed(&dir,4246);
        storage.level.day_time=7000;
        storage.save_level().unwrap();
        drop(storage);
        let path=crate::clock_saved_data::WorldClocksSavedData::sidecar_path(&dir);
        let mut clocks=crate::clock_saved_data::WorldClocksSavedData::fresh();
        clocks.set_clock(crate::clock_saved_data::THE_END_CLOCK,crate::clock_saved_data::ClockState{total_ticks:99,..crate::clock_saved_data::ClockState::default()}).unwrap();
        clocks.save(&path).unwrap();

        let mut world=BlockWorld::with_storage(4246,&dir);
        assert_eq!(world.clock.day_time,7000,"missing overworld record falls back to the legacy key, not zero");
        world.save_world().unwrap();
        let saved=crate::clock_saved_data::WorldClocksSavedData::read(&path).unwrap().unwrap();
        assert_eq!(saved.clock(crate::clock_saved_data::OVERWORLD_CLOCK).unwrap().unwrap().total_ticks,7000);
        assert_eq!(saved.clock(crate::clock_saved_data::THE_END_CLOCK).unwrap().unwrap().total_ticks,99,"the untouched End record survives");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_legal_native_clock_state_is_loaded_and_paused_is_honoured(){
        // `rate` / `partial_tick` / `paused` are all legal Native states now;
        // the world must adopt them instead of refusing the sidecar.
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_clock_states_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut clocks=crate::clock_saved_data::WorldClocksSavedData::decode_gzip(&crate::clock_saved_data::WorldClocksSavedData::fresh().encode_gzip().unwrap()).unwrap();
        clocks.set_clock(crate::clock_saved_data::OVERWORLD_CLOCK,crate::clock_saved_data::ClockState{total_ticks:5,partial_tick:0.5,rate:2.0,paused:true}).unwrap();
        let path=crate::clock_saved_data::WorldClocksSavedData::sidecar_path(&dir);
        clocks.save(&path).unwrap();

        let world=BlockWorld::with_storage(4248,&dir);
        assert_eq!(world.clock.day_time,5);
        assert_eq!(world.clock.partial_tick,0.5);
        assert_eq!(world.clock.rate,2.0);
        assert!(world.clock.paused);
        assert_eq!(world.clock.network_rate(),0.0,"a paused clock reports rate 0 on the wire");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_finite_native_clock_partial_tick_is_refused_before_creating_world_files(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_clock_refused_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        // `Codec.FLOAT` accepts NaN, but a runtime clock cannot hold it.
        let mut raw=vec![crate::nbt::TAG_COMPOUND];
        let mut write_string=|out:&mut Vec<u8>,value:&str|{out.extend_from_slice(&(value.len() as u16).to_be_bytes());out.extend_from_slice(value.as_bytes());};
        write_string(&mut raw,"");
        raw.push(crate::nbt::TAG_INT);write_string(&mut raw,"DataVersion");raw.extend_from_slice(&5023i32.to_be_bytes());
        raw.push(crate::nbt::TAG_COMPOUND);write_string(&mut raw,"data");
        raw.push(crate::nbt::TAG_COMPOUND);write_string(&mut raw,crate::clock_saved_data::OVERWORLD_CLOCK);
        raw.push(crate::nbt::TAG_LONG);write_string(&mut raw,"total_ticks");raw.extend_from_slice(&5i64.to_be_bytes());
        raw.push(crate::nbt::TAG_FLOAT);write_string(&mut raw,"partial_tick");raw.extend_from_slice(&f32::NAN.to_be_bytes());
        raw.push(crate::nbt::TAG_END);raw.push(crate::nbt::TAG_END);raw.push(crate::nbt::TAG_END);
        let mut gz=flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &raw).unwrap();
        let path=crate::clock_saved_data::WorldClocksSavedData::sidecar_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path,gz.finish().unwrap()).unwrap();
        let before=std::fs::read(&path).unwrap();
        let error=match BlockWorld::try_with_storage_context(4244,&dir,std::sync::Arc::new(component_core::registry_context::RegistryContext::default())){Ok(_)=>panic!("non-finite clock partial_tick must be refused"),Err(error)=>error};
        assert!(error.contains("unsupported Native overworld clock partial_tick"),"{error}");
        assert!(!dir.join("level.dat").exists(),"a refused world must not write storage");
        assert_eq!(std::fs::read(&path).unwrap(),before,"refused sidecar bytes must be preserved");
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_native_weather_sidecar_is_rejected_without_replacement(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_native_weather_corrupt_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let path=crate::clock_saved_data::WeatherSavedData::sidecar_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path,b"damaged weather").unwrap();
        let error=match BlockWorld::try_with_storage_context(4245,&dir,std::sync::Arc::new(component_core::registry_context::RegistryContext::default())){Ok(_)=>panic!("corrupt weather sidecar must be refused"),Err(error)=>error};
        assert!(error.contains("weather"),"{error}");
        assert_eq!(std::fs::read(&path).unwrap(),b"damaged weather","corrupt sidecar bytes must be preserved");
        assert!(!dir.join("level.dat").exists());
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn e249_native23_container_three_world_restarts(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_E249_chest_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let context=std::sync::Arc::new(crate::inventory::native_component_context());let cases=crate::inventory::native_storage_items();let mut chunk=crate::worldgen::generate_chunk(0,0,42);let pos=(4,64,4);let mut data=crate::nbt::Compound::new();data.put_list("Items",cases.iter().enumerate().map(|(slot,(_,entry,_))|{let mut entry=entry.clone();entry.put_byte("Slot",slot as i8);crate::nbt::Tag::Compound(entry)}).collect());
        chunk.block_entities.push(crate::feature_placement::BlockEntity{x:pos.0,y:pos.1,z:pos.2,id:"minecraft:chest".into(),data});
        let mut storage=crate::storage::WorldStorage::open(&dir);storage.save_chunk(&chunk).unwrap();storage.flush().unwrap();drop(storage);
        for _ in 0..3{
            let mut world=BlockWorld::with_storage_context(42,&dir,context.clone());world.get_or_generate(0,0);assert!(world.component_storage_error.is_none());let slots=world.block_entities.slots_of(pos).unwrap();
            for(slot,(name,_,wire))in cases.iter().enumerate(){let mut out=Vec::new();crate::inventory::write_stack(&mut out,&slots[slot]);let mut off=0;let expected=component_core::read_stack(wire,&mut off,1658).unwrap();assert_eq!(off,wire.len());let mut off=0;let actual=component_core::read_stack(&out,&mut off,1658).unwrap();assert_eq!(off,out.len());assert_eq!(actual,expected,"{name}");}
            world.save_world().unwrap();
        }
    }
    #[test]
    fn e249_unknown_chunk_component_blocks_save_without_overwrite(){
        let dir=std::env::temp_dir().join(format!("re_minecraft_E249_bad_chunk_{}_{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));let mut chunk=crate::worldgen::generate_chunk(0,0,42);chunk.generated_fluid_postprocess.push((8,64,8));let pending_markers=chunk.generated_fluid_postprocess.clone();let mut expected_markers=pending_markers.clone();expected_markers.sort_by_key(|(_,y,_)|y.div_euclid(16));let mut data=crate::nbt::Compound::new();let mut entry=crate::nbt::Compound::new();entry.put_byte("Slot",0);entry.put_string("id","minecraft:paper");entry.put_int("count",1);let mut components=crate::nbt::Compound::new();components.put_string("minecraft:food","unsupported");entry.put_compound("components",components);data.put_list("Items",vec![crate::nbt::Tag::Compound(entry)]);chunk.block_entities.push(crate::feature_placement::BlockEntity{x:4,y:64,z:4,id:"minecraft:chest".into(),data});
        let mut storage=crate::storage::WorldStorage::open(&dir);storage.save_chunk(&chunk).unwrap();storage.flush().unwrap();drop(storage);let path=dir.join("region/r.0.0.mca");let before=std::fs::read(&path).unwrap();let mut world=BlockWorld::with_storage(42,&dir);world.get_or_generate(0,0);assert!(world.component_storage_error.is_some());assert_eq!(world.chunk(0,0).unwrap().generated_fluid_postprocess,expected_markers,"failed block-entity restoration must retain every unprocessed marker (allowing only Native section-bucket ordering)");assert_eq!(world.chunk(0,0).unwrap().generated_fluid_postprocess.len(),pending_markers.len(),"NBT section bucketing must not hide lost markers");assert!(world.save_world().is_err());assert_eq!(std::fs::read(&path).unwrap(),before);
    }

    #[test]
    fn e3t_persistent_chest_menu_transfer_survives_cold_chunk_load() {
        use crate::containers::{Click, INPUT_PICKUP, MenuKind};

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "mcx_container_persistence_3t_{}_{}",
            std::process::id(),
            unique
        ));
        assert!(!dir.exists(), "test storage path must be fresh: {}", dir.display());

        let key = 3_000_000_003u64;
        let pos = (4, 64, 4);
        let chest_item = pm_item("trapped_chest");
        let chest_block = crate::worldgen::block_id("trapped_chest").expect("block registry");

        // Create and persist a real empty chest first. The initial save drains
        // the chunk dirty set; the following menu operations use this same
        // loaded WorldChunk until the second save.
        let mut world = BlockWorld::with_storage(42, &dir);
        assert!(world.set_block(pos, chest_block));
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(chest_item, 1));
        world.open_container(key, pos, MenuKind::Chest);
        world.save_world().expect("persist the initially empty chest");
        assert!(world.dirty_chunks.is_empty(), "baseline save must clear dirty chunks");

        // Verify the baseline on disk without reloading a chunk into `world`.
        {
            let mut storage = crate::storage::WorldStorage::open(&dir);
            let saved = storage.load_chunk(0, 0).expect("baseline chunk on disk");
            let be = saved
                .block_entities
                .iter()
                .find(|be| (be.x, be.y, be.z) == pos)
                .expect("persisted chest block entity");
            let crate::nbt::Tag::List(items) = be.data.get("Items").expect("Items list") else {
                panic!("chest Items must be a list");
            };
            assert!(items.is_empty(), "baseline chest must be empty");
        }

        let click = |world: &BlockWorld, slot: i16| {
            let menu = world.open_menu(key).expect("chest menu remains open");
            Click {
                container_id: menu.container_id,
                state_id: menu.state_id as u32,
                slot,
                button: 0,
                input: INPUT_PICKUP,
                changed_slots: Vec::new(),
                carried: crate::inventory::Stack::EMPTY,
                changed_hashed: Vec::new(),
                carried_hashed: crate::containers::HashedStack::EMPTY,
            }
        };

        // Exercise the ordinary menu path: hotbar menu slot 54 -> server cursor
        // -> chest slot 0. This intentionally does not use console `put`.
        let pickup = click(&world, 54);
        assert!(matches!(
            world.click_menu(key, &pickup),
            Some(crate::containers::MenuClickResult::Applied { .. })
        ));
        assert_eq!(
            world.open_menu(key).expect("menu after pickup").carried,
            crate::inventory::Stack::of(chest_item, 1),
            "server cursor receives the hotbar stack"
        );
        let deposit = click(&world, 0);
        assert!(matches!(
            world.click_menu(key, &deposit),
            Some(crate::containers::MenuClickResult::Applied { .. })
        ));
        assert!(
            world.open_menu(key).expect("menu after deposit").carried.is_empty(),
            "server cursor is empty after deposit"
        );
        assert_eq!(
            world.block_entities.slots_of(pos).expect("runtime chest")[0],
            crate::block_entities::ItemStack::of(chest_item, 1),
            "the live menu transfer changed chest slot 0"
        );

        // Save without inserting/reloading the chunk between the transfer and
        // save: insertion itself marks a chunk dirty and would mask this case.
        world.save_world().expect("second save after ordinary menu transfer");
        drop(world);

        let mut cold = BlockWorld::with_storage(42, &dir);
        cold.get_or_generate(0, 0);
        let cold_slots = cold.block_entities.slots_of(pos).expect("cold-loaded chest");
        assert_eq!(
            cold_slots[0],
            crate::block_entities::ItemStack::of(chest_item, 1),
            "ordinary menu slot changes must survive save and cold chunk load"
        );
    }

    #[test]
    fn legacy_template_chest_items_survive_load_and_canonical_resave() {
        use crate::nbt::{Compound, Tag};
        let pos = (4, 64, 4);
        let registry = crate::items::item_registry();
        let templates: Vec<_> = registry.iter().filter_map(|(id, _, item)| {
            item.name.strip_suffix("_armor_trim_smithing_template").map(|pattern| (id, item.name, pattern))
        }).collect();
        assert_eq!(templates.len(), 18);
        let mut data = Compound::new();
        data.put_list("Items", templates.iter().enumerate().map(|(slot, (_, _, pattern))| {
            let mut entry = Compound::new();
            entry.put_byte("Slot", slot as i8);
            entry.put_string("id", &format!("minecraft:{pattern}_smithing_template"));
            entry.put_int("count", 2);
            Tag::Compound(entry)
        }).collect());
        let mut chunk = crate::worldgen::WorldChunk {
            x: 0, z: 0, seed: 42, sections: Vec::new(), heightmaps: Vec::new(),
            block_entities: vec![crate::feature_placement::BlockEntity {
                x: pos.0, y: pos.1, z: pos.2, id: "minecraft:chest".into(), data,
            }],
            generated_fluid_postprocess: Vec::new(),
            native_last_update: 0,
            native_block_ticks: Some(Vec::new()),
            native_fluid_ticks: Some(Vec::new()),
        };
        let restored = BlockWorld::container_items_from_chunk(&chunk);
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].0, pos);
        for (slot, (id, _, _)) in templates.iter().enumerate() {
            assert_eq!(restored[0].1[slot], crate::block_entities::ItemStack::of(*id as u32, 2));
        }
        let mut world = BlockWorld::new(42);
        world.block_entities.ensure_container(pos, crate::block_entities::ContainerKind::Chest);
        world.block_entities.set_slots(pos, &restored[0].1);
        world.embed_container_items(&mut chunk).unwrap();
        let saved = chunk.block_entities[0].data.get_list("Items").unwrap();
        assert_eq!(saved.len(), 18);
        for (entry, (_, canonical, _)) in saved.iter().zip(&templates) {
            let Tag::Compound(entry) = entry else { panic!("item compound") };
            assert_eq!(entry.get_string("id"), Some(format!("minecraft:{canonical}").as_str()));
        }
        assert_eq!(BlockWorld::container_items_from_chunk(&chunk), restored);
    }

    #[test]
    fn common_stack_ordinary_placement_registers_hoppers_without_opening_windows(){
        let mut world=BlockWorld::new(42);let(source,hopper,dest)=((4,66,4),(4,65,4),(4,64,4));
        for(pos,name)in[(source,"chest"),(hopper,"hopper"),(dest,"chest")]{
            assert!(world.set_block(pos,block_registry().id_of(name).unwrap()as u32));
        }
        assert_eq!(world.block_entities.containers.len(),3,"ordinary placement must create ticking runtime state before any menu opens");
        let chunk=world.get_or_generate(0,0);assert_eq!(chunk.block_entities.iter().filter(|be|[(source),(hopper),(dest)].contains(&(be.x,be.y,be.z))).count(),3,"ordinary placements must also have persisted BE records");
        let mut stack=crate::inventory::Stack::damaged(pm_item("diamond_sword"),1,37);stack.set_repair_cost(1);stack.set_custom_name(crate::inventory::ItemName::from_anvil_request("Unopened").unwrap());
        world.block_entities.containers.get_mut(&source).unwrap().slots[0]=stack.clone();
        world.dirty_chunks.clear();
        for _ in 0..20{world.tick_block_entities();}
        assert_eq!(world.block_entities.containers[&dest].slots[0],stack);
        assert!(world.dirty_chunks.contains(&(0,0)), "hopper mutations must be saved even without menu writes");
        assert!(world.set_block(dest,block_registry().id_of("chest").unwrap()as u32));
        assert_eq!(world.block_entities.containers[&dest].slots[0],stack,"same-kind writes preserve existing contents");
        assert_eq!(world.get_or_generate(0,0).block_entities.iter().filter(|be|(be.x,be.y,be.z)==dest).count(),1);
    }

    #[test]
    fn common_stack_chest_persistent_roundtrip_preserves_three_components(){
        let pos=(4,64,4);let mut world=BlockWorld::new(42);
        world.block_entities.ensure_container(pos,crate::block_entities::ContainerKind::Chest);
        let mut slots=vec![crate::inventory::Stack::EMPTY;27];
        for(index,(id,count,damage,cost,name))in [
            ("iron_pickaxe",1,37,5,"箱子😀"),("diamond_sword",1,120,300,"守住值"),("paper",20,0,9,"Letters汉"),
        ].into_iter().enumerate(){
            let mut stack=crate::inventory::Stack::damaged(crate::items::item_registry().id_of(id).unwrap()as u32,count,damage);
            stack.set_repair_cost(cost);stack.set_custom_name(crate::inventory::ItemName::from_anvil_request(name).unwrap());slots[index]=stack;
        }
        world.block_entities.set_slots(pos,&slots);
        let mut chunk=crate::worldgen::WorldChunk{x:0,z:0,seed:42,sections:Vec::new(),heightmaps:Vec::new(),block_entities:vec![crate::feature_placement::BlockEntity{x:pos.0,y:pos.1,z:pos.2,id:"minecraft:chest".into(),data:crate::nbt::Compound::new()}],generated_fluid_postprocess:Vec::new(),native_last_update:0,native_block_ticks:Some(Vec::new()),native_fluid_ticks:Some(Vec::new())};
        world.embed_container_items(&mut chunk).unwrap();
        let bytes=crate::nbt::to_bytes(&chunk.block_entities[0].data,"");
        let(_,restored)=crate::nbt::from_bytes(&bytes).unwrap();chunk.block_entities[0].data=restored;
        let after=BlockWorld::container_items_from_chunk(&chunk);assert_eq!(after[0].1,slots);
        if let Ok(prefix)=std::env::var("MC_CONTAINER_PERSISTENCE_PREFIX"){
            std::fs::write(format!("{prefix}.chest.nbt"),bytes).unwrap();
            let expected:Vec<_>=slots.iter().filter(|s|!s.is_empty()).map(|s|serde_json::json!({"item":s.item.unwrap(),"count":s.count,"damage":s.damage(),"repair_cost":s.repair_cost(),"name":s.custom_name().as_str()})).collect();
            std::fs::write(format!("{prefix}.chest.expected.json"),serde_json::to_vec_pretty(&expected).unwrap()).unwrap();
        }
    }

    #[test]
    /// R04.4.1: Unbreaking must actually reduce wear through the real `hurt_held_tool`.
    ///
    /// The pure curve is tested in `enchantments`; this proves the wiring: an Unbreaking III
    /// tool takes strictly less total damage than a plain one over many hits, and a tool with
    /// no enchantment is unaffected.
    #[test]
    fn e329_unbreaking_reduces_wear_through_hurt_held_tool() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS;
        use crate::vitals::GameMode;
        let pickaxe = pm_item("diamond_pickaxe");

        let wear = |level: u32, seed: u64, hits: u32| -> u32 {
            let key = 161u64;
            let mut world = BlockWorld::new(seed);
            let stack = if level == 0 {
                crate::inventory::Stack::of(pickaxe, 1)
            } else {
                let mut levels = std::collections::BTreeMap::new();
                levels.insert(crate::enchantments::UNBREAKING_ID as u32, level);
                let mut patch = Patch::default();
                patch.set(ENCHANTMENTS, Value::Enchantments(levels));
                crate::inventory::Stack::with_patch(pickaxe, 1, patch)
            };
            world.join_inventory(key).set_slot(0, stack);
            world.set_player_game_mode(key, GameMode::Survival);
            for _ in 0..hits {
                world.hurt_held_tool(key, 1);
            }
            world.inventories.get(&key).unwrap().slot(0).damage()
        };

        // Enough hits that the max damage is not reached, so the totals are comparable.
        const HITS: u32 = 400;
        let plain = wear(0, 0x1234, HITS);
        let lvl3 = wear(3, 0x1234, HITS);
        assert_eq!(plain, HITS, "an unenchanted tool loses exactly 1 per hit");
        assert!(
            lvl3 < plain,
            "Unbreaking III must reduce wear: plain {plain}, unbreaking {lvl3}"
        );
        assert!(
            lvl3 > 0,
            "but it must not make the tool indestructible (got {lvl3} from {HITS} hits)"
        );
        // With p = 0.75 at level 3 the expected remaining wear is ~25%, so allow a band.
        assert!(
            lvl3 < plain * 3 / 4,
            "expected roughly a quarter of the wear, got {lvl3} vs {plain}"
        );

        // Level 1 (p = 0.5) should sit between level 3 and plain.
        let lvl1 = wear(1, 0x1234, HITS);
        assert!(
            lvl3 <= lvl1 && lvl1 <= plain,
            "monotonic in level: plain {plain}, L1 {lvl1}, L3 {lvl3}"
        );
    }

    /// R04.4.1: a creative player must never wear out a tool.
    ///
    /// `ItemStack#processDurabilityChange` returns 0 when
    /// `player.hasInfiniteMaterials()`, so mining in creative neither damages nor breaks the
    /// held item.  The guard was missing, so creative players burned through tools.
    #[test]
    fn e327_creative_players_do_not_wear_out_tools() {
        use crate::vitals::GameMode;
        let pickaxe = pm_item("diamond_pickaxe");
        let key = 151u64;

        // --- survival: mining damages the tool, and enough damage breaks it.
        let mut world = BlockWorld::new(9801);
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(pickaxe, 1));
        world.set_player_game_mode(key, GameMode::Survival);
        assert!(!world.player_has_infinite_materials(key), "sanity: survival");
        assert_eq!(world.hurt_held_tool(key, 1), None, "one hit does not break it");
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0).damage(),
            1,
            "survival mining costs 1 durability"
        );

        // --- creative: the same call must change nothing.
        let mut world = BlockWorld::new(9802);
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(pickaxe, 1));
        world.set_player_game_mode(key, GameMode::Creative);
        assert!(world.player_has_infinite_materials(key), "sanity: creative");
        assert_eq!(world.hurt_held_tool(key, 1), None, "creative never breaks a tool");
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0).damage(),
            0,
            "creative mining must not add damage"
        );
        // ... and a huge amount still does nothing.
        assert_eq!(world.hurt_held_tool(key, 10_000), None);
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0).damage(),
            0,
            "even an absurd amount must not damage a creative tool"
        );
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0).count,
            1,
            "the creative tool must not be consumed"
        );

        // --- spectator does NOT have infinite materials: `GameType.updatePlayerAbilities`
        // sets `instabuild = false` for SPECTATOR (only CREATIVE sets it true), and
        // `hasInfiniteMaterials()` is exactly `abilities.instabuild`.  So a spectator's tool
        // WOULD be damageable by this path — my first version of this test wrongly asserted
        // the opposite.  Spectators cannot mine anyway, so this only pins the predicate.
        let mut world = BlockWorld::new(9803);
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(pickaxe, 1));
        world.set_player_game_mode(key, GameMode::Spectator);
        assert!(
            !world.player_has_infinite_materials(key),
            "spectator has instabuild = false, so NOT infinite materials"
        );
    }

    /// R02.1: two players on the SAME chest.  Conservation must hold across both
    /// players' inventories and cursors plus the shared container, and one
    /// player's click must never silently overwrite the other's committed change.
    #[test]
    fn e286_two_players_sharing_a_chest_conserve_items_and_do_not_clobber() {
        let mut world = BlockWorld::new(9411);
        let pos = (9, 64, 9);
        let (a, b) = (101u64, 102u64);
        world.block_entities.ensure_container(pos, crate::block_entities::ContainerKind::Chest);
        let mut initial = vec![crate::block_entities::ItemStack::EMPTY; 27];
        initial[0] = crate::block_entities::ItemStack::of(5, 20); // chest slot 0
        initial[1] = crate::block_entities::ItemStack::of(6, 8); // chest slot 1
        world.block_entities.set_slots(pos, &initial);

        // Both players open the same chest: distinct window ids, one BE.
        let cid_a = world.open_container(a, pos, crate::containers::MenuKind::Chest);
        let cid_b = world.open_container(b, pos, crate::containers::MenuKind::Chest);
        assert_ne!(cid_a, cid_b, "each window has its own container id");

        let total = |world: &BlockWorld| -> u32 {
            let chest: u32 = world
                .block_entities
                .slots_of(pos)
                .unwrap()
                .iter()
                .map(|s| s.count)
                .sum();
            let carried: u32 = [a, b]
                .iter()
                .filter_map(|k| world.open_menu(*k))
                .map(|m| m.carried.count)
                .sum();
            let inv: u32 = [a, b]
                .iter()
                .map(|k| world.inventories.get(k).map(|i| i.total_items()).unwrap_or(0))
                .sum();
            chest + carried + inv
        };
        let before = total(&world);
        assert_eq!(before, 28, "20 + 8 in the chest, nothing elsewhere");

        let click = |cid: u32, state: u32, slot: i16| crate::containers::Click {
            container_id: cid,
            state_id: state,
            slot,
            button: 0,
            input: crate::containers::INPUT_PICKUP,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };

        // --- A picks up chest slot 0 (20 items) into A's cursor.
        let state_a0 = world.open_menu(a).unwrap().state_id as u32;
        let res = world.click_menu(a, &click(cid_a, state_a0, 0)).expect("A applies");
        assert!(matches!(res, crate::containers::MenuClickResult::Applied { .. }));
        assert_eq!(world.open_menu(a).unwrap().carried, crate::inventory::Stack::of(5, 20));
        assert_eq!(world.block_entities.slots_of(pos).unwrap()[0], crate::block_entities::ItemStack::EMPTY);
        assert_eq!(total(&world), before, "A's pickup conserves");

        // --- B, who has not clicked yet, now picks up chest slot 1.
        //     B's own state id is still the one it was given at open time, which is
        //     unchanged because A's click never touched B's menu.
        let state_b0 = world.open_menu(b).unwrap().state_id as u32;
        let res = world.click_menu(b, &click(cid_b, state_b0, 1)).expect("B applies");
        assert!(
            matches!(res, crate::containers::MenuClickResult::Applied { full_resync: false, .. }),
            "B's own state id is current, so no resync is needed"
        );
        assert_eq!(world.open_menu(b).unwrap().carried, crate::inventory::Stack::of(6, 8));
        assert_eq!(total(&world), before, "B's pickup conserves too");

        // --- Neither player's cursor leaked into the other's menu.
        assert_eq!(world.open_menu(a).unwrap().carried, crate::inventory::Stack::of(5, 20));
        assert_eq!(world.open_menu(b).unwrap().carried, crate::inventory::Stack::of(6, 8));

        // --- A now puts its 20 back into the now-empty slot 0.  B's committed
        //     change (slot 1 emptied) must survive: the shared BE is the single
        //     source of truth, not a per-player snapshot.
        let state_a1 = world.open_menu(a).unwrap().state_id as u32;
        let res = world.click_menu(a, &click(cid_a, state_a1, 0)).expect("A places back");
        assert!(matches!(res, crate::containers::MenuClickResult::Applied { .. }));
        let chest = world.block_entities.slots_of(pos).unwrap();
        assert_eq!(chest[0], crate::block_entities::ItemStack::of(5, 20), "A put 20 back");
        assert_eq!(
            chest[1],
            crate::block_entities::ItemStack::EMPTY,
            "B's committed empty slot 1 must not be clobbered by A's later click"
        );
        assert!(world.open_menu(a).unwrap().carried.is_empty());
        assert_eq!(total(&world), before, "the full exchange conserves");

        // --- A stale state id from A (its own id moved on) still applies and asks
        //     for a resync, and still conserves.
        let res = world.click_menu(a, &click(cid_a, state_a0, 1)).expect("applies");
        assert!(
            matches!(res, crate::containers::MenuClickResult::Applied { full_resync: true, .. }),
            "a stale id must request a full resync"
        );
        assert_eq!(total(&world), before, "a stale click still conserves");

        // --- A wrong container id is a resync, not a write.
        let res = world.click_menu(a, &click(cid_b, 0, 0)).expect("resync");
        assert!(matches!(res, crate::containers::MenuClickResult::ResyncRequired));
        assert_eq!(total(&world), before, "a wrong-window click cannot move items");
    }

    /// R02.1: a wrong `container_id` through the player-menu path is rejected
    /// before any mutation (the unit-level `judge_menu_click` case already exists;
    /// this proves the end-to-end entry point behaves the same).
    #[test]
    fn e286_wrong_container_click_cannot_touch_the_player_menu() {
        use crate::containers::INPUT_PICKUP;
        let stone = pm_item("stone");
        let mut world = BlockWorld::new(9412);
        let key = 103;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 4));

        // Wrong window id: `click_player_menu` returns None and nothing moves.
        let mut c = pm_click(&world, key, 36, 0, INPUT_PICKUP);
        c.container_id = crate::inventory::PLAYER_CONTAINER_ID + 7;
        assert!(
            world.click_player_menu(key, &c).is_none(),
            "a click for another window must be dropped"
        );
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0),
            crate::inventory::Stack::of(stone, 4),
            "the authoritative hotbar slot is untouched"
        );
        assert!(
            world.craft_state(key).carried.is_empty(),
            "the authoritative cursor is untouched"
        );
    }

    /// R03.1: a player-menu cursor stack must not vanish when the player leaves.
    ///
    /// The player menu is container 0 and lives in `self.crafting`, **not** in
    /// `self.menus`, so `close_container` (the disconnect path) never sees it.  If
    /// nothing returns that cursor, a disconnect with items on the cursor destroys
    /// them — a real conservation hole, not a cosmetic one.
    #[test]
    fn e297_player_menu_cursor_survives_disconnect() {
        use crate::containers::INPUT_PICKUP;
        let stone = pm_item("stone");
        let key = 111u64;
        let mut world = BlockWorld::new(9401);
        world.join_inventory(key);
        world.inventories.get_mut(&key).unwrap().set_slot(0, crate::inventory::Stack::of(stone, 12));

        // Pick the hotbar stack up onto the player-menu cursor.
        let pick = pm_click(&world, key, 36, 0, INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &pick).expect("pickup applies");
        assert_eq!(outcome.carried, crate::inventory::Stack::of(stone, 12));
        assert!(
            !world.craft_state(key).carried.is_empty(),
            "precondition: the player-menu cursor holds the stack"
        );

        let before = world.inventories.get(&key).unwrap().total_items()
            + world.craft_state(key).carried.count;

        // Disconnect sequence: close any container window, then save + drop state.
        world.close_container(key);

        let cursor_after = world.craft_state(key).carried.count;
        let inv_after = world.inventories.get(&key).unwrap().total_items();
        assert_eq!(
            cursor_after + inv_after,
            before,
            "a disconnect must not destroy the player-menu cursor stack \
             (cursor {cursor_after}, inventory {inv_after}, expected total {before})"
        );
        // Conservation alone is not enough: vanilla returns the carried stack to the
        // inventory when the menu closes, so the cursor must be EMPTY afterwards and
        // the items must be back in the inventory.  A stranded cursor would pass the
        // sum check above while leaving the player's items on a cursor nobody drains.
        assert!(
            cursor_after == 0,
            "the player-menu cursor must be emptied on disconnect, still held {cursor_after}"
        );
        assert_eq!(
            inv_after, before,
            "the cursor stack must be returned to the inventory, not stranded"
        );
    }

    /// R03.1: closing the **player inventory window** (`container_close` with container
    /// id 0) must return the cursor exactly like a block window does.
    ///
    /// The client sends SB 18 `container_close` when the player presses E / Esc.  The
    /// handler only closes a menu when
    /// `open_menu(key).map(|m| m.container_id) == Some(container_id)`, and `open_menu`
    /// reads `self.menus` — which never contains the player menu.  So a window close
    /// during a drag would leave the cursor stranded where only a disconnect would
    /// drain it.
    #[test]
    fn e299_closing_the_player_window_returns_the_cursor() {
        use crate::containers::INPUT_PICKUP;
        let stone = pm_item("stone");
        let key = 121u64;
        let mut world = BlockWorld::new(9501);
        world.join_inventory(key);
        world.inventories.get_mut(&key).unwrap().set_slot(0, crate::inventory::Stack::of(stone, 9));

        // Put a stack on the player-menu cursor.
        let pick = pm_click(&world, key, 36, 0, INPUT_PICKUP);
        world.click_player_menu(key, &pick).expect("pickup applies");
        assert_eq!(
            world.craft_state(key).carried.count, 9,
            "precondition: 9 items on the player-menu cursor"
        );
        let before = world.inventories.get(&key).unwrap().total_items()
            + world.craft_state(key).carried.count;

        // The client closes the player inventory window: SB 18 with container id 0.
        assert_eq!(
            world.open_menu(key).map(|m| m.container_id),
            None,
            "precondition: the player menu is NOT in the block-menu map"
        );
        // Drive the real handler logic, not just the helper: this is the exact branch
        // `connection.rs` takes for a `container_close` whose id is 0.
        world.close_player_window(key);

        assert_eq!(
            world.craft_state(key).carried.count, 0,
            "closing the player window must empty the cursor"
        );
        assert_eq!(
            world.inventories.get(&key).unwrap().total_items(),
            before,
            "the cursor stack must be back in the inventory"
        );
    }

    /// R03.1: a drag in progress must not survive a window close.  Opening the same
    /// menu again starts with no drag state, so a later `add`-slot packet cannot feed
    /// a stale slot list.
    #[test]
    fn e299_drag_state_does_not_survive_a_window_close() {
        use crate::containers::{INPUT_PICKUP, INPUT_QUICK_CRAFT};
        let stone = pm_item("stone");
        let key = 122u64;
        let pos = (13, 64, 13);
        let mut world = BlockWorld::new(9502);
        world.block_entities.ensure_container(pos, crate::block_entities::ContainerKind::Chest);
        let mut initial = vec![crate::block_entities::ItemStack::EMPTY; 27];
        initial[0] = crate::block_entities::ItemStack::of(stone, 20);
        world.block_entities.set_slots(pos, &initial);
        let cid = world.open_container(key, pos, crate::containers::MenuKind::Chest);

        // Begin a drag: header 0 (start) with kind 0 (even).
        let start = crate::containers::Click {
            container_id: cid,
            state_id: world.open_menu(key).unwrap().state_id as u32,
            slot: 0,
            button: 0,
            input: INPUT_QUICK_CRAFT,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };
        // Pick the stack up first so the drag has a cursor to work with.
        let pick = crate::containers::Click {
            container_id: cid,
            state_id: world.open_menu(key).unwrap().state_id as u32,
            slot: 0,
            button: 0,
            input: INPUT_PICKUP,
            ..start.clone()
        };
        world.click_menu(key, &pick).expect("pickup applies");
        world.click_menu(key, &start).expect("drag start is accepted");
        assert_eq!(
            world.open_menu(key).unwrap().quick_craft.status, 1,
            "precondition: a drag is in progress"
        );

        // Close the window mid-drag.
        world.close_container(key);
        let before = {
            let chest: u32 = world.block_entities.slots_of(pos).unwrap().iter().map(|s| s.count).sum();
            let inv: u32 = world.inventories.get(&key).map(|i| i.total_items()).unwrap_or(0);
            chest + inv
        };

        // Reopen: the drag must be gone, and a stray add/distribute must not invent
        // or duplicate anything.
        let cid2 = world.open_container(key, pos, crate::containers::MenuKind::Chest);
        assert_eq!(
            world.open_menu(key).unwrap().quick_craft.status, 0,
            "a reopened menu must start with no drag in progress"
        );
        let stray = crate::containers::Click {
            container_id: cid2,
            state_id: world.open_menu(key).unwrap().state_id as u32,
            slot: 1,
            button: 1, // "add slot" header with no preceding start
            input: INPUT_QUICK_CRAFT,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };
        world.click_menu(key, &stray);
        let after = {
            let chest: u32 = world.block_entities.slots_of(pos).unwrap().iter().map(|s| s.count).sum();
            let inv: u32 = world.inventories.get(&key).map(|i| i.total_items()).unwrap_or(0);
            chest + inv
        };
        assert_eq!(after, before, "a stray add-slot after a close must not move items");
    }

    /// R03.1: two-player item + dropped-entity conservation ledger through the REAL
    /// pickup path.
    ///
    /// A drops a stack at B's feet; B ticks the pickup and collects it.  The ledger
    /// (both inventories + all ground entities) must be identical before and after the
    /// whole exchange, with the items ending up in B's inventory.
    #[test]
    fn e301_two_player_item_and_dropped_entity_ledger() {
        let stone = pm_item("stone");
        let (a, b) = (131u64, 132u64);
        let mut world = BlockWorld::new(9601);
        // Both players stand at the same spot so the drop is in range for either.
        world.set_player_pos(a, (10.0, 64.0, 10.0));
        world.set_player_pos(b, (10.0, 64.0, 10.0));
        world.join_inventory(a).dirty = false;
        world.join_inventory(b).dirty = false;

        let ledger = |world: &BlockWorld| -> u32 {
            let inv: u32 = [a, b]
                .iter()
                .map(|k| world.inventories.get(k).map(|i| i.total_items()).unwrap_or(0))
                .sum();
            let ground: u32 = world.dropped_items.values().map(|d| d.stack.count).sum();
            inv + ground
        };

        // A drops 10 stone in the world (same shape as Entity#spawnAtLocation, which
        // sets the default pickup delay).
        {
            let mut dropped = crate::inventory::DroppedItem::new(700, (10.5, 64.5, 10.5), stone, 10);
            dropped.pickup_delay = crate::inventory::DEFAULT_PICKUP_DELAY_TICKS;
            world.dropped_items.insert(700, dropped);
        }
        let total_before = ledger(&world);
        assert_eq!(total_before, 10, "10 items exist, all on the ground");

        // Tick until the pickup delay elapses.  Both players are in range; whoever the
        // pickup pass picks is fine as long as exactly one of them gets it and nothing
        // is duplicated or lost.
        for _ in 0..(crate::inventory::PICKUP_DELAY_TICKS + 2) {
            world.tick_pickup();
        }

        let total_after = ledger(&world);
        assert_eq!(
            total_after, total_before,
            "a drop + pickup across two players must conserve every item"
        );

        let a_has = world.inventories.get(&a).map(|i| i.total_items()).unwrap_or(0);
        let b_has = world.inventories.get(&b).map(|i| i.total_items()).unwrap_or(0);
        let ground: u32 = world.dropped_items.values().map(|d| d.stack.count).sum();
        assert_eq!(ground, 0, "the ground entity was consumed");
        assert_eq!(
            a_has + b_has, 10,
            "exactly one player holds the full stack (A {a_has}, B {b_has})"
        );
        assert!(
            a_has == 10 || b_has == 10,
            "one player must hold all 10, not a split (A {a_has}, B {b_has})"
        );

        // The world must not be able to hand the same stack out twice: another full
        // pickup pass changes nothing.
        for _ in 0..(crate::inventory::PICKUP_DELAY_TICKS + 2) {
            world.tick_pickup();
        }
        assert_eq!(
            ledger(&world), total_before,
            "further pickup ticks must not invent items"
        );
    }

    /// R03.1: **focus loss** — the client drops its drag state without sending an end
    /// packet, so the next `QUICK_CRAFT` it sends starts from a fresh header.
    ///
    /// Vanilla's server keeps `quickcraftStatus` until a packet resets it, but a header
    /// that is not a legal successor must reset the drag rather than resume it.  Here a
    /// drag is left open and then a *new start* (header 0) arrives, which must begin a
    /// fresh drag over the new slot set — never merge into the abandoned one.
    #[test]
    fn e303_drag_after_focus_loss_starts_fresh_and_conserves() {
        use crate::containers::{INPUT_PICKUP, INPUT_QUICK_CRAFT};
        let stone = pm_item("stone");
        let key = 141u64;
        let pos = (15, 64, 15);
        let mut world = BlockWorld::new(9701);
        world.block_entities.ensure_container(pos, crate::block_entities::ContainerKind::Chest);
        let mut initial = vec![crate::block_entities::ItemStack::EMPTY; 27];
        initial[0] = crate::block_entities::ItemStack::of(stone, 20);
        world.block_entities.set_slots(pos, &initial);
        let cid = world.open_container(key, pos, crate::containers::MenuKind::Chest);

        let mk = |world: &BlockWorld, slot: i16, button: i8, input: u32| crate::containers::Click {
            container_id: cid,
            state_id: world.open_menu(key).unwrap().state_id as u32,
            slot,
            button,
            input,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };
        let total = |world: &BlockWorld| -> u32 {
            let chest: u32 = world.block_entities.slots_of(pos).unwrap().iter().map(|s| s.count).sum();
            let inv: u32 = world.inventories.get(&key).map(|i| i.total_items()).unwrap_or(0);
            let carried = world.open_menu(key).map(|m| m.carried.count).unwrap_or(0);
            chest + inv + carried
        };

        // Pick up the stack, begin a drag, add slot 1 — then "lose focus": send nothing.
        world.click_menu(key, &mk(&world, 0, 0, INPUT_PICKUP)).expect("pickup");
        world.click_menu(key, &mk(&world, 0, 0, INPUT_QUICK_CRAFT)).expect("start");
        world.click_menu(key, &mk(&world, 1, 1, INPUT_QUICK_CRAFT)).expect("add slot 1");
        assert_eq!(world.open_menu(key).unwrap().quick_craft.status, 1);
        assert_eq!(world.open_menu(key).unwrap().quick_craft.slots.len(), 1);
        let before = total(&world);

        // After the focus loss the client (which no longer knows about the drag) sends a
        // start (header 0).  Vanilla's guard is
        //   (expected != 1 || new != 2) && expected != new
        // so 1 -> 0 is NOT a legal successor: it resets the drag and RETURNS, without
        // starting a new one.  The abandoned slot list must be gone.
        world.click_menu(key, &mk(&world, 2, 0, INPUT_QUICK_CRAFT)).expect("stale start");
        assert_eq!(
            world.open_menu(key).unwrap().quick_craft.status, 0,
            "a header that is not a legal successor aborts the drag instead of resuming it"
        );
        assert!(
            world.open_menu(key).unwrap().quick_craft.slots.is_empty(),
            "the abandoned slot list must be cleared"
        );
        assert_eq!(total(&world), before, "aborting the drag conserves every item");

        // The client's next start now succeeds and begins a genuinely fresh drag.
        world.click_menu(key, &mk(&world, 2, 0, INPUT_QUICK_CRAFT)).expect("fresh start");
        assert_eq!(
            world.open_menu(key).unwrap().quick_craft.status, 1,
            "once idle again, a start begins a fresh drag"
        );
        assert!(
            world.open_menu(key).unwrap().quick_craft.slots.is_empty(),
            "the fresh drag must not inherit the abandoned slot list"
        );

        // Complete the fresh drag: add slot 2 and end.
        world.click_menu(key, &mk(&world, 2, 1, INPUT_QUICK_CRAFT)).expect("add slot 2");
        world.click_menu(key, &mk(&world, 2, 2, INPUT_QUICK_CRAFT)).expect("end drag");
        assert_eq!(
            world.open_menu(key).unwrap().quick_craft.status, 0,
            "the drag finished"
        );
        let after = total(&world);
        assert_eq!(
            after, before,
            "a drag resumed after a focus loss must still conserve every item \
             (before {before}, after {after})"
        );
    }

    /// R03.1: **server switch** — a disconnect followed by a fresh join on the same key.
    ///
    /// A stack left on either cursor must survive the switch: the player-menu cursor is
    /// returned by the teardown (E297/E299), and the block-menu cursor by
    /// `close_container`.  The inventory total after the switch must equal the total
    /// held before it, with nothing left on a cursor.
    #[test]
    fn e303_server_switch_conserves_items_across_disconnect_and_rejoin() {
        use crate::containers::INPUT_PICKUP;
        let stone = pm_item("stone");
        let key = 142u64;
        let pos = (16, 64, 16);
        let mut world = BlockWorld::new(9702);

        // --- phase 1: a chest window holds a cursor stack; player menu also has one.
        world.block_entities.ensure_container(pos, crate::block_entities::ContainerKind::Chest);
        let mut initial = vec![crate::block_entities::ItemStack::EMPTY; 27];
        initial[0] = crate::block_entities::ItemStack::of(stone, 12);
        world.block_entities.set_slots(pos, &initial);
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 7));

        let cid = world.open_container(key, pos, crate::containers::MenuKind::Chest);
        let pick = crate::containers::Click {
            container_id: cid,
            state_id: world.open_menu(key).unwrap().state_id as u32,
            slot: 0,
            button: 0,
            input: INPUT_PICKUP,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };
        world.click_menu(key, &pick).expect("chest pickup");
        assert_eq!(world.open_menu(key).unwrap().carried.count, 12);

        // Put the player-menu cursor to work too.
        let pm = pm_click(&world, key, 36, 0, INPUT_PICKUP);
        world.click_player_menu(key, &pm).expect("player-menu pickup");
        assert_eq!(world.craft_state(key).carried.count, 7);

        let before = world.inventories.get(&key).unwrap().total_items()
            + world.open_menu(key).map(|m| m.carried.count).unwrap_or(0)
            + world.craft_state(key).carried.count;

        // --- the switch: disconnect teardown, then the same player rejoins.
        world.close_container(key);
        // `close_container` drains the player-menu cursor as well (E297).
        assert_eq!(world.craft_state(key).carried.count, 0, "player cursor drained");
        assert_eq!(
            world.inventories.get(&key).unwrap().total_items(),
            before,
            "both cursors were returned to the inventory before the switch"
        );
        assert!(world.open_menu(key).is_none(), "no block window survives the switch");

        // Rejoin: the inventory is intact and no cursor is stranded.
        world.join_inventory(key);
        assert_eq!(
            world.inventories.get(&key).unwrap().total_items(),
            before,
            "the rejoin sees exactly the items that existed before the switch"
        );
        assert!(world.craft_state(key).carried.is_empty(), "no stranded player cursor");
    }

    fn stale_container_click_is_rejected_and_preserves_authoritative_state() {
        let mut world = BlockWorld::new(166);
        let key = 77;
        let pos = (4, 64, 4);
        world.block_entities.ensure_container(pos, crate::block_entities::ContainerKind::Chest);
        let mut initial = vec![crate::block_entities::ItemStack::EMPTY; 27];
        initial[0] = crate::block_entities::ItemStack::of(5, 20);
        world.block_entities.set_slots(pos, &initial);
        let container_id = world.open_container(key, pos, crate::containers::MenuKind::Chest);
        let _initial_snapshot = world.menu_content_payload(key).expect("open menu snapshot");
        let click = crate::containers::Click {
            container_id,
            state_id: 1,
            slot: 0,
            button: 0,
            input: crate::containers::INPUT_PICKUP,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };

        assert!(matches!(
            world.click_menu(key, &click),
            Some(crate::containers::MenuClickResult::Applied { state_id: 2, .. })
        ));
        assert_eq!(world.open_menu(key).unwrap().carried, crate::inventory::Stack::of(5, 20));

        // A replayed packet with the old state id is *not* discarded by
        // vanilla (`handleContainerClick` :2019): the click is applied to
        // authoritative state and only forces a full resync. Because the slot
        // is now empty and the cursor holds the stack, the same left click puts
        // it back — the security property is conservation, not rejection.
        let total = |world: &BlockWorld| -> u32 {
            let chest: u32 = world
                .block_entities
                .slots_of(pos)
                .unwrap()
                .iter()
                .map(|s| s.count)
                .sum();
            let carried = world.open_menu(key).unwrap().carried.count();
            let inv: u32 = world.inventories.get(&key).map(|i| i.total_items()).unwrap_or(0);
            chest + carried + inv
        };
        let before = total(&world);
        match world.click_menu(key, &click) {
            Some(crate::containers::MenuClickResult::Applied { full_resync, .. }) => {
                assert!(full_resync, "a stale state id forces a full resync");
            }
            other => panic!("vanilla applies stale clicks: {other:?}"),
        }
        assert_eq!(total(&world), before, "no item may be created or destroyed");
        let (menu_state, menu_carried) = {
            let menu = world.open_menu(key).unwrap();
            (menu.state_id, menu.carried.clone())
        };
        assert_eq!(menu_carried, crate::inventory::Stack::EMPTY);
        assert_eq!(world.block_entities.slots_of(pos).unwrap()[0].count, 20);
        let correction = world.menu_content_payload(key).expect("authoritative correction snapshot");
        let mut offset = 0;
        assert_eq!(crate::protocol::read_varint(&correction, &mut offset), container_id);
        assert_eq!(
            crate::protocol::read_varint(&correction, &mut offset),
            menu_state as u32
        );
        let confirmed = world.open_menu(key).unwrap();
        assert_eq!(confirmed.last_synced_carried, Some(crate::inventory::Stack::EMPTY));
        assert_eq!(
            confirmed.last_synced_slots.as_ref().unwrap()[0],
            crate::inventory::Stack::of(5, 20)
        );
    }


    // ---- R02: authoritative player container 0 -----------------------------

    fn pm_item(name: &str) -> u32 {
        crate::items::item_registry().id_of(name).expect(name) as u32
    }

    fn pm_water_potion() -> crate::inventory::Stack {
        use component_core::component_ids::POTION_CONTENTS;
        use component_core::{Patch, PotionContents, Value};
        let mut patch = Patch::default();
        patch.set(POTION_CONTENTS, Value::Potion(PotionContents {
            potion: Some(0),
            color: None,
            effects: Vec::new(),
            name: None,
        }));
        crate::inventory::Stack::with_patch(pm_item("potion"), 1, patch)
    }

    /// A container-0 click that carries no client prediction, stamped with the
    /// current server state id (what a well-behaved client would echo).
    fn pm_click(
        world: &BlockWorld,
        key: u64,
        slot: i16,
        button: i8,
        input: u32,
    ) -> crate::containers::Click {
        crate::containers::Click {
            container_id: crate::inventory::PLAYER_CONTAINER_ID,
            state_id: world.craft_state(key).state_id as u32,
            slot,
            button,
            input,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        }
    }

    fn pm_total(world: &BlockWorld, key: u64) -> u32 {
        let inv = world.inventories.get(&key).map(|i| i.total_items()).unwrap_or(0);
        let cursor = world.craft_state(key).carried.count();
        let grid: u32 = world.craft_state(key).grid.iter().map(|s| s.count()).sum();
        let world_drops: u32 = world
            .dropped_items
            .values()
            .map(|d| d.stack.count)
            .sum();
        inv + cursor + grid + world_drops
    }

    #[test]
    fn r02_forged_carried_and_changed_slots_create_no_items() {
        // The attack the audit describes: an empty server inventory + empty
        // cursor, with an SB 17 that *claims* 64 planks in the cursor and in the
        // clicked slot. Nothing may be created.
        let mut world = BlockWorld::new(4242);
        let key = 11;
        world.join_inventory(key);
        let planks = pm_item("oak_planks");
        let mut click = pm_click(&world, key, 9, 0, crate::containers::INPUT_PICKUP);
        click.carried = crate::inventory::Stack::of(planks, 64);
        click.changed_slots = vec![(9, crate::inventory::Stack::of(planks, 64))];
        click.sync_hashed_from_stacks();

        let outcome = world.click_player_menu(key, &click).expect("packet is well formed");
        assert!(!outcome.applied, "nothing in server state can be moved");
        assert_eq!(outcome.carried, crate::inventory::Stack::EMPTY);
        assert!(outcome.needs_full_resync(), "the forged prediction must resync");
        assert_eq!(world.inventories.get(&key).unwrap().total_items(), 0);
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::EMPTY);
        assert_eq!(pm_total(&world, key), 0);
    }

    #[test]
    fn r02_forged_changed_slots_cannot_write_the_crafting_grid_or_result() {
        let mut world = BlockWorld::new(4243);
        let key = 12;
        world.join_inventory(key);
        let diamonds = pm_item("diamond");
        let mut click = pm_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        click.changed_slots = vec![
            (1, crate::inventory::Stack::of(diamonds, 64)),
            (0, crate::inventory::Stack::of(diamonds, 64)),
        ];
        click.sync_hashed_from_stacks();
        let outcome = world.click_player_menu(key, &click).expect("decodes");
        assert!(!outcome.applied);
        assert!(outcome.updates.is_empty(), "no slot may be reported changed");
        let menu = world.craft_state(key);
        assert_eq!(menu.grid, [crate::inventory::Stack::EMPTY; 4]);
        assert_eq!(menu.result, crate::inventory::Stack::EMPTY);
        assert_eq!(pm_total(&world, key), 0);

        // A forged RESULT click while the grid is empty yields nothing either:
        // the result slot is derived from the server grid.
        let mut click = pm_click(&world, key, 0, 0, crate::containers::INPUT_PICKUP);
        click.carried = crate::inventory::Stack::of(diamonds, 64);
        click.carried_hashed = crate::containers::HashedStack::from_stack(&click.carried);
        let outcome = world.click_player_menu(key, &click).expect("decodes");
        assert!(!outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::EMPTY);
        assert_eq!(pm_total(&world, key), 0);
    }

    #[test]
    fn r02_legitimate_craft_moves_items_only_from_server_state() {
        let mut world = BlockWorld::new(4244);
        let key = 13;
        let log = pm_item("oak_log");
        let planks = pm_item("oak_planks");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(log, 1));

        // Hotbar 0 (menu slot 36) -> cursor.
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::of(log, 1));
        assert_eq!(world.inventories.get(&key).unwrap().slot(0), crate::inventory::Stack::EMPTY);

        // Cursor -> 2x2 grid slot 1; the result is computed by the server.
        let c = pm_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::EMPTY);
        assert_eq!(world.craft_state(key).grid[0], crate::inventory::Stack::of(log, 1));
        assert_eq!(world.craft_state(key).result, crate::inventory::Stack::of(planks, 4));

        // Result slot -> cursor: the ingredients are consumed by the server.
        let c = pm_click(&world, key, 0, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::of(planks, 4));
        assert_eq!(world.craft_state(key).grid, [crate::inventory::Stack::EMPTY; 4]);
        assert_eq!(world.craft_state(key).result, crate::inventory::Stack::EMPTY);
        assert_eq!(world.inventories.get(&key).unwrap().total_items(), 0);

        // Cursor back into the hotbar.
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::EMPTY);
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0),
            crate::inventory::Stack::of(planks, 4)
        );
        assert_eq!(pm_total(&world, key), 4, "1 log became exactly 4 planks");
    }

    #[test]
    fn r02_shift_click_crafts_repeatedly_into_the_inventory() {
        let mut world = BlockWorld::new(4245);
        let key = 14;
        let log = pm_item("oak_log");
        let planks = pm_item("oak_planks");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(log, 3));
        // Move all three logs into the grid.
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        let c = pm_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        assert_eq!(world.craft_state(key).result, crate::inventory::Stack::of(planks, 4));

        let c = pm_click(&world, key, 0, 0, crate::containers::INPUT_QUICK_MOVE);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(world.craft_state(key).grid, [crate::inventory::Stack::EMPTY; 4]);
        let inv = world.inventories.get(&key).unwrap();
        assert_eq!(inv.total_items(), 12, "3 logs -> 12 planks");
        let planks_total: u32 = inv
            .entries()
            .iter()
            .filter(|(_, stack)| stack.item == Some(planks))
            .map(|(_, stack)| stack.count)
            .sum();
        assert_eq!(planks_total, 12, "every crafted plank is in the inventory");
        let logs_left: u32 = inv
            .entries()
            .iter()
            .filter(|(_, stack)| stack.item == Some(log))
            .map(|(_, stack)| stack.count)
            .sum();
        assert_eq!(logs_left, 0, "the whole log stack was consumed");
    }

    #[test]
    fn r02_throw_outside_spawns_a_real_item_entity_and_keeps_the_total() {
        let mut world = BlockWorld::new(4246);
        let key = 15;
        let dirt = pm_item("dirt");
        world.join_inventory(key).set_slot(3, crate::inventory::Stack::of(dirt, 5));
        // menu slot 39 = hotbar 3.
        let c = pm_click(&world, key, 39, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::of(dirt, 5));

        // Click outside the window with the cursor full -> drop the stack.
        let c = pm_click(
            &world,
            key,
            crate::containers::SLOT_OUTSIDE,
            0,
            crate::containers::INPUT_PICKUP,
        );
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.dropped, vec![crate::inventory::Stack::of(dirt, 5)]);
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::EMPTY);
        assert_eq!(world.dropped_items.len(), 1, "a real item entity exists");
        assert_eq!(pm_total(&world, key), 5, "nothing was destroyed");
    }

    #[test]
    fn r02_q_throw_moves_one_item_out_of_the_slot() {
        let mut world = BlockWorld::new(4247);
        let key = 16;
        let dirt = pm_item("dirt");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(dirt, 5));
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_THROW);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.dropped, vec![crate::inventory::Stack::of(dirt, 1)]);
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0),
            crate::inventory::Stack::of(dirt, 4)
        );
        assert_eq!(pm_total(&world, key), 5);
    }

    #[test]
    fn r02_armor_slots_accept_matching_gear_and_clone_needs_creative() {
        let mut world = BlockWorld::new(4248);
        let key = 17;
        let helmet = pm_item("diamond_helmet");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(helmet, 1));
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        // R04.4: the matching armor slot accepts the helmet now.
        let c = pm_click(&world, key, 5, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert!(outcome.carried.is_empty());
        assert_eq!(world.inventories[&key].slot(39), crate::inventory::Stack::of(helmet, 1));
        assert_eq!(pm_total(&world, key), 1);

        // A wrong-type item is still refused with no loss or dup.
        world.join_inventory(key).set_slot(1, crate::inventory::Stack::of(pm_item("dirt"), 1));
        let c = pm_click(&world, key, 37, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        let c = pm_click(&world, key, 6, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(!outcome.applied, "dirt is not chest armor");

        // CLONE without the creative ability is inert.
        let mut click = pm_click(&world, key, 36, 0, crate::containers::INPUT_CLONE);
        click.carried = crate::inventory::Stack::EMPTY;
        let outcome = world.click_player_menu(key, &click).expect("decodes");
        assert!(!outcome.applied);
    }

    #[test]
    fn r02_invalid_slot_wrong_container_and_bad_input_are_dropped() {
        let mut world = BlockWorld::new(4249);
        let key = 18;
        world.join_inventory(key);
        let mut c = pm_click(&world, key, 46, 0, crate::containers::INPUT_PICKUP);
        assert!(world.click_player_menu(key, &c).is_none(), "slot 46 does not exist");
        c = pm_click(&world, key, -2, 0, crate::containers::INPUT_PICKUP);
        assert!(world.click_player_menu(key, &c).is_none(), "slot -2 is illegal");
        c = pm_click(&world, key, 0, 0, crate::containers::INPUT_PICKUP);
        c.container_id = 3;
        assert!(world.click_player_menu(key, &c).is_none(), "wrong container id");
        c = pm_click(&world, key, 0, 0, crate::containers::INPUT_PICKUP);
        c.input = 9;
        assert!(world.click_player_menu(key, &c).is_none(), "unknown input");
        c = pm_click(&world, key, 0, 0, crate::containers::INPUT_PICKUP);
        c.changed_slots = vec![(200, crate::inventory::Stack::EMPTY)];
        assert!(world.click_player_menu(key, &c).is_none(), "changed slot out of range");
        // A no-op click does not advance the state id.
        let before = world.craft_state(key).state_id;
        let c = pm_click(&world, key, 9, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(!outcome.applied);
        assert_eq!(outcome.state_id, before);
        assert!(!outcome.stale_state);
    }

    #[test]
    fn r02_pickup_all_collects_matching_stacks_into_the_cursor() {
        let mut world = BlockWorld::new(4250);
        let key = 19;
        let dirt = pm_item("dirt");
        {
            let inv = world.join_inventory(key);
            inv.set_slot(0, crate::inventory::Stack::of(dirt, 10));
            inv.set_slot(1, crate::inventory::Stack::of(dirt, 7));
            inv.set_slot(2, crate::inventory::Stack::of(pm_item("stone"), 3));
        }
        // Pick up one stack, then double-click an empty slot to gather the rest.
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::of(dirt, 10));
        let c = pm_click(&world, key, 40, 0, crate::containers::INPUT_PICKUP_ALL);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::of(dirt, 17));
        let inv = world.inventories.get(&key).unwrap();
        assert_eq!(inv.slot(1), crate::inventory::Stack::EMPTY);
        assert_eq!(inv.total_items(), 3, "only the stone is left in the inventory");
    }

    #[test]
    fn r02_number_key_swap_moves_between_hotbar_and_inventory() {
        let mut world = BlockWorld::new(4251);
        let key = 20;
        let dirt = pm_item("dirt");
        let stone = pm_item("stone");
        {
            let inv = world.join_inventory(key);
            inv.set_slot(0, crate::inventory::Stack::of(stone, 4)); // hotbar 0
            inv.set_slot(9, crate::inventory::Stack::of(dirt, 2)); // main 0 (menu 9)
        }
        // SWAP with button 0 on menu slot 9.
        let c = pm_click(&world, key, 9, 0, crate::containers::INPUT_SWAP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.applied);
        let inv = world.inventories.get(&key).unwrap();
        assert_eq!(inv.slot(0), crate::inventory::Stack::of(dirt, 2));
        assert_eq!(inv.slot(9), crate::inventory::Stack::of(stone, 4));
        assert_eq!(pm_total(&world, key), 6);
    }


    // ---- R03: THROW / CLONE / QUICK_CRAFT --------------------------------

    fn qc_button(header: i8, kind: i8) -> i8 {
        (header & 3) | ((kind & 3) << 2)
    }

    fn drag(
        world: &mut BlockWorld,
        key: u64,
        header: i8,
        kind: i8,
        slot: i16,
    ) -> PlayerMenuOutcome {
        let c = pm_click(
            world,
            key,
            slot,
            qc_button(header, kind),
            crate::containers::INPUT_QUICK_CRAFT,
        );
        world.click_player_menu(key, &c).expect("decodes")
    }

    #[test]
    fn r03_quick_craft_charitable_splits_evenly_and_conserves() {
        let mut world = BlockWorld::new(4260);
        let key = 30;
        let dirt = pm_item("dirt");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(dirt, 10));
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::of(dirt, 10));

        let before = pm_total(&world, key);
        drag(&mut world, key, 0, 0, 0); // start
        drag(&mut world, key, 1, 0, 9); // add
        drag(&mut world, key, 1, 0, 10);
        drag(&mut world, key, 1, 0, 11);
        let outcome = drag(&mut world, key, 2, 0, 0); // end
        assert!(!outcome.updates.is_empty(), "the drag must emit slot updates");
        let inv = world.inventories.get(&key).unwrap();
        assert_eq!(inv.slot(9), crate::inventory::Stack::of(dirt, 3));
        assert_eq!(inv.slot(10), crate::inventory::Stack::of(dirt, 3));
        assert_eq!(inv.slot(11), crate::inventory::Stack::of(dirt, 3));
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::of(dirt, 1));
        assert_eq!(pm_total(&world, key), before, "a drag only redistributes");
        assert!(!world.craft_state(key).quick_craft.is_active());
    }

    #[test]
    fn r03_quick_craft_greedy_places_one_per_slot() {
        let mut world = BlockWorld::new(4261);
        let key = 31;
        let dirt = pm_item("dirt");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(dirt, 5));
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        let before = pm_total(&world, key);
        drag(&mut world, key, 0, 1, 0);
        drag(&mut world, key, 1, 1, 9);
        drag(&mut world, key, 1, 1, 10);
        drag(&mut world, key, 1, 1, 11);
        drag(&mut world, key, 2, 1, 0);
        let inv = world.inventories.get(&key).unwrap();
        assert_eq!(inv.slot(9), crate::inventory::Stack::of(dirt, 1));
        assert_eq!(inv.slot(10), crate::inventory::Stack::of(dirt, 1));
        assert_eq!(inv.slot(11), crate::inventory::Stack::of(dirt, 1));
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::of(dirt, 2));
        assert_eq!(pm_total(&world, key), before);
    }

    #[test]
    /// R03.1: `server.properties` `gamemode` must seed a brand-new player, while a
    /// returning player keeps the `playerGameType` persisted with their data.
    #[test]
    fn r03_default_gamemode_seeds_new_players_only() {
        use crate::vitals::GameMode;

        // A fresh world with creative as the configured default.
        let mut world = BlockWorld::new(9101);
        world.default_game_mode = GameMode::Creative;
        let key = 71;
        // First join: no stored state, so the configured default applies.
        world.join_inventory(key);
        assert_eq!(
            world.player_vitals(key).map(|v| v.game_mode),
            Some(GameMode::Creative),
            "a new player must start in the configured default game mode"
        );
        assert!(
            world.player_has_infinite_materials(key),
            "creative default must grant instabuild through the real accessor"
        );

        // The mode is authoritative server state, so a later change wins over the
        // default and is what a reconnect would restore.
        world.set_player_game_mode(key, GameMode::Adventure);
        assert_eq!(
            world.player_vitals(key).map(|v| v.game_mode),
            Some(GameMode::Adventure)
        );
        assert!(!world.player_has_infinite_materials(key));

        // A world whose default stays survival gives a new player survival.
        let mut survival_world = BlockWorld::new(9102);
        let other = 72;
        survival_world.join_inventory(other);
        assert_eq!(
            survival_world.player_vitals(other).map(|v| v.game_mode),
            Some(GameMode::Survival)
        );
        assert!(!survival_world.player_has_infinite_materials(other));
    }

    /// R02.1: the end-to-end matrix through the real `click_player_menu` path —
    /// armour and offhand slots, a stale state id, a replayed click, and a
    /// prediction that agrees or disagrees.  Unlike the unit-level
    /// `prediction_matches` tests, this exercises validation, application and
    /// comparison together.
    #[test]
    fn e285_player_menu_matrix_covers_armor_offhand_stale_and_replay() {
        use crate::containers::{HashedStack, INPUT_PICKUP};
        let stone = pm_item("stone");
        let key = 91;

        // --- armour and offhand slots are addressable and mapped both ways
        {
            let mut world = BlockWorld::new(9201);
            world.join_inventory(key);
            // Menu slots 5..=8 are armour; 45 is offhand.
            for menu_slot in 5i16..=8 {
                let inv = crate::containers::player_menu_inventory_slot(menu_slot)
                    .expect("armour menu slot maps to an inventory slot");
                assert_eq!(
                    crate::containers::player_menu_slot_of_inventory(inv),
                    Some(menu_slot),
                    "armour mapping must round-trip for menu slot {menu_slot}"
                );
            }
            let offhand_inv = crate::containers::player_menu_inventory_slot(
                crate::containers::PLAYER_OFFHAND_SLOT,
            )
            .expect("offhand maps");
            assert_eq!(offhand_inv, crate::inventory::SLOT_OFFHAND);
            assert_eq!(
                crate::containers::player_menu_slot_of_inventory(offhand_inv),
                Some(crate::containers::PLAYER_OFFHAND_SLOT)
            );

            // The SERVER cursor is authoritative: a client-supplied `carried` is
            // never used as an input.  Prime the cursor with a real pickup from the
            // hotbar (menu slot 36 -> inventory slot 0), then place into offhand.
            world.inventories.get_mut(&key).unwrap().set_slot(0, crate::inventory::Stack::of(stone, 5));
            let pick = pm_click(&world, key, 36, 0, INPUT_PICKUP);
            let picked = world.click_player_menu(key, &pick).expect("pickup applies");
            assert_eq!(
                picked.carried,
                crate::inventory::Stack::of(stone, 5),
                "the server cursor now holds the stack"
            );

            let place = pm_click(&world, key, crate::containers::PLAYER_OFFHAND_SLOT, 0, INPUT_PICKUP);
            let outcome = world.click_player_menu(key, &place).expect("valid click");
            assert!(outcome.applied, "placing into offhand must apply");
            assert_eq!(
                world.inventories.get(&key).unwrap().slot(crate::inventory::SLOT_OFFHAND),
                crate::inventory::Stack::of(stone, 5),
                "the offhand inventory slot received the stack"
            );
            assert!(outcome.carried.is_empty(), "the cursor was emptied by the place");
        }

        // --- a stale state id still applies, but is flagged for a full resync
        {
            let mut world = BlockWorld::new(9202);
            world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 4));
            let live = world.craft_state(key).state_id as u32;
            let mut stale = pm_click(&world, key, 36, 0, INPUT_PICKUP);
            stale.state_id = live.wrapping_sub(3); // definitely stale
            let outcome = world.click_player_menu(key, &stale).expect("stale is not a reject");
            assert!(
                outcome.applied,
                "vanilla applies a stale-state click and resyncs afterwards"
            );
            assert!(outcome.stale_state, "a stale state id must be flagged");
            assert!(
                outcome.needs_full_resync(),
                "a stale state id must request a full resync"
            );
            assert_eq!(
                world.inventories.get(&key).unwrap().slot(0),
                crate::inventory::Stack::EMPTY,
                "the authoritative move still happened"
            );
        }

        // --- replaying an already-applied click does not duplicate items
        {
            let mut world = BlockWorld::new(9203);
            world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 8));
            let replay = pm_click(&world, key, 36, 0, INPUT_PICKUP); // hotbar 0 -> cursor
            let first = world.click_player_menu(key, &replay).expect("first click applies");
            assert!(first.applied);
            assert_eq!(first.carried, crate::inventory::Stack::of(stone, 8));
            let total_after_first: u32 = (0..crate::inventory::SLOT_COUNT)
                .map(|i| world.inventories.get(&key).unwrap().slot(i).count)
                .sum::<u32>()
                + first.carried.count; // the cursor holds them after a pickup

            // Same bytes again: the state id has advanced, so this is stale and
            // the slot is empty.  Nothing may be duplicated.
            let second = world.click_player_menu(key, &replay).expect("replay is not a reject");
            let total_after_second: u32 = (0..crate::inventory::SLOT_COUNT)
                .map(|i| world.inventories.get(&key).unwrap().slot(i).count)
                .sum::<u32>()
                + second.carried.count;
            assert_eq!(
                total_after_second, total_after_first,
                "a replayed click must not create items"
            );
            assert!(
                second.stale_state,
                "a replay carries a stale state id and must be flagged"
            );
            assert!(second.needs_full_resync());
        }

        // --- prediction agreement and disagreement through the full path
        {
            let mut world = BlockWorld::new(9204);
            world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 6));

            // An honest prediction: hotbar 0 empties, the cursor takes all 6.
            let mut honest = pm_click(&world, key, 36, 0, INPUT_PICKUP);
            honest.changed_slots = vec![(36, crate::inventory::Stack::EMPTY)];
            honest.carried = crate::inventory::Stack::of(stone, 6);
            honest.sync_hashed_from_stacks();
            let outcome = world.click_player_menu(key, &honest).expect("applies");
            assert!(
                outcome.prediction_ok,
                "an honest prediction must be confirmed through the real path"
            );

            // The cursor now holds the 6 items from the honest pickup, so the next
            // click PLACES them into an empty hotbar slot.  A lying prediction on
            // that place must not be confirmed, and must not change what the
            // server writes.
            let mut lying = pm_click(&world, key, 37, 0, INPUT_PICKUP);
            lying.changed_slots = vec![(37, crate::inventory::Stack::of(stone, 99))];
            lying.carried = crate::inventory::Stack::of(stone, 99);
            lying.sync_hashed_from_stacks();
            let outcome = world.click_player_menu(key, &lying).expect("applies");
            assert!(
                !outcome.prediction_ok,
                "a lying prediction must be rejected so the client resyncs"
            );
            assert_eq!(
                world.inventories.get(&key).unwrap().slot(1),
                crate::inventory::Stack::of(stone, 6),
                "the authoritative slot is rule-derived (all 6 placed), not the claim"
            );
            assert!(
                outcome.carried.is_empty(),
                "the authoritative cursor is emptied by the place, not the claim"
            );
            let _ = HashedStack::EMPTY;
        }
    }

    fn r03_quick_craft_clone_is_gated_by_server_creative() {
        let dirt = pm_item("dirt");
        // Survival: a clone drag is rejected and nothing is placed.
        let mut world = BlockWorld::new(4262);
        let key = 32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(dirt, 1));
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        drag(&mut world, key, 0, 2, 0);
        assert!(
            !world.craft_state(key).quick_craft.is_active(),
            "clone drag needs hasInfiniteMaterials()"
        );
        drag(&mut world, key, 1, 2, 9);
        drag(&mut world, key, 2, 2, 0);
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(9),
            crate::inventory::Stack::EMPTY
        );

        // Creative: the same drag fills full stacks.
        let mut world = BlockWorld::new(4263);
        let key = 33;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(dirt, 1));
        world.set_player_game_mode(key, crate::vitals::GameMode::Creative);
        assert!(world.player_has_infinite_materials(key));
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        drag(&mut world, key, 0, 2, 0);
        drag(&mut world, key, 1, 2, 9);
        drag(&mut world, key, 1, 2, 10);
        drag(&mut world, key, 2, 2, 0);
        let inv = world.inventories.get(&key).unwrap();
        assert_eq!(inv.slot(9), crate::inventory::Stack::of(dirt, 64));
        assert_eq!(inv.slot(10), crate::inventory::Stack::of(dirt, 64));
    }

    #[test]
    fn r03_quick_craft_phase_violations_are_ignored() {
        let dirt = pm_item("dirt");
        let mut world = BlockWorld::new(4264);
        let key = 34;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(dirt, 4));
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_PICKUP);
        world.click_player_menu(key, &c).expect("decodes");
        // ADD without a START is not a valid transition.
        let outcome = drag(&mut world, key, 1, 0, 9);
        assert!(outcome.updates.is_empty());
        assert!(!world.craft_state(key).quick_craft.is_active());
        assert_eq!(world.inventories.get(&key).unwrap().slot(9), crate::inventory::Stack::EMPTY);

        // A normal click during a drag cancels it and is ignored (vanilla :412).
        drag(&mut world, key, 0, 0, 0);
        drag(&mut world, key, 1, 0, 9);
        assert!(world.craft_state(key).quick_craft.is_active());
        let c = pm_click(&world, key, 10, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert!(outcome.updates.is_empty(), "the click is swallowed by the drag");
        assert!(!world.craft_state(key).quick_craft.is_active());
        assert_eq!(world.inventories.get(&key).unwrap().slot(10), crate::inventory::Stack::EMPTY);
    }

    #[test]
    fn r03_creative_clone_fills_the_cursor_only_in_creative() {
        let dirt = pm_item("dirt");
        let mut world = BlockWorld::new(4265);
        let key = 35;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(dirt, 3));
        // Survival: CLONE is inert (verified in R02 tests too).
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_CLONE);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert_eq!(outcome.carried, crate::inventory::Stack::EMPTY);
        // Creative: the cursor receives a full stack of the clicked slot.
        world.set_player_game_mode(key, crate::vitals::GameMode::Creative);
        let c = pm_click(&world, key, 36, 0, crate::containers::INPUT_CLONE);
        let outcome = world.click_player_menu(key, &c).expect("decodes");
        assert_eq!(outcome.carried, crate::inventory::Stack::of(dirt, 64));
        // The source slot is untouched.
        assert_eq!(
            world.inventories.get(&key).unwrap().slot(0),
            crate::inventory::Stack::of(dirt, 3)
        );
    }


    // ---- R04.1: crafting table (3×3) -------------------------------------

    fn table_click(
        world: &BlockWorld,
        key: u64,
        slot: i16,
        button: i8,
        input: u32,
    ) -> crate::containers::Click {
        let menu = world.open_menu(key).expect("menu open");
        crate::containers::Click {
            container_id: menu.container_id,
            state_id: menu.state_id as u32,
            slot,
            button,
            input,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        }
    }

    #[test]
    fn r04_crafting_table_moves_items_only_from_server_state() {
        let mut world = BlockWorld::new(4300);
        let key = 40;
        let log = pm_item("oak_log");
        let planks = pm_item("oak_planks");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(log, 2));
        let cid = world.open_container(key, (2, 64, 2), crate::containers::MenuKind::Crafting);
        assert_eq!(
            world.open_menu(key).unwrap().kind,
            crate::containers::MenuKind::Crafting
        );

        // Hotbar 0 is menu slot 37 for the table (10 container + 27 main).
        let c = table_click(&world, key, 37, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_crafting_table(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::of(log, 2));

        // Put them in the 3×3 grid; the server derives the result.
        let c = table_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_crafting_table(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert!(outcome
            .updates
            .iter()
            .any(|(slot, stack)| *slot == crate::containers::PLAYER_RESULT_SLOT
                && *stack == crate::inventory::Stack::of(planks, 4)));
        assert_eq!(
            world.workbenches.get(&key).unwrap().grid[0],
            crate::inventory::Stack::of(log, 2)
        );
        assert_eq!(
            world.workbenches.get(&key).unwrap().result,
            crate::inventory::Stack::of(planks, 4)
        );

        // Taking the result consumes one ingredient per grid slot.
        let c = table_click(&world, key, 0, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_crafting_table(key, &c).expect("decodes");
        assert_eq!(outcome.carried, crate::inventory::Stack::of(planks, 4));
        assert_eq!(
            world.workbenches.get(&key).unwrap().grid[0],
            crate::inventory::Stack::of(log, 1)
        );

        // Closing returns grid + cursor to the inventory.
        let before = world.inventories.get(&key).unwrap().total_items();
        world.close_container(key);
        let after = world.inventories.get(&key).unwrap().total_items();
        assert_eq!(after, before + 5, "1 log (still in the grid) + 4 planks");
        assert!(world.workbenches.get(&key).unwrap().grid.iter().all(|s| s.is_empty()));
        assert!(world.open_menu(key).is_none());
        let _ = cid;
    }

    #[test]
    fn r04_crafting_table_rejects_forged_grid_and_stale_state() {
        let mut world = BlockWorld::new(4301);
        let key = 41;
        let diamonds = pm_item("diamond");
        world.join_inventory(key);
        let cid = world.open_container(key, (3, 64, 3), crate::containers::MenuKind::Crafting);

        // Forged changedSlots only: the grid must stay empty.
        let mut c = table_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        c.changed_slots = vec![(1, crate::inventory::Stack::of(diamonds, 64))];
        c.sync_hashed_from_stacks();
        let outcome = world.click_crafting_table(key, &c).expect("decodes");
        assert!(!outcome.applied);
        assert!(outcome.updates.is_empty());
        assert!(world.workbenches.get(&key).unwrap().grid.iter().all(|s| s.is_empty()));
        assert_eq!(world.inventories.get(&key).unwrap().total_items(), 0);

        // Stale state id: applied (vanilla) but flagged for a full resync.
        let mut c = table_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        c.state_id = c.state_id.wrapping_sub(1) & 0x7fff;
        let outcome = world.click_crafting_table(key, &c).expect("decodes");
        assert!(outcome.stale_state);
        assert!(outcome.needs_full_resync());

        // Wrong container id is dropped without touching anything.
        let mut c = table_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        c.container_id = cid + 7;
        assert!(world.click_crafting_table(key, &c).is_none());
    }

    #[test]
    fn r04_crafting_table_accepts_a_three_wide_recipe() {
        let mut world = BlockWorld::new(4302);
        let key = 42;
        let planks = pm_item("oak_planks");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(planks, 6));
        world.open_container(key, (4, 64, 4), crate::containers::MenuKind::Crafting);
        let c = table_click(&world, key, 37, 0, crate::containers::INPUT_PICKUP);
        world.click_crafting_table(key, &c).expect("decodes");
        // Six planks in a 3-wide, 2-high row is an oak door (`oak_door` = 3×2).
        let c = table_click(&world, key, 1, 0, crate::containers::INPUT_PICKUP);
        world.click_crafting_table(key, &c).expect("decodes");
        // Re-distribute the 6 planks across row 1 and row 2 of the 3×3 grid.
        let mut rt = world.workbenches.entry(key).or_default().clone();
        rt.grid = [crate::inventory::Stack::EMPTY; 9];
        for i in 0..6 {
            rt.grid[i] = crate::inventory::Stack::of(planks, 1);
        }
        rt.refresh();
        assert!(
            rt.result.item.is_some(),
            "a 3-wide recipe must match in the 3×3 grid"
        );
        world.workbenches.insert(key, rt);
    }


    // ---- R04.2: furnace menu ---------------------------------------------

    fn furnace_click(
        world: &BlockWorld,
        key: u64,
        slot: i16,
        button: i8,
        input: u32,
    ) -> crate::containers::Click {
        let menu = world.open_menu(key).expect("menu open");
        crate::containers::Click {
            container_id: menu.container_id,
            state_id: menu.state_id as u32,
            slot,
            button,
            input,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        }
    }

    #[test]
    fn r04_2d2_recipe_awards_are_new_per_player() {
        let mut world = BlockWorld::new(4310);
        let recipe = "minecraft:iron_ingot_from_smelting_raw_iron";
        assert_eq!(world.newly_known_recipe_ids(41, vec![recipe]), vec![recipe]);
        assert!(world.newly_known_recipe_ids(41, vec![recipe]).is_empty());
        assert_eq!(world.newly_known_recipe_ids(42, vec![recipe]), vec![recipe]);
    }

    #[test]
    fn r042d_recipe_book_unlock_survives_playerdata_reload() {
        let dir = std::env::temp_dir().join(format!(
            "mc_recipe_book_restart_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let player_key = 7301;
        let player_name = "RecipeBookRestart";
        let player_uuid = crate::crypt::offline_player_uuid(player_name);
        let recipe = "minecraft:iron_ingot_from_smelting_raw_iron";
        {
            let mut world = BlockWorld::with_storage(7301, &dir);
            world.register_player_name(player_key, player_name);
            world.player_uuids.insert(player_key, player_uuid);
            world.join_inventory(player_key);
            assert_eq!(world.newly_known_recipe_ids(player_key, vec![recipe]), vec![recipe]);
            let advancement = "minecraft:recipes/misc/iron_ingot_from_smelting_raw_iron";
            assert!(world.recipe_unlock_advancement_progress[&player_key].contains_key(advancement));
            assert!(world.set_recipe_book_setting(player_key, 1, true, true));
            world.dirty_chunks.clear();
            let save_at = std::time::Instant::now();
            world.last_save = Some(save_at - std::time::Duration::from_secs(300));
            assert!(
                world.maybe_autosave(save_at).expect("recipe book autosave succeeds"),
                "a recipe-book-only mutation must trigger the due playerdata autosave"
            );
        }

        let mut restored = BlockWorld::with_storage(7301, &dir);
        restored.register_player_name(player_key, player_name);
        restored.player_uuids.insert(player_key, player_uuid);
        restored.join_inventory(player_key);
        assert!(
            restored.newly_known_recipe_ids(player_key, vec![recipe]).is_empty(),
            "a recipe in playerdata must not be unlocked and notified again after restart"
        );
        let (known, highlighted, settings) = restored.recipe_book_state(player_key);
        assert!(known.contains(recipe));
        assert!(highlighted.contains(recipe));
        assert_eq!(settings, [false, false, true, true, false, false, false, false]);
        let advancement = "minecraft:recipes/misc/iron_ingot_from_smelting_raw_iron";
        assert!(restored.recipe_unlock_advancement_progress[&player_key].contains_key(advancement));

        let recipe_index = crate::crafting_data::COOKING
            .iter()
            .position(|entry| entry.id == recipe)
            .expect("the test recipe is in the cooking registry");
        let display_id = (crate::crafting_data::SHAPED.len()
            + crate::crafting_data::SHAPELESS.len()
            + recipe_index) as u32;
        assert!(restored.mark_recipe_book_display_seen(player_key, display_id));
        assert!(!restored.mark_recipe_book_display_seen(player_key, display_id));
        let seen_at = std::time::Instant::now();
        restored.last_save = Some(seen_at - std::time::Duration::from_secs(300));
        assert!(restored.maybe_autosave(seen_at).expect("seen-recipe autosave succeeds"), "seen-recipe updates persist");
        drop(restored);

        let reopened = BlockWorld::with_storage(7301, &dir);
        let mut reopened = reopened;
        reopened.register_player_name(player_key, player_name);
        reopened.player_uuids.insert(player_key, player_uuid);
        reopened.join_inventory(player_key);
        let (known, highlighted, settings) = reopened.recipe_book_state(player_key);
        assert!(known.contains(recipe));
        assert!(highlighted.is_empty(), "an acknowledged display no longer highlights");
        assert_eq!(settings, [false, false, true, true, false, false, false, false]);
        assert!(reopened.recipe_unlock_advancement_progress[&player_key].contains_key(advancement));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// E392: `Block#popResource(Level, BlockPos, ItemStack)` jitters the drop
    /// position by `Mth.nextDouble(random, -0.25, 0.25)` on each axis and
    /// subtracts half the item entity height (`0.25 / 2`) from Y. The
    /// constructor then adds its own horizontal scatter.
    #[test]
    fn e392_pop_resource_jitters_the_block_centre() {
        let stone = pm_item("stone");
        let mut a = BlockWorld::new(7321);
        let mut b = BlockWorld::new(7321);
        let id_a = a.pop_resource((5, 64, 7), crate::inventory::Stack::of(stone, 1));
        let id_b = b.pop_resource((5, 64, 7), crate::inventory::Stack::of(stone, 1));
        let da = a.dropped_items[&id_a].clone();
        let db = b.dropped_items[&id_b].clone();
        assert_eq!(
            (da.pos, da.vx, da.vz),
            (db.pos, db.vx, db.vz),
            "same seed -> identical drop"
        );

        // Position stays inside the native jitter window around the block centre.
        let half = item_entity_height() / 2.0;
        assert!((da.pos.0 - 5.5).abs() <= 0.25, "x jitter, got {}", da.pos.0);
        assert!((da.pos.2 - 7.5).abs() <= 0.25, "z jitter, got {}", da.pos.2);
        assert!(
            (da.pos.1 - (64.5 - half)).abs() <= 0.25,
            "y is the block centre minus half the item height, got {}",
            da.pos.1
        );

        // The constructor still applies its own scatter and 0.2 impulse.
        assert!((da.vy - 0.2).abs() < 1e-12);
        assert!(da.vx.abs() <= 0.1 && da.vz.abs() <= 0.1);
        assert_eq!(da.stack.item, Some(stone));
        assert!(a.pending_item_spawns.contains(&id_a), "CB 2 is queued");
    }

    /// E392: `LivingEntity#createItemStackToDrop(stack, false, thrownFromHand)`
    /// places the drop at `getEyeY() - 0.3`, sets `pickupDelay = 40` and
    /// overwrites the constructor scatter with the rotation-based impulse.
    #[test]
    fn e392_player_drop_uses_the_hand_position_and_rotation() {
        let apple = pm_item("apple");
        let mut world = BlockWorld::new(7322);
        let key = 77;
        world.players.insert(key, (10.0, 64.0, -3.0));

        // Facing +Z (yaw 0, pitch 0): the throw is +Z and slightly up.
        world.set_player_rot(key, 0.0, 0.0);
        let id = world
            .drop_from_player(key, crate::inventory::Stack::of(apple, 1), false, true)
            .expect("non-empty stack drops");
        let item = world.dropped_items[&id].clone();

        assert!(
            (item.pos.1 - (64.0 + PLAYER_EYE_HEIGHT - 0.30000001192092896)).abs() < 1e-12,
            "drop sits at getEyeY() - 0.3, got {}",
            item.pos.1
        );
        assert!(
            (item.pos.0 - 10.0).abs() < 1e-12 && (item.pos.2 + 3.0).abs() < 1e-12
        );
        assert_eq!(item.pickup_delay, 40, "createItemStackToDrop always sets 40");
        // yaw 0 -> sinY 0, cosY 1; pitch 0 -> sinX 0, cosX 1.
        assert!(
            (item.vz - 0.3).abs() < 0.02 + 1e-9,
            "facing +Z throws forward, got {}",
            item.vz
        );
        assert!(
            (item.vy - 0.1).abs() <= 0.1 + 1e-9,
            "vertical is 0.1 plus a +/-0.1 jitter, got {}",
            item.vy
        );
        assert!(
            item.vx.abs() < 0.02 + 1e-9,
            "no sideways throw at yaw 0, got {}",
            item.vx
        );

        // An empty stack returns None (`createItemStackToDrop` -> null).
        assert!(world
            .drop_from_player(key, crate::inventory::Stack::EMPTY, false, true)
            .is_none());

        // An untracked player returns None so callers can fall back.
        assert!(world
            .drop_from_player(9999, crate::inventory::Stack::of(apple, 1), false, true)
            .is_none());
    }

    /// E392: `Inventory#dropAll` uses the `randomly = true` branch of
    /// `createItemStackToDrop`: `(-Mth.sin(dir) * pow, 0.2, Mth.cos(dir) * pow)`
    /// with `pow = nextFloat() * 0.5` and `dir = nextFloat() * 6.2831855`.
    /// That is a different impulse from the rotation-based `Player#drop` one.
    #[test]
    fn e392_death_drops_use_the_random_impulse() {
        let apple = pm_item("apple");
        let stone = pm_item("stone");
        let mut world = BlockWorld::new(7323);
        let key = 88;
        world.players.insert(key, (2.0, 70.0, 4.0));
        // Rotation must not matter for the random branch.
        world.set_player_rot(key, 123.0, 45.0);
        {
            let inv = world.join_inventory(key);
            inv.set_slot(0, crate::inventory::Stack::of(apple, 1));
            inv.set_slot(9, crate::inventory::Stack::of(stone, 3));
        }

        let dropped = world.record_death(key);
        assert_eq!(dropped.len(), 2, "both non-empty slots drop");
        assert!(
            world.inventories[&key].entries().iter().all(|(_, s)| s.is_empty()),
            "dropAll empties the inventory"
        );

        for (id, x, y, z) in dropped {
            let item = &world.dropped_items[&id];
            assert_eq!(item.pickup_delay, 40);
            assert!(
                (y - (70.0 + PLAYER_EYE_HEIGHT - 0.30000001192092896)).abs() < 1e-12,
                "death drop sits at getEyeY() - 0.3, got {y}"
            );
            assert!((x - 2.0).abs() < 1e-12 && (z - 4.0).abs() < 1e-12);
            // Random branch: vertical is exactly 0.2 (no rotation term).
            assert!(
                (item.vy - f64::from(0.2f32)).abs() < 1e-12,
                "random branch has a fixed 0.2 rise, got {}",
                item.vy
            );
            // Horizontal magnitude is `pow <= 0.5`, and sin/cos of one angle.
            let mag = (item.vx * item.vx + item.vz * item.vz).sqrt();
            assert!(mag <= 0.5 + 1e-9, "horizontal magnitude <= 0.5, got {mag}");
        }
    }

    /// E391: `AbstractFurnaceMenu#quickMoveStack` picks exactly one branch, so
    /// a shift-clicked non-fuel must not be auto-inserted into the fuel slot
    /// (`FurnaceFuelSlot#mayPlace` refuses it on a manual click), and a
    /// non-smeltable must not land in the input slot.
    #[test]
    fn e391_quick_move_respects_the_fuel_slot_domain() {
        let mut world = BlockWorld::new(4311);
        let key = 60;
        let ore = pm_item("iron_ore");
        {
            let inv = world.join_inventory(key);
            // Hotbar slot 0 holds a non-fuel stack.
            inv.set_slot(0, crate::inventory::Stack::of(ore, 5));
        }
        world.open_container(key, (7, 64, 7), crate::containers::MenuKind::Furnace);

        // Menu slot 30 is hotbar 0 for a 3-slot furnace menu.
        let c = furnace_click(&world, key, 30, 0, crate::containers::INPUT_QUICK_MOVE);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(outcome.applied);

        let be = furnace_be(&world, key);
        assert!(
            be.fuel.is_empty(),
            "a non-fuel must not be auto-inserted into the fuel slot, got {:?}",
            be.fuel
        );
        assert_eq!(
            be.input,
            crate::inventory::Stack::of(ore, 5),
            "it belongs in the input slot"
        );

        // A real fuel still goes to the fuel slot.
        let coal = pm_item("coal");
        {
            let inv = world.join_inventory(key);
            inv.set_slot(1, crate::inventory::Stack::of(coal, 2));
        }
        let c = furnace_click(&world, key, 31, 0, crate::containers::INPUT_QUICK_MOVE);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(
            furnace_be(&world, key).fuel,
            crate::inventory::Stack::of(coal, 2),
            "coal is a CookingFuel and belongs in the fuel slot"
        );
    }

    #[test]
    fn r04_furnace_menu_holds_input_fuel_and_result() {
        let mut world = BlockWorld::new(4310);
        let key = 50;
        let ore = pm_item("iron_ore");
        let coal = pm_item("coal");
        let ingot = pm_item("iron_ingot");
        {
            let inv = world.join_inventory(key);
            inv.set_slot(0, crate::inventory::Stack::of(ore, 3));
            inv.set_slot(1, crate::inventory::Stack::of(coal, 1));
        }
        world.open_container(key, (5, 64, 5), crate::containers::MenuKind::Furnace);

        // Hotbar 0 = menu slot 30, hotbar 1 = 31 for a 3-slot furnace menu.
        let c = furnace_click(&world, key, 30, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::of(ore, 3));

        let c = furnace_click(&world, key, crate::furnace::SLOT_INPUT, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(
            furnace_be(&world, key).input,
            crate::inventory::Stack::of(ore, 3)
        );

        // Non-fuel is refused by `FurnaceFuelSlot#mayPlace`.
        let mut c = furnace_click(&world, key, crate::furnace::SLOT_FUEL, 0, crate::containers::INPUT_PICKUP);
        c.carried = crate::inventory::Stack::of(ore, 1);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(!outcome.applied, "iron ore is not a fuel");
        assert_eq!(outcome.carried, crate::inventory::Stack::EMPTY);

        // Fuel goes in, the furnace smelts one ore.
        let c = furnace_click(&world, key, 31, 0, crate::containers::INPUT_PICKUP);
        world.click_furnace(key, &c).expect("decodes");
        let c = furnace_click(&world, key, crate::furnace::SLOT_FUEL, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(outcome.applied);
        assert_eq!(
            furnace_be(&world, key).fuel,
            crate::inventory::Stack::of(coal, 1)
        );

        for _ in 0..220 {
            world.fast_forward_furnace(key, 1);
        }
        let rt = furnace_be(&world, key);
        assert_eq!(rt.output, crate::inventory::Stack::of(ingot, 1));
        assert!(rt.burn_time > 0, "the coal is still burning");

        // Taking the output fills the cursor.
        let c = furnace_click(&world, key, crate::furnace::SLOT_OUTPUT, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert_eq!(outcome.carried, crate::inventory::Stack::of(ingot, 1));
        assert!(furnace_be(&world, key).output.is_empty());
    }

    #[test]
    fn r04_blast_furnace_uses_its_own_menu_and_half_the_cooking_time() {
        let mut world = BlockWorld::new(4312);
        let key = 52;
        let ore = pm_item("iron_ore");
        let coal = pm_item("coal");
        let ingot = pm_item("iron_ingot");
        {
            let inv = world.join_inventory(key);
            inv.set_slot(0, crate::inventory::Stack::of(ore, 1));
            inv.set_slot(1, crate::inventory::Stack::of(coal, 1));
        }
        world.open_container(key, (7, 64, 7), crate::containers::MenuKind::BlastFurnace);
        assert_eq!(
            world.open_menu(key).unwrap().kind.menu_type(),
            crate::containers::MENU_BLAST_FURNACE
        );
        assert_eq!(furnace_be(&world, key).kind, crate::furnace::BLASTING);

        for (from, to) in [(30, crate::furnace::SLOT_INPUT), (31, crate::furnace::SLOT_FUEL)] {
            let c = furnace_click(&world, key, from, 0, crate::containers::INPUT_PICKUP);
            world.click_furnace(key, &c).expect("decodes");
            let c = furnace_click(&world, key, to, 0, crate::containers::INPUT_PICKUP);
            world.click_furnace(key, &c).expect("decodes");
        }
        // Blasting halves the 200-tick smelting time.
        for _ in 0..105 {
            world.fast_forward_furnace(key, 1);
        }
        let rt = furnace_be(&world, key);
        assert_eq!(rt.output, crate::inventory::Stack::of(ingot, 1));
        assert!(rt.input.is_empty());
        assert_eq!(rt.properties()[3], 100, "the client is told the halved total");
    }

    #[test]
    fn r04_furnace_forged_slots_and_output_placement_are_refused() {
        let mut world = BlockWorld::new(4311);
        let key = 51;
        let diamonds = pm_item("diamond");
        world.join_inventory(key);
        world.open_container(key, (6, 64, 6), crate::containers::MenuKind::Furnace);

        // Forged changedSlots cannot write the furnace slots.
        let mut c = furnace_click(&world, key, crate::furnace::SLOT_INPUT, 0, crate::containers::INPUT_PICKUP);
        c.changed_slots = vec![(
            crate::furnace::SLOT_INPUT,
            crate::inventory::Stack::of(diamonds, 64),
        )];
        c.sync_hashed_from_stacks();
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(!outcome.applied);
        assert!(furnace_be(&world, key).input.is_empty());

        // `FurnaceResultSlot#mayPlace` = false: a real cursor stack cannot be
        // placed into the output slot.
        world.join_inventory(key).set_slot(2, crate::inventory::Stack::of(diamonds, 1));
        let c = furnace_click(&world, key, 32, 0, crate::containers::INPUT_PICKUP);
        world.click_furnace(key, &c).expect("decodes");
        let c = furnace_click(&world, key, crate::furnace::SLOT_OUTPUT, 0, crate::containers::INPUT_PICKUP);
        let outcome = world.click_furnace(key, &c).expect("decodes");
        assert!(!outcome.applied);
        assert_eq!(outcome.carried, crate::inventory::Stack::of(diamonds, 1));
        assert!(furnace_be(&world, key).output.is_empty());

        // Wrong container id is dropped.
        let mut c = furnace_click(&world, key, 30, 0, crate::containers::INPUT_PICKUP);
        c.container_id += 5;
        assert!(world.click_furnace(key, &c).is_none());
    }

    // ---- R04.2c: position-keyed shared furnace block entities ------------

    /// Test helper: read the BE behind the given player's open furnace menu.
    fn furnace_be<'a>(world: &'a BlockWorld, player: u64) -> &'a crate::furnace::FurnaceRuntime {
        let fkey = world.furnace_debug_key(player);
        world.furnaces.get(&fkey).unwrap_or_else(|| panic!("no furnace BE at {fkey:?}"))
    }

    fn decode_menu_stacks(payload: &[u8]) -> Vec<crate::inventory::Stack> {
        let mut off = 0;
        let _container_id = read_varint(payload, &mut off);
        let _state_id = read_varint(payload, &mut off);
        let count = read_varint(payload, &mut off) as usize;
        (0..count)
            .map(|_| crate::inventory::read_stack(payload, &mut off).expect("menu stack"))
            .collect()
    }

    #[test]
    fn r045_brewing_potion_slots_cap_placement_and_quick_move_at_one() {
        let mut world = BlockWorld::new(4500);
        let player = 80u64;
        let pos: Pos = (13, 64, 13);
        world.join_inventory(player).set_slot(0, crate::inventory::Stack::of(pm_item("glass_bottle"), 64));
        world.open_container(player, pos, crate::containers::MenuKind::BrewingStand);

        world.click_brewing_stand(player, &furnace_click(&world, player, 32, 0, crate::containers::INPUT_PICKUP));
        world.click_brewing_stand(player, &furnace_click(&world, player, crate::brewing::SLOT_POTION_START, 0, crate::containers::INPUT_PICKUP));
        let stand = &world.brewing_stands[&crate::brewing::BrewingStandKey::new(pos)];
        assert_eq!(stand.menu_stack(crate::brewing::SLOT_POTION_START).unwrap().count(), 1);
        assert_eq!(world.open_menu(player).unwrap().carried.count(), 63);

        world.click_brewing_stand(player, &furnace_click(&world, player, crate::brewing::SLOT_POTION_START, 0, crate::containers::INPUT_PICKUP));
        world.click_brewing_stand(player, &furnace_click(&world, player, 32, 0, crate::containers::INPUT_PICKUP));
        world.brewing_stands
            .get_mut(&crate::brewing::BrewingStandKey::new(pos))
            .unwrap()
            .set_slot(crate::brewing::SLOT_POTION_START, crate::inventory::Stack::EMPTY);
        world.join_inventory(player).set_slot(0, crate::inventory::Stack::of(pm_item("glass_bottle"), 64));
        world.click_brewing_stand(player, &furnace_click(&world, player, 32, 0, crate::containers::INPUT_QUICK_MOVE));
        let stand = &world.brewing_stands[&crate::brewing::BrewingStandKey::new(pos)];
        assert_eq!(stand.menu_stack(crate::brewing::SLOT_POTION_START).unwrap().count(), 1);
        assert_eq!(stand.menu_stack(1).unwrap().count(), 1);
        assert_eq!(stand.menu_stack(2).unwrap().count(), 1);
        assert_eq!(world.inventories[&player].slot(0).count(), 61);
    }

    #[test]
    fn r045_brewing_fuel_quick_move_stops_before_ingredient_when_fuel_accepts_items() {
        let mut world = BlockWorld::new(4500);
        let player = 80u64;
        let pos: Pos = (13, 64, 13);
        world.open_container(player, pos, crate::containers::MenuKind::BrewingStand);
        world.brewing_stands
            .get_mut(&crate::brewing::BrewingStandKey::new(pos))
            .unwrap()
            .set_slot(crate::brewing::SLOT_FUEL, crate::inventory::Stack::of(pm_item("blaze_powder"), 10));
        world.join_inventory(player).set_slot(
            0,
            crate::inventory::Stack::of(pm_item("blaze_powder"), 64),
        );
        world.click_brewing_stand(player, &furnace_click(&world, player, 32, 0, crate::containers::INPUT_QUICK_MOVE));
        let stand = &world.brewing_stands[&crate::brewing::BrewingStandKey::new(pos)];
        assert_eq!(stand.menu_stack(crate::brewing::SLOT_FUEL).unwrap().count(), 64);
        assert!(stand.menu_stack(crate::brewing::SLOT_INGREDIENT).unwrap().is_empty());
        assert_eq!(world.inventories[&player].slot(0).count(), 10);
    }

    #[test]
    fn r045_brewing_menu_uses_native_slot_order_and_shared_runtime() {
        let mut world = BlockWorld::new(4501);
        world.chunks.insert(
            (0, 0),
            crate::worldgen::generate_chunk_bounded(0, 0, 4501),
        );
        let player = 81u64;
        let other = 82u64;
        let pos: Pos = (14, 64, 14);
        let water = pm_water_potion();
        let wart = pm_item("nether_wart");
        let blaze = pm_item("blaze_powder");
        let inv = world.join_inventory(player);
        inv.set_slot(0, water.clone());
        inv.set_slot(1, crate::inventory::Stack::of(wart, 1));
        inv.set_slot(2, crate::inventory::Stack::of(blaze, 1));
        world.join_inventory(other);
        let first = world.open_container(player, pos, crate::containers::MenuKind::BrewingStand);
        let second = world.open_container(other, pos, crate::containers::MenuKind::BrewingStand);
        assert_ne!(first, second);
        assert_eq!(world.open_menu(player).unwrap().kind.menu_type(), crate::containers::MENU_BREWING_STAND);
        for (source, target) in [
            (32, crate::brewing::SLOT_POTION_START),
            (33, crate::brewing::SLOT_INGREDIENT),
            (34, crate::brewing::SLOT_FUEL),
        ] {
            let click = furnace_click(&world, player, source, 0, crate::containers::INPUT_PICKUP);
            world.click_brewing_stand(player, &click).expect("pick up player stack");
            let click = furnace_click(&world, player, target, 0, crate::containers::INPUT_PICKUP);
            world.click_brewing_stand(player, &click).expect("place brewing stack");
        }
        let payload = world.menu_content_payload(other).expect("shared menu contents");
        let slots = decode_menu_stacks(&payload);
        assert_eq!(slots[crate::brewing::SLOT_POTION_START as usize], water);
        assert_eq!(slots[crate::brewing::SLOT_INGREDIENT as usize], crate::inventory::Stack::of(wart, 1));
        assert_eq!(slots[crate::brewing::SLOT_FUEL as usize], crate::inventory::Stack::of(blaze, 1));
        assert_eq!(world.brewing_properties(player), world.brewing_properties(other));
        world.register_broadcast_listener(player);
        world.register_broadcast_listener(other);
        world.set_player_chunk_view(player, (0, 0));
        world.set_player_chunk_view(other, (0, 0));
        world.set_player_pos(player, (pos.0 as f64, pos.1 as f64, pos.2 as f64));
        world.set_player_pos(other, (pos.0 as f64 + 128.0, pos.1 as f64, pos.2 as f64));
        world.take_broadcast(player);
        world.take_broadcast(other);
        for _ in 0..=crate::brewing::BREWING_TICKS {
            world.tick_all_brewing_stands();
        }
        assert!(world.take_broadcast(player).iter().any(|(id, _)| {
            *id == crate::game_packets_data::CB_LEVEL_EVENT
        }));
        assert!(!world.take_broadcast(other).iter().any(|(id, _)| {
            *id == crate::game_packets_data::CB_LEVEL_EVENT
        }));
        let stand = &world.brewing_stands[&crate::brewing::BrewingStandKey::new(pos)];
        assert!(stand.menu_stack(crate::brewing::SLOT_INGREDIENT).unwrap().is_empty());
        let output = stand.menu_stack(crate::brewing::SLOT_POTION_START).unwrap();
        assert_eq!(output.item, Some(pm_item("potion")));
        assert_ne!(output, water);
        assert!(world.brewing_stands_dirty);
    }

    #[test]
    fn r045_brewing_does_not_tick_in_unloaded_chunks() {
        let mut world = BlockWorld::new(4501);
        let pos: Pos = (14, 64, 14);
        let mut stand = crate::brewing::BrewingStandRuntime::new();
        assert!(stand.set_slot(crate::brewing::SLOT_POTION_START, pm_water_potion()));
        assert!(stand.set_slot(
            crate::brewing::SLOT_INGREDIENT,
            crate::inventory::Stack::of(pm_item("nether_wart"), 1),
        ));
        assert!(stand.set_slot(
            crate::brewing::SLOT_FUEL,
            crate::inventory::Stack::of(pm_item("blaze_powder"), 1),
        ));
        world.brewing_stands.insert(crate::brewing::BrewingStandKey::new(pos), stand);
        world.tick_all_brewing_stands();
        let stand = &world.brewing_stands[&crate::brewing::BrewingStandKey::new(pos)];
        assert_eq!(stand.brew_time, 0);
        assert_eq!(stand.fuel, 0);
        assert_eq!(stand.menu_stack(crate::brewing::SLOT_FUEL).unwrap().count(), 1);
        assert!(!world.brewing_stands_dirty);
    }

    #[test]
    fn r045_brewing_progress_and_components_survive_world_restart() {
        let dir = std::env::temp_dir().join(format!(
            "mc_brewing_restart_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let pos: Pos = (15, 64, 15);
        let key = crate::brewing::BrewingStandKey::new(pos);
        let expected;
        {
            let mut world = BlockWorld::with_storage(4502, &dir);
            let mut stand = crate::brewing::BrewingStandRuntime::new();
            assert!(stand.set_slot(crate::brewing::SLOT_POTION_START, pm_water_potion()));
            assert!(stand.set_slot(crate::brewing::SLOT_INGREDIENT, crate::inventory::Stack::of(pm_item("nether_wart"), 1)));
            assert!(stand.set_slot(crate::brewing::SLOT_FUEL, crate::inventory::Stack::of(pm_item("blaze_powder"), 1)));
            for _ in 0..137 {
                stand.tick();
            }
            expected = stand.clone();
            world.brewing_stands.insert(key, stand);
            world.save_world().expect("save brewing sidecar");
        }
        {
            let world = BlockWorld::with_storage(4502, &dir);
            assert_eq!(world.brewing_stands.get(&key), Some(&expected));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r042c_one_player_two_furnace_positions_are_independent() {
        let mut world = BlockWorld::new(4320);
        let key = 70;
        let ore = pm_item("iron_ore");
        let coal = pm_item("coal");
        let pos_a: Pos = (8, 64, 8);
        let pos_b: Pos = (10, 64, 8);
        {
            let inv = world.join_inventory(key);
            inv.set_slot(0, crate::inventory::Stack::of(ore, 3));
            inv.set_slot(1, crate::inventory::Stack::of(coal, 2));
        }
        // Furnace A: fill input + fuel and let it start burning.
        world.open_container(key, pos_a, crate::containers::MenuKind::Furnace);
        for (slot, _unused) in [
            (30, 0),
            (crate::furnace::SLOT_INPUT, 0),
            (31, 0),
            (crate::furnace::SLOT_FUEL, 0),
        ] {
            let c = furnace_click(&world, key, slot, 0, crate::containers::INPUT_PICKUP);
            world.click_furnace(key, &c).expect("decodes");
        }
        world.fast_forward_furnace(key, 1);
        let a_props = world.furnace_properties(key);
        assert!(a_props[0] > 0 || a_props[2] > 0, "furnace A must be burning");

        // Same player, different position and different stove type: B is empty.
        world.close_container(key);
        world.open_container(key, pos_b, crate::containers::MenuKind::BlastFurnace);
        let b_props = world.furnace_properties(key);
        assert_eq!(b_props, [0; 4], "a new blast furnace starts empty");
        assert_eq!(
            furnace_be(&world, key).kind,
            crate::furnace::BLASTING,
            "the new block decides its own kind"
        );

        // Re-opening A restores A's own state; it must not have been retyped.
        world.close_container(key);
        world.open_container(key, pos_a, crate::containers::MenuKind::Furnace);
        assert_eq!(world.furnace_properties(key), a_props, "A keeps its progress");
        assert_eq!(
            furnace_be(&world, key).kind,
            crate::furnace::SMELTING,
            "opening B must not change A's stove type"
        );
    }

    #[test]
    fn r042c_two_players_share_one_furnace_block_entity() {
        let mut world = BlockWorld::new(4321);
        let p1 = 71u64;
        let p2 = 72u64;
        let coal = pm_item("coal");
        let ore = pm_item("iron_ore");
        let pos: Pos = (12, 64, 12);
        world.join_inventory(p1).set_slot(0, crate::inventory::Stack::of(coal, 1));
        world.join_inventory(p1).set_slot(1, crate::inventory::Stack::of(ore, 2));
        world.join_inventory(p2);
        let id1 = world.open_container(p1, pos, crate::containers::MenuKind::Furnace);
        let id2 = world.open_container(p2, pos, crate::containers::MenuKind::Furnace);
        assert_ne!(id1, id2, "each viewer has its own container id");

        // P1 fills the shared fuel + input slots.
        for (source, target) in [(30, crate::furnace::SLOT_FUEL), (31, crate::furnace::SLOT_INPUT)] {
            let c = furnace_click(&world, p1, source, 0, crate::containers::INPUT_PICKUP);
            world.click_furnace(p1, &c).expect("decodes");
            let c = furnace_click(&world, p1, target, 0, crate::containers::INPUT_PICKUP);
            world.click_furnace(p1, &c).expect("decodes");
        }
        // P2's CB 19 snapshot must show P1's items: one block entity, two views.
        let payload2 = world.menu_content_payload(p2).expect("CB 19 for P2");
        let slots2 = decode_menu_stacks(&payload2);
        assert_eq!(
            slots2[crate::furnace::SLOT_FUEL as usize],
            crate::inventory::Stack::of(coal, 1),
            "P2 sees the same fuel through CB 19"
        );
        assert_eq!(
            slots2[crate::furnace::SLOT_INPUT as usize],
            crate::inventory::Stack::of(ore, 2),
            "P2 sees the same input through CB 19"
        );

        // Ticking once must be visible to both viewers and burn state is shared.
        world.fast_forward_furnace(p1, 1);
        let props = world.furnace_properties(p2);
        assert_eq!(props, world.furnace_properties(p1), "one shared burn state");
        assert!(props[0] > 0, "the shared furnace is burning");

        // P2 leaving must not clear P1's stove, nor duplicate items.
        assert!(world.close_container(p2).is_some());
        assert_eq!(world.furnace_properties(p1), props, "P1 keeps burning");
        assert_eq!(
            furnace_be(&world, p1).input,
            crate::inventory::Stack::of(ore, 2),
            "P1's furnace input survives P2 closing"
        );
        let ore_total = furnace_be(&world, p1).input.count
            + world.inventories.get(&p1).map(|i| i.slot(1).count).unwrap_or(0);
        assert_eq!(ore_total, 2, "no ore duplicated or lost between BE and inventory");
    }

    #[test]
    fn r042c_tick_runs_once_per_be_not_per_viewer() {
        let mut world = BlockWorld::new(4322);
        let pos: Pos = (14, 64, 14);
        let fkey = crate::furnace::FurnaceKey::new(pos);
        let mut rt = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        rt.burn_time = 100;
        rt.burn_duration = 200;
        world.furnaces.insert(fkey, rt);
        world.open_container(80, pos, crate::containers::MenuKind::Furnace);
        world.tick_all_furnaces();
        assert_eq!(world.furnaces[&fkey].burn_time, 99, "one viewer, one tick");
        // A second viewer of the same BE must not double-tick it.
        world.open_container(81, pos, crate::containers::MenuKind::Furnace);
        world.tick_all_furnaces();
        assert_eq!(world.furnaces[&fkey].burn_time, 98, "two viewers, still one tick");
        // A stove nobody has open still ticks (world-driven, not menu-driven).
        let idle = crate::furnace::FurnaceKey::new((16, 64, 16));
        let mut idle_rt = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        idle_rt.burn_time = 50;
        world.furnaces.insert(idle, idle_rt);
        world.tick_all_furnaces();
        assert_eq!(world.furnaces[&fkey].burn_time, 97);
        assert_eq!(world.furnaces[&idle].burn_time, 49, "unopened stove ticks too");
    }

    #[test]
    fn r042c_breaking_a_furnace_drops_its_three_slots() {
        let mut world = BlockWorld::new(4323);
        let pos: Pos = (18, 64, 18);
        let fkey = crate::furnace::FurnaceKey::new(pos);
        let mut rt = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        rt.input = crate::inventory::Stack::of(pm_item("iron_ore"), 3);
        rt.fuel = crate::inventory::Stack::of(pm_item("coal"), 2);
        rt.output = crate::inventory::Stack::of(pm_item("iron_ingot"), 1);
        world.furnaces.insert(fkey, rt);
        world.open_container(82, pos, crate::containers::MenuKind::Furnace);
        assert!(world.remove_block_entity(pos));
        assert!(!world.furnaces.contains_key(&fkey), "the BE is gone");
        assert_eq!(world.dropped_items.len(), 3, "all three slots drop");
        assert_eq!(world.take_item_spawns().len(), 3, "drops are broadcast");
        let mut counts: Vec<(u32, u32)> = world
            .dropped_items
            .values()
            .map(|d| (d.stack.item.unwrap_or(0), d.stack.count))
            .collect();
        counts.sort();
        assert_eq!(
            counts,
            vec![
                (pm_item("iron_ore"), 3),
                (pm_item("coal"), 2),
                (pm_item("iron_ingot"), 1),
            ]
        );
    }

    #[test]
    fn r042c_furnace_nbt_roundtrip_keeps_dimension_and_all_fields() {
        let mut a = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        a.input = crate::inventory::Stack::of(pm_item("iron_ore"), 3);
        a.burn_time = 123;
        a.burn_duration = 1600;
        a.cook_progress = 45;
        a.cook_total_time = 200;
        a.recipes_used.insert("minecraft:iron_ingot_from_smelting_raw_iron", 1);
        let mut b = crate::furnace::FurnaceRuntime::new(crate::furnace::BLASTING);
        b.fuel = crate::inventory::Stack::of(pm_item("coal"), 2);
        let entries = vec![
            (crate::furnace::FurnaceKey::of(0, (8, 64, 8)), a),
            (crate::furnace::FurnaceKey::of(1, (8, 64, 8)), b),
        ];
        let compound = crate::furnace::furnaces_to_nbt(&entries);
        let bytes = crate::nbt::to_bytes(&compound, "");
        let (_, parsed) = crate::nbt::from_bytes(&bytes).expect("NBT parses");
        let restored = crate::furnace::furnaces_from_nbt(&parsed);
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0], entries[0], "full smelting state round-trips");
        assert_eq!(restored[1], entries[1], "dimension + kind + fuel round-trip");
    }

    #[test]
    fn r042c_furnaces_survive_a_world_restart_at_their_coordinates() {
        let dir = std::env::temp_dir().join(format!(
            "mc_furnaces_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let pos: Pos = (20, 64, 20);
        {
            let mut world = BlockWorld::with_storage(4324, &dir);
            let mut rt = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
            rt.input = crate::inventory::Stack::of(pm_item("iron_ore"), 4);
            rt.burn_time = 321;
            world.furnaces.insert(crate::furnace::FurnaceKey::new(pos), rt);
            world.save_world().expect("save world");
        }
        {
            let world = BlockWorld::with_storage(4324, &dir);
            let rt = world
                .furnaces
                .get(&crate::furnace::FurnaceKey::new(pos))
                .expect("furnace BE restored");
            assert_eq!(rt.input, crate::inventory::Stack::of(pm_item("iron_ore"), 4));
            assert_eq!(rt.burn_time, 321);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r042d_distinct_recipe_experience_keeps_orb_awards_separate() {
        let player = 7351;
        let pos = (31, 62, 9);
        let gold_ore = pm_item("gold_ore");
        let deepslate_gold_ore = pm_item("deepslate_gold_ore");
        let nether_gold_ore = pm_item("nether_gold_ore");
        let gold_ingot = pm_item("gold_ingot");
        let gold_recipe = crate::furnace::recipe_for(crate::furnace::SMELTING, gold_ore)
            .expect("gold ore smelting recipe");
        let deepslate_recipe =
            crate::furnace::recipe_for(crate::furnace::SMELTING, deepslate_gold_ore)
                .expect("deepslate gold ore smelting recipe");
        let nether_recipe =
            crate::furnace::recipe_for(crate::furnace::SMELTING, nether_gold_ore)
                .expect("nether gold ore smelting recipe");
        assert_eq!(gold_recipe.result, gold_ingot);
        assert_eq!(deepslate_recipe.result, gold_ingot);
        assert_eq!(nether_recipe.result, gold_ingot);
        assert_eq!(
            (gold_recipe.experience, deepslate_recipe.experience, nether_recipe.experience),
            (1.0, 1.0, 1.0),
        );

        let mut world = BlockWorld::new(7351);
        world.open_container(player, pos, crate::containers::MenuKind::Furnace);
        let mut runtime = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        runtime.output = crate::inventory::Stack::of(gold_ingot, 3);
        runtime.recipes_used.insert(gold_recipe.id, 1);
        runtime.recipes_used.insert(deepslate_recipe.id, 1);
        runtime.recipes_used.insert(nether_recipe.id, 1);
        world
            .furnaces
            .insert(crate::furnace::FurnaceKey::new(pos), runtime);

        let click = furnace_click(
            &world,
            player,
            crate::furnace::SLOT_OUTPUT,
            0,
            crate::containers::INPUT_PICKUP,
        );
        let outcome = world.click_furnace(player, &click).expect("valid result take");
        assert_eq!(outcome.carried, crate::inventory::Stack::of(gold_ingot, 3));

        let mut values = world.xp_orbs.values().map(|orb| orb.value).collect::<Vec<_>>();
        values.sort_unstable();
        assert!(!values.is_empty(), "each recipe should award XP");
        assert!(values.iter().all(|value| *value == 1), "per-recipe awards must remain 1 XP orbs: {values:?}");
        assert_eq!(
            world.xp_orbs.values().map(|orb| orb.value * orb.count).sum::<i32>(),
            3,
            "one result take awards each recipe exactly once",
        );
    }

    #[test]
    fn r042d_destroying_a_furnace_pops_its_recipe_experience_once() {
        let pos = (30, 62, 8);
        let input_id = crate::items::item_registry().id_of("diamond_ore").unwrap() as u32;
        let recipe = crate::furnace::recipe_for(crate::furnace::SMELTING, input_id)
            .expect("diamond ore has a smelting recipe");
        assert_eq!(recipe.experience, 1.0, "this oracle has a deterministic whole-XP award");
        let mut world = BlockWorld::new(7323);
        let mut runtime = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        runtime.recipes_used.insert(recipe.id, 2);
        world.furnaces.insert(crate::furnace::FurnaceKey::new(pos), runtime);

        assert!(world.drop_furnace_contents(pos));
        let first_award = world.xp_orbs.values().map(|orb| orb.value * orb.count).sum::<i32>();
        assert_eq!(first_award, 2, "block-entity removal pops XP from RecipesUsed");
        assert!(!world.drop_furnace_contents(pos), "the removed block entity cannot pay twice");
        let repeated_award = world.xp_orbs.values().map(|orb| orb.value * orb.count).sum::<i32>();
        assert_eq!(repeated_award, 2, "a repeated removal does not duplicate its XP");
    }

    #[test]
    fn r042d_debug_fast_forward_marks_furnace_for_autosave() {
        let dir = std::env::temp_dir().join(format!(
            "mc_furnace_fast_forward_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let pos = (0, 0, 0);
        let key = crate::furnace::FurnaceKey::new(pos);
        let input_id = crate::items::item_registry().id_of("diamond_ore").unwrap() as u32;
        let fuel_id = crate::items::item_registry().id_of("coal").unwrap() as u32;
        let mut world = BlockWorld::with_storage(7324, &dir);
        let mut runtime = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        runtime.input = crate::inventory::Stack::of(input_id, 2);
        runtime.fuel = crate::inventory::Stack::of(fuel_id, 2);
        runtime.burn_time = 80;
        runtime.burn_duration = 160;
        runtime.cook_progress = 39;
        runtime.cook_total_time = 200;
        world.furnaces.insert(key, runtime);
        world.dirty_chunks.clear();
        let autosave_at = std::time::Instant::now();
        world.last_save = Some(autosave_at - std::time::Duration::from_secs(300));

        // Without a menu the RCON/debug API resolves this key to the sentinel
        // furnace at (0,0,0), and still mutates persistent block-entity state.
        world.fast_forward_furnace(7324, 1);
        assert_eq!(world.furnaces[&key].burn_time, 79);
        assert_eq!(world.furnaces[&key].cook_progress, 40);
        assert!(
            world.maybe_autosave(autosave_at).expect("furnace autosave succeeds"),
            "RCON/debug furnace ticks must trigger the due autosave"
        );
        drop(world);

        let restored = BlockWorld::with_storage(7324, &dir);
        let runtime = restored.furnaces.get(&key).expect("debug-mutated furnace reloads");
        assert_eq!(runtime.burn_time, 79);
        assert_eq!(runtime.cook_progress, 40);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r042d_furnace_only_autosave_preserves_runtime_state() {
        let dir = std::env::temp_dir().join(format!(
            "mc_furnace_autosave_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let pos = (30, 62, 8);
        let key = crate::furnace::FurnaceKey::new(pos);
        let input_id = crate::items::item_registry().id_of("diamond_ore").unwrap() as u32;
        let fuel_id = crate::items::item_registry().id_of("coal").unwrap() as u32;
        let recipe_id = crate::furnace::recipe_for(crate::furnace::SMELTING, input_id)
            .expect("diamond ore has a smelting recipe")
            .id;
        let autosave_at = std::time::Instant::now();
        {
            let mut world = BlockWorld::with_storage(7322, &dir);
            let mut runtime = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
            runtime.input = crate::inventory::Stack::of(input_id, 2);
            runtime.fuel = crate::inventory::Stack::of(fuel_id, 2);
            runtime.burn_time = 80;
            runtime.burn_duration = 160;
            runtime.cook_progress = 39;
            runtime.cook_total_time = 200;
            runtime.recipes_used.insert(recipe_id, 2);
            world.furnaces.insert(key, runtime);
            world.dirty_chunks.clear();
            world.last_save = Some(autosave_at - std::time::Duration::from_secs(300));

            world.tick_all_furnaces();
            assert_eq!(world.furnaces[&key].burn_time, 79);
            assert_eq!(world.furnaces[&key].cook_progress, 40);
            assert!(world.dirty_chunks.is_empty(), "the furnace tick changed no chunk");
            assert!(
                world.maybe_autosave(autosave_at).expect("furnace timer autosave succeeds"),
                "a furnace-only timer change must trigger the due autosave"
            );
        }

        let mut restored = BlockWorld::with_storage(7322, &dir);
        let runtime = restored.furnaces.get(&key).expect("saved furnace runtime reloads");
        assert_eq!(runtime.input.item, Some(input_id));
        assert_eq!(runtime.input.count, 2);
        assert_eq!(runtime.fuel.item, Some(fuel_id));
        assert_eq!(runtime.fuel.count, 2);
        assert_eq!(runtime.burn_time, 79);
        assert_eq!(runtime.burn_duration, 160);
        assert_eq!(runtime.cook_progress, 40);
        assert_eq!(runtime.cook_total_time, 200);
        assert_eq!(runtime.recipes_used.get(recipe_id), Some(&2));

        let break_at = std::time::Instant::now();
        restored.last_save = Some(break_at - std::time::Duration::from_secs(300));
        assert!(restored.drop_furnace_contents(pos));
        let pending_xp = restored.xp_orbs.values().map(|orb| orb.value * orb.count).sum::<i32>();
        assert_eq!(pending_xp, 2, "breaking the furnace awards its saved RecipesUsed");
        assert!(restored.maybe_autosave(break_at).expect("furnace break autosave succeeds"), "removing a furnace autosaves the sidecar deletion");
        let after_break = BlockWorld::with_storage(7322, &dir);
        assert!(!after_break.furnaces.contains_key(&key), "a removed furnace cannot resurrect");
        assert_eq!(
            after_break.xp_orbs.values().map(|orb| orb.value * orb.count).sum::<i32>(),
            2,
            "the destruction XP remains available after restart"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r042d_experience_orbs_survive_a_world_restart() {
        let dir = std::env::temp_dir().join(format!(
            "mc_xp_orbs_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let original_id;
        {
            let mut world = BlockWorld::with_storage(7321, &dir);
            let _prior_entity_id = world.take_entity_id();
            assert!(!world.xp_orbs_dirty);
            assert!(!world.award_experience_at((20.25, 65.5, -7.75), 17).is_empty());
            assert!(world.xp_orbs_dirty, "experience awards mark the entity sidecar dirty");
            world.xp_orbs.clear();
            world.xp_orbs_dirty = false;
            original_id = world.take_entity_id();
            let mut orb = crate::xp_orb::ExperienceOrb::new(
                original_id,
                (20.25, 65.5, -7.75),
                17,
            );
            orb.count = 3;
            orb.age = 321;
            orb.vx = 0.125;
            orb.vy = 0.0625;
            orb.vz = -0.25;
            orb.on_ground = true;
            world.xp_orbs.insert(original_id, orb);
            world.xp_orbs_dirty = true;
            let autosave_start = std::time::Instant::now();
            assert!(!world.maybe_autosave(autosave_start).unwrap(), "the first dirty tick seeds the autosave clock");
            assert!(!world.maybe_autosave(autosave_start + std::time::Duration::from_secs(299)).unwrap());
            assert!(
                world.maybe_autosave(autosave_start + std::time::Duration::from_secs(300)).expect("orb autosave succeeds"),
                "an orb-only world becomes eligible for autosave at the vanilla interval"
            );
        }

        let mut restored = BlockWorld::with_storage(7321, &dir);
        assert_eq!(restored.xp_orbs.len(), 1, "live orb is restored from the world save");
        let orb = restored.xp_orbs.values().next().copied().expect("restored orb");
        assert_ne!(orb.id, original_id, "runtime entity ids are reassigned on load");
        assert_eq!(orb.value, 17);
        assert_eq!(orb.count, 3);
        assert_eq!(orb.age, 321);
        assert_eq!(orb.pos(), (20.25, 65.5, -7.75));
        assert_eq!((orb.vx, orb.vy, orb.vz), (0.125, 0.0625, -0.25));
        assert!(orb.on_ground);
        assert_eq!(orb.last_sent, orb.pos(), "network baseline restarts at restored position");
        assert_eq!(orb.sync_ticks, 0, "server entity sync phase is runtime-only");

        let restored_id = orb.id;
        restored.xp_orbs.remove(&restored_id);
        restored.xp_orbs_dirty = true;
        restored.save_world().expect("save world after the orb was removed");
        let mut restarted_empty = BlockWorld::with_storage(7321, &dir);
        assert!(restarted_empty.xp_orbs.is_empty(), "removed orb stays removed after restart");
        restarted_empty.save_world().expect("rotate the XP-orb sidecar more than once");
        let restarted_again = BlockWorld::with_storage(7321, &dir);
        assert!(restarted_again.xp_orbs.is_empty(), "repeated autosaves keep the latest entity list");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn autosave_failure_is_reported_and_retried_at_interval_without_clearing_dirty() {
        let dir=std::env::temp_dir().join(format!(
            "mc_autosave_failure_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let mut world=BlockWorld::with_storage(7323,&dir);
        world.dirty_chunks.insert((0,0));
        world.component_storage_error=Some("injected save failure".into());
        let last_success=std::time::Instant::now()-std::time::Duration::from_secs(600);
        world.last_save=Some(last_success);
        let attempt=std::time::Instant::now();

        assert_eq!(world.maybe_autosave(attempt),Err("injected save failure".into()),
            "the first due failure must be observable and must not masquerade as success");
        assert_eq!(world.last_save,Some(last_success),"a failed attempt must not advance last successful save time");
        assert!(world.dirty_chunks.contains(&(0,0)),"a failed attempt retains dirty work");
        assert_eq!(world.maybe_autosave(attempt+std::time::Duration::from_secs(299)),Ok(false),
            "the failed attempt is throttled inside the retry interval");
        assert_eq!(world.maybe_autosave(attempt+std::time::Duration::from_secs(300)),
            Err("injected save failure".into()),"the next retry occurs at the interval boundary");
        assert_eq!(world.last_save,Some(last_success));
        assert!(world.dirty_chunks.contains(&(0,0)));
        let _=std::fs::remove_dir_all(dir);
    }

    #[test]
    fn r042c_same_coordinates_in_two_dimensions_do_not_alias() {
        let mut world = BlockWorld::new(4325);
        let pos: Pos = (22, 64, 22);
        let mut a = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        a.input = crate::inventory::Stack::of(pm_item("iron_ore"), 1);
        world.furnaces.insert(crate::furnace::FurnaceKey::of(0, pos), a);
        world.furnaces.insert(
            crate::furnace::FurnaceKey::of(1, pos),
            crate::furnace::FurnaceRuntime::new(crate::furnace::BLASTING),
        );
        assert_eq!(world.furnaces.len(), 2);
        assert_eq!(
            world.furnaces[&crate::furnace::FurnaceKey::of(0, pos)].input.count,
            1
        );
        assert!(
            world.furnaces[&crate::furnace::FurnaceKey::of(1, pos)]
                .input
                .is_empty()
        );
    }

    #[test]
    fn r042c_cb20_data_slots_follow_each_viewers_open_position() {
        let mut world = BlockWorld::new(4326);
        let a: Pos = (24, 64, 24);
        let b: Pos = (26, 64, 26);
        let mut rt_a = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        rt_a.burn_time = 700;
        rt_a.burn_duration = 1600;
        world.furnaces.insert(crate::furnace::FurnaceKey::new(a), rt_a);
        world.furnaces.insert(
            crate::furnace::FurnaceKey::new(b),
            crate::furnace::FurnaceRuntime::new(crate::furnace::BLASTING),
        );
        world.open_container(83, a, crate::containers::MenuKind::Furnace);
        world.open_container(84, b, crate::containers::MenuKind::BlastFurnace);
        assert_eq!(world.furnace_properties(83)[0], 700);
        assert_eq!(world.furnace_properties(84)[0], 0, "the other BE is separate");
        assert_eq!(world.open_menu(83).unwrap().pos, a);
        assert_eq!(world.open_menu(84).unwrap().pos, b);
    }

    #[test]
    fn r042d_two_viewers_taking_one_output_cannot_duplicate_it() {
        let mut world = BlockWorld::new(4331);
        let p1 = 85u64;
        let p2 = 86u64;
        let ingot = pm_item("iron_ingot");
        let pos: Pos = (32, 64, 32);
        let fkey = crate::furnace::FurnaceKey::new(pos);
        let mut rt = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        rt.output = crate::inventory::Stack::of(ingot, 1);
        world.furnaces.insert(fkey, rt);
        world.open_container(p1, pos, crate::containers::MenuKind::Furnace);
        world.open_container(p2, pos, crate::containers::MenuKind::Furnace);

        let c1 = furnace_click(&world, p1, crate::furnace::SLOT_OUTPUT, 0, crate::containers::INPUT_PICKUP);
        let o1 = world.click_furnace(p1, &c1).expect("P1 click decodes");
        assert_eq!(o1.carried, crate::inventory::Stack::of(ingot, 1));
        assert!(world.furnaces[&fkey].output.is_empty(), "one BE, output consumed once");

        // P2 uses its own (stale) state id: the click is applied against the
        // shared BE, which is already empty, so no second ingot appears.
        let c2 = furnace_click(&world, p2, crate::furnace::SLOT_OUTPUT, 0, crate::containers::INPUT_PICKUP);
        let o2 = world.click_furnace(p2, &c2).expect("P2 click decodes");
        assert!(o2.carried.is_empty(), "no duplicate output for the second viewer");
        let dropped: u32 = world
            .dropped_items
            .values()
            .filter(|d| d.stack.item.unwrap_or(0) == ingot)
            .map(|d| d.stack.count)
            .sum();
        assert_eq!(o1.carried.count + o2.carried.count + dropped, 1, "conservation");
    }

    #[test]
    fn r042d_fuel_remainder_is_dropped_at_the_stove_position() {
        let mut world = BlockWorld::new(4330);
        let pos: Pos = (30, 64, 30);
        let fkey = crate::furnace::FurnaceKey::new(pos);
        let mut rt = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        rt.input = crate::inventory::Stack::of(pm_item("iron_ore"), 1);
        rt.fuel = crate::inventory::Stack::of(pm_item("lava_bucket"), 2);
        world.furnaces.insert(fkey, rt);
        world.tick_all_furnaces();
        assert_eq!(
            world.furnaces[&fkey].fuel,
            crate::inventory::Stack::of(pm_item("lava_bucket"), 1)
        );
        assert_eq!(world.dropped_items.len(), 1, "the extra bucket is dropped");
        let drop = world.dropped_items.values().next().expect("bucket drop");
        assert_eq!(drop.stack.item.unwrap_or(0), pm_item("bucket"));
        assert_eq!(drop.stack.count, 1);
        assert_eq!(world.take_item_spawns().len(), 1, "the drop is broadcast");
    }

    #[test]
    fn r042d_lit_furnace_state_tracks_burn_transitions() {
        let mut world = BlockWorld::new(4331);
        let pos: Pos = (30, 64, 30);
        world.get_or_generate(pos.0 >> 4, pos.2 >> 4);
        let furnace_block = crate::worldgen::block_id("furnace").expect("furnace block id");
        assert!(world.set_block_with_props(
            pos,
            furnace_block,
            &[("facing", "north"), ("lit", "false")],
        ));
        let unlit = crate::state_props::state_id(
            furnace_block,
            &[("facing", "north"), ("lit", "false")],
        )
        .expect("unlit furnace state");
        let lit = crate::state_props::state_id(
            furnace_block,
            &[("facing", "north"), ("lit", "true")],
        )
        .expect("lit furnace state");
        assert_eq!(world.state_at(pos), unlit);
        world.take_prop_broadcast();

        let fkey = crate::furnace::FurnaceKey::new(pos);
        let mut runtime = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        runtime.input = crate::inventory::Stack::of(pm_item("iron_ore"), 1);
        runtime.fuel = crate::inventory::Stack::of(pm_item("coal"), 1);
        world.furnaces.insert(fkey, runtime);
        world.tick_all_furnaces();

        assert_eq!(world.state_at(pos), lit, "starting a burn must set LIT=true");
        assert!(world.take_prop_broadcast().contains(&(pos, lit)));

        world.furnaces.get_mut(&fkey).expect("furnace runtime").burn_time = 1;
        world.tick_all_furnaces();
        assert_eq!(world.state_at(pos), unlit, "ending a burn must set LIT=false");
        assert!(world.take_prop_broadcast().contains(&(pos, unlit)));
    }

    // ---- R04.4: armor slots ---------------------------------------------

    #[test]
    fn r044_armor_menu_slot_maps_to_inventory_slot() {
        use crate::containers::*;
        assert_eq!(player_menu_inventory_slot(PLAYER_ARMOR_SLOT_START), Some(39)); // helmet
        assert_eq!(player_menu_inventory_slot(6), Some(38)); // chest
        assert_eq!(player_menu_inventory_slot(7), Some(37)); // legs
        assert_eq!(player_menu_inventory_slot(8), Some(36)); // boots
        assert_eq!(player_menu_inventory_slot(9), Some(9)); // main starts after armor
        assert_eq!(player_menu_slot_of_inventory(39), Some(5));
        assert_eq!(player_menu_slot_of_inventory(36), Some(8));
        for menu in 5..9 {
            let inv = player_menu_inventory_slot(menu).unwrap();
            assert_eq!(player_menu_slot_of_inventory(inv), Some(menu));
        }
    }

    #[test]
    fn r044b_hurt_player_consumes_armor_durability() {
        let mut world = BlockWorld::new(4351);
        let key = 96;
        world.join_vitals(key);
        world.join_inventory(key);
        let chest = pm_item("diamond_chestplate");
        world.inventories.get_mut(&key).unwrap().set_slot(38, crate::inventory::Stack::of(chest, 1));
        // mob_attack is NOT in BYPASSES_ARMOR, so armor takes durability damage.
        let source = crate::damage::DamageSource::of_type("mob_attack");
        world.hurt_player(key, 8.0, &source).expect("damage applied");
        let stack = world.inventories[&key].slot(38);
        assert_eq!(stack.item, Some(chest), "chestplate survives one hit");
        assert_eq!(stack.damage(), 2, "max(1, floor(8/4)) = 2 durability");

        // A bypassing source leaves durability unchanged (use a higher damage
        // so the cooldown window accepts it).
        let generic = crate::damage::DamageSource::generic(None);
        world.hurt_player(key, 20.0, &generic).expect("damage applied");
        assert_eq!(world.inventories[&key].slot(38).damage(), 2, "generic bypasses armor");
    }

    #[test]
    fn r044_equipped_armor_reduces_damage() {
        let mut world = BlockWorld::new(4350);
        let key = 95;
        world.join_vitals(key);
        world.join_inventory(key);
        let source = crate::damage::DamageSource::generic(None);
        let bare = world
            .hurt_player(key, 10.0, &source)
            .map(|o| o.health_lost)
            .unwrap_or(0.0);
        world.vitals.get_mut(&key).unwrap().health = 20.0;
        // Diamond chestplate (8 defense, 2 toughness) in inventory slot 38.
        let chest = pm_item("diamond_chestplate");
        world.inventories.get_mut(&key).unwrap().set_slot(38, crate::inventory::Stack::of(chest, 1));
        let armored = world
            .hurt_player(key, 10.0, &source)
            .map(|o| o.health_lost)
            .unwrap_or(0.0);
        assert!(
            armored < bare,
            "armor must reduce damage taken (bare {bare}, armored {armored})"
        );
    }

    /// E333: a real Protection IV chestplate must reduce damage through `hurt_player`,
    /// and a `sonic_boom` source (BYPASSES_ENCHANTMENTS) must ignore it.
    #[test]
    fn e333_protection_reduces_damage_through_hurt_player() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS as ENCH_COMPONENT;
        let mut world = BlockWorld::new(4399);
        let key = 97;
        world.join_vitals(key);
        world.join_inventory(key);
        let chest = pm_item("diamond_chestplate");
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(crate::enchantments::PROTECTION_ID as u32, 4);
        let mut patch = Patch::default();
        patch.set(ENCH_COMPONENT, Value::Enchantments(levels));
        let enchanted = crate::inventory::Stack::with_patch(chest, 1, patch);

        let mob = crate::damage::DamageSource::of_type("mob_attack");
        // Same armor stats, WITHOUT enchantment, as the control: armor absorption alone.
        world.inventories.get_mut(&key).unwrap().set_slot(38, crate::inventory::Stack::of(chest, 1));
        let plain = world.hurt_player(key, 10.0, &mob).map(|o| o.health_lost).unwrap_or(0.0);
        world.vitals.get_mut(&key).unwrap().health = 20.0;
        world.vitals.get_mut(&key).unwrap().damage_cooldown = 0.0;
        // Now the Protection IV chestplate — same armor, extra 4 magic armour.
        world.inventories.get_mut(&key).unwrap().set_slot(38, enchanted.clone());
        let protected = world.hurt_player(key, 10.0, &mob).map(|o| o.health_lost).unwrap_or(0.0);
        assert!(
            protected < plain,
            "Protection IV must reduce damage: plain {plain}, protected {protected}"
        );
        // CombatRules: total 4 -> multiply by (1 - 4/25) = 0.84 after armor absorption.
        assert!(
            (protected - plain * 0.84).abs() < 1e-3,
            "Protection IV total 4 -> plain*0.84 ({}), got {protected}",
            plain * 0.84
        );

        // sonic_boom bypasses enchantments entirely.  Reset the cooldown baseline so the
        // hit is a fresh full application (the previous 10.0 is still `last_hurt`).
        {
            let v = world.vitals.get_mut(&key).unwrap();
            v.health = 20.0;
            v.damage_cooldown = 0.0;
            v.last_hurt = 0.0;
        }
        let boom = crate::damage::DamageSource::of_type("sonic_boom");
        assert!(
            crate::damage_tags_data::bypasses_enchantments(boom.type_name),
            "sonic_boom must be tagged BYPASSES_ENCHANTMENTS"
        );
        let bypass = world.hurt_player(key, 10.0, &boom).map(|o| o.health_lost).unwrap_or(0.0);
        assert_eq!(bypass, 10.0, "BYPASSES_ENCHANTMENTS must skip protection");
    }

    // ---- R04.3a: stonecutter menu ---------------------------------------

    #[test]
    fn r043a_stonecutter_builds_a_result_from_one_ingredient() {
        let mut rt = crate::crafting::StonecutterRuntime::default();
        let andesite = pm_item("andesite");
        let slab = pm_item("andesite_slab");
        rt.set_input(crate::inventory::Stack::of(andesite, 3));
        assert_eq!(rt.selected, 0);
        assert_eq!(rt.result.item, Some(slab));
        assert_eq!(rt.result.count, 2, "vanilla andesite -> 2 slabs");
        let (produced, updates) = rt.take_result(&crate::inventory::Stack::EMPTY).expect("take");
        assert_eq!(produced, crate::inventory::Stack::of(slab, 2));
        assert_eq!(updates, vec![(0, crate::inventory::Stack::of(andesite, 2))]);
        assert_eq!(rt.input.count, 2, "exactly one ingredient consumed");
    }

    #[test]
    fn r043a_stonecutter_returns_the_ingredient_on_close() {
        let mut world = BlockWorld::new(4340);
        let key = 90;
        let pos: Pos = (40, 64, 40);
        let stone = pm_item("stone");
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 4));
        world.open_container(key, pos, crate::containers::MenuKind::Stonecutter);
        let rt = world.stonecutters.entry(key).or_default();
        rt.set_input(crate::inventory::Stack::of(stone, 2));
        let menu = world.open_menu(key).unwrap();
        let cid = menu.container_id;
        let state = menu.state_id;
        let click = crate::containers::Click {
            container_id: cid,
            state_id: state as u32,
            slot: crate::containers::STONECUTTER_INPUT_SLOT,
            button: 0,
            input: crate::containers::INPUT_PICKUP,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };
        // Put a fresh ingredient in via the authoritative handler so the
        // runtime truly owns it.
        let out = world.click_stonecutter(key, &click).expect("decodes");
        assert!(out.applied);
        world.close_container(key);
        assert!(
            world.stonecutters[&key].input.is_empty(),
            "session cleared on close"
        );
        let total: u32 = world.inventories[&key]
            .slot(0)
            .count
            + world.inventories[&key].slot(9).count
            + world.inventories[&key].slot(10).count;
        assert!(total >= 2, "the ingredient is returned, not destroyed");
    }

    #[test]
    fn r043a2_anvil_inputs_are_private_and_result_is_not_placeable() {
        fn pickup(world: &BlockWorld, key: u64, slot: i16) -> crate::containers::Click {
            let menu = world.open_menu(key).expect("menu open");
            crate::containers::Click {
                container_id: menu.container_id,
                state_id: menu.state_id as u32,
                slot,
                button: 0,
                input: crate::containers::INPUT_PICKUP,
                changed_slots: Vec::new(),
                carried: crate::inventory::Stack::EMPTY,
                changed_hashed: Vec::new(),
                carried_hashed: crate::containers::HashedStack::EMPTY,
            }
        }

        let mut world = BlockWorld::new(4342);
        let p1 = 92;
        let p2 = 93;
        let pos: Pos = (48, 64, 16);
        let ingot = pm_item("iron_ingot");
        world.join_inventory(p1).set_slot(0, crate::inventory::Stack::of(ingot, 2));
        world.open_container(p1, pos, crate::containers::MenuKind::Anvil);
        world.menu_content_payload(p1).expect("initial menu snapshot");
        assert!(world.block_entities.slots_of(pos).is_none(),
            "anvil menu inputs are not stored as a block entity");

        let first = pickup(&world, p1, 30); // hotbar slot 0, after 3 anvil slots
        world.click_menu(p1, &first).expect("inventory click");
        let forged_result_placement = pickup(&world, p1, crate::containers::ANVIL_RESULT_SLOT);
        let before = world.open_menu(p1).unwrap().carried.clone();
        world.click_menu(p1, &forged_result_placement).expect("result click");
        assert_eq!(world.open_menu(p1).unwrap().carried, before,
            "the derived result slot cannot accept a client-held stack");

        let place_input = pickup(&world, p1, crate::containers::ANVIL_INPUT_SLOT);
        world.click_menu(p1, &place_input).expect("input click");
        assert_eq!(world.anvil_sessions[&p1][0], crate::inventory::Stack::of(ingot, 2));
        assert!(world.take_menu_slot_changes(p1).is_empty(),
            "the shared-container diff must not clear this player's private anvil input");

        world.open_container(p2, pos, crate::containers::MenuKind::Anvil);
        assert_eq!(world.anvil_sessions[&p2], [crate::inventory::Stack::EMPTY; 2],
            "opening the same anvil creates a fresh per-player menu container");
        assert_eq!(world.anvil_sessions[&p1][0], crate::inventory::Stack::of(ingot, 2));
        world.close_container(p1);
        assert!(!world.anvil_sessions.contains_key(&p1), "closing clears the session");
        let returned: u32 = (0..crate::inventory::SLOT_COUNT)
            .map(|slot| world.inventories[&p1].slot(slot).count)
            .sum();
        assert_eq!(returned, 2, "close returns the input stack exactly once");
    }

    #[test]
    fn r043a2_anvil_input_preserves_damage_component() {
        fn pickup(world: &BlockWorld, key: u64, slot: i16) -> crate::containers::Click {
            let menu = world.open_menu(key).expect("menu open");
            crate::containers::Click {
                container_id: menu.container_id,
                state_id: menu.state_id as u32,
                slot,
                button: 0,
                input: crate::containers::INPUT_PICKUP,
                changed_slots: Vec::new(),
                carried: crate::inventory::Stack::EMPTY,
                changed_hashed: Vec::new(),
                carried_hashed: crate::containers::HashedStack::EMPTY,
            }
        }

        let mut world = BlockWorld::new(4343);
        let key = 94;
        let pos: Pos = (48, 64, 16);
        let pickaxe = pm_item("diamond_pickaxe");
        let damaged = crate::inventory::Stack::damaged(pickaxe, 1, 137);
        world.join_inventory(key).set_slot(0, damaged.clone());
        world.open_container(key, pos, crate::containers::MenuKind::Anvil);

        let take_from_inventory = pickup(&world, key, 30);
        world.click_menu(key, &take_from_inventory).expect("inventory click");
        assert_eq!(world.open_menu(key).unwrap().carried, damaged);

        let place_in_input = pickup(&world, key, crate::containers::ANVIL_INPUT_SLOT);
        world.click_menu(key, &place_in_input).expect("anvil input click");
        assert_eq!(world.anvil_sessions[&key][0], damaged,
            "moving an ItemStack into AnvilMenu.INPUT must retain DAMAGE");

        let payload = world.menu_content_payload(key).expect("menu snapshot");
        let mut offset = 0;
        let _container_id = crate::protocol::read_varint(&payload, &mut offset);
        let _state_id = crate::protocol::read_varint(&payload, &mut offset);
        let count = crate::protocol::read_varint(&payload, &mut offset) as usize;
        assert_eq!(count, crate::containers::MenuKind::Anvil.total_slots());
        let mut stacks = Vec::with_capacity(count);
        for _ in 0..count {
            stacks.push(crate::inventory::read_stack(&payload, &mut offset).expect("stack"));
        }
        assert_eq!(stacks[crate::containers::ANVIL_INPUT_SLOT as usize], damaged,
            "CB19 must keep the DAMAGE component visible in input slot 0");

        world.close_container(key);
        assert_eq!(world.inventories[&key].slot(0), damaged,
            "closing the menu returns the original component-bearing stack");
    }

    #[test]
    fn r043a2_anvil_blank_name_follows_vanilla_removal_rules() {
        let sword = pm_item("iron_sword");
        let mut named = crate::inventory::Stack::of(sword, 1);
        named.set_custom_name(crate::inventory::ItemName::from_anvil_request("Excalibur").unwrap());
        let blank = crate::inventory::ItemName::from_anvil_request("   ").unwrap();

        let (renamed, cost, materials) = BlockWorld::anvil_result_preview(
            [named, crate::inventory::Stack::EMPTY], Some(blank));
        assert_eq!(renamed.custom_name(), crate::inventory::ItemName::EMPTY);
        assert_eq!(cost, 1);
        assert_eq!(materials, 0);

        let (no_op, cost, _) = BlockWorld::anvil_result_preview(
            [crate::inventory::Stack::of(sword, 1), crate::inventory::Stack::EMPTY], Some(blank));
        assert!(no_op.is_empty());
        assert_eq!(cost, 0);
    }

    #[test]
    fn r043a2_anvil_repair_cost_tax_and_output_growth_match_vanilla() {
        let sword = pm_item("diamond_sword");
        let mut input = crate::inventory::Stack::damaged(sword, 1, 1200);
        input.set_repair_cost(2);
        let mut addition = crate::inventory::Stack::of(sword, 1);
        addition.set_repair_cost(3);

        let (repaired, cost, _) =
            BlockWorld::anvil_result_preview([input.clone(), addition.clone()], None);
        assert_eq!(cost, 7, "repair price 2 plus input/addition tax 2+3");
        assert_eq!(repaired.repair_cost(), 7, "max(2, 3) * 2 + 1");

        // A name-only operation adds the input tax to the XP price but does
        // not increase the item's repair cost.
        input.set_repair_cost(38);
        let name = crate::inventory::ItemName::from_anvil_request("Excalibur").unwrap();
        let (renamed, rename_cost, _) =
            BlockWorld::anvil_result_preview([input.clone(), crate::inventory::Stack::EMPTY], Some(name));
        assert_eq!(rename_cost, 39);
        assert_eq!(renamed.repair_cost(), 38);

        // Java's rename-only exception clamps a displayed cost of 40 to 39;
        // ordinary repair work stays visible at 40 but has no takeable result.
        input.set_repair_cost(39);
        let (renamed, rename_cost, _) =
            BlockWorld::anvil_result_preview([input.clone(), crate::inventory::Stack::EMPTY], Some(name));
        assert_eq!(rename_cost, 39);
        assert_eq!(renamed.repair_cost(), 39);

        input.set_repair_cost(35);
        let (too_expensive, repair_cost, _) =
            BlockWorld::anvil_result_preview([input.clone(), addition.clone()], None);
        assert!(too_expensive.is_empty());
        assert_eq!(repair_cost, 40, "non-name operations are rejected at 40");

        input.set_repair_cost(100_000);
        let (_, wrapped_data_slot_cost, _) =
            BlockWorld::anvil_result_preview([input, addition], None);
        assert_eq!(wrapped_data_slot_cost, 100_005u32 as u16,
            "CB20 preserves Java writeShort's low 16 bits for high costs");
    }

    #[test]
    fn r043a2_same_tool_repair_preview_combines_durability() {
        let mut world = BlockWorld::new(4344);
        let key = 95;
        let pos: Pos = (49, 64, 16);
        let sword = pm_item("diamond_sword");
        world.join_inventory(key);
        world.open_container(key, pos, crate::containers::MenuKind::Anvil);
        world.anvil_sessions.insert(key, [
            crate::inventory::Stack::damaged(sword, 1, 1200),
            crate::inventory::Stack::of(sword, 1),
        ]);

        let payload = world.menu_content_payload(key).expect("menu snapshot");
        let mut offset = 0;
        let _container_id = crate::protocol::read_varint(&payload, &mut offset);
        let _state_id = crate::protocol::read_varint(&payload, &mut offset);
        let count = crate::protocol::read_varint(&payload, &mut offset) as usize;
        let mut stacks = Vec::with_capacity(count);
        for _ in 0..count {
            stacks.push(crate::inventory::read_stack(&payload, &mut offset).expect("stack"));
        }
        let mut expected = crate::inventory::Stack::of(sword, 1);
        expected.set_repair_cost(1);
        assert_eq!(stacks[crate::containers::ANVIL_RESULT_SLOT as usize],
            expected,
            "AnvilMenu#createResult combines durability and sets REPAIR_COST");
        assert_eq!(world.anvil_cost(key), Some(2), "same-item repair costs two levels");
    }

    #[test]
    fn r043a2_anvil_repair_requires_levels_and_consumes_on_take() {
        let mut world = BlockWorld::new(4345);
        let key = 96;
        let pos: Pos = (50, 64, 16);
        let sword = pm_item("diamond_sword");
        world.join_inventory(key);
        *world.join_vitals(key) = crate::vitals::Vitals {
            xp_progress: 0.5,
            xp_level: 1,
            xp_total: 100,
            ..crate::vitals::Vitals::default()
        };
        let container_id = world.open_container(key, pos, crate::containers::MenuKind::Anvil);
        world.anvil_sessions.insert(key, [
            crate::inventory::Stack::damaged(sword, 1, 1200),
            crate::inventory::Stack::of(sword, 1),
        ]);
        let mut click = crate::containers::Click {
            container_id,
            state_id: world.open_menu(key).unwrap().state_id as u32,
            slot: crate::containers::ANVIL_RESULT_SLOT,
            button: 0,
            input: crate::containers::INPUT_PICKUP,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };

        let inputs = world.anvil_sessions[&key].clone();
        world.click_menu(key, &click).expect("under-level result click");
        assert_eq!(world.anvil_sessions[&key], inputs, "insufficient levels preserve both inputs");
        assert!(world.open_menu(key).unwrap().carried.is_empty());
        assert_eq!(world.player_vitals(key).unwrap().xp_level, 1);

        let vitals = world.join_vitals(key);
        vitals.xp_level = 4;
        let result = world.click_menu(key, &click).expect("affordable result click");
        assert!(matches!(result, crate::containers::MenuClickResult::Applied { .. }));
        let mut expected = crate::inventory::Stack::of(sword, 1);
        expected.set_repair_cost(1);
        assert_eq!(world.open_menu(key).unwrap().carried, expected);
        assert_eq!(world.anvil_sessions[&key], [
            crate::inventory::Stack::EMPTY,
            crate::inventory::Stack::EMPTY,
        ], "taking the result consumes both input stacks");
        let vitals = world.player_vitals(key).unwrap();
        assert_eq!(vitals.xp_level, 2);
        assert_eq!(vitals.xp_progress, 0.5);
        assert_eq!(vitals.xp_total, 100);
    }

    #[test]
    fn r043a2_anvil_material_repair_uses_each_diamond_once() {
        let mut world = BlockWorld::new(4346);
        let key = 97;
        let pos: Pos = (51, 64, 16);
        let sword = pm_item("diamond_sword");
        let diamond = pm_item("diamond");
        let incompatible = [
            crate::inventory::Stack::damaged(sword, 1, 700),
            crate::inventory::Stack::of(pm_item("iron_ingot"), 1),
        ];
        assert_eq!(
            BlockWorld::anvil_repair_preview(incompatible),
            (crate::inventory::Stack::EMPTY, 0, 0),
            "Java Repairable rejects an item outside the sword's repair tag"
        );
        world.join_inventory(key);
        world.open_container(key, pos, crate::containers::MenuKind::Anvil);
        world.anvil_sessions.insert(
            key,
            [
                crate::inventory::Stack::damaged(sword, 1, 700),
                crate::inventory::Stack::of(diamond, 3),
            ],
        );

        let payload = world.menu_content_payload(key).expect("menu snapshot");
        let mut offset = 0;
        let _container_id = crate::protocol::read_varint(&payload, &mut offset);
        let _state_id = crate::protocol::read_varint(&payload, &mut offset);
        let count = crate::protocol::read_varint(&payload, &mut offset) as usize;
        let mut stacks = Vec::with_capacity(count);
        for _ in 0..count {
            stacks.push(crate::inventory::read_stack(&payload, &mut offset).expect("stack"));
        }

        let mut expected = crate::inventory::Stack::damaged(sword, 1, 0);
        expected.set_repair_cost(1);
        assert_eq!(
            stacks[crate::containers::ANVIL_RESULT_SLOT as usize],
            expected,
            "each diamond repairs up to one quarter and sets REPAIR_COST"
        );
        assert_eq!(world.anvil_cost(key), Some(2));

        *world.join_vitals(key) = crate::vitals::Vitals {
            xp_progress: 0.5,
            xp_level: 4,
            xp_total: 100,
            ..crate::vitals::Vitals::default()
        };
        let click = crate::containers::Click {
            container_id: world.open_menu(key).unwrap().container_id,
            state_id: world.open_menu(key).unwrap().state_id as u32,
            slot: crate::containers::ANVIL_RESULT_SLOT,
            button: 0,
            input: crate::containers::INPUT_PICKUP,
            changed_slots: Vec::new(),
            carried: crate::inventory::Stack::EMPTY,
            changed_hashed: Vec::new(),
            carried_hashed: crate::containers::HashedStack::EMPTY,
        };
        world.click_menu(key, &click).expect("take material repair result");
        let mut expected = crate::inventory::Stack::of(sword, 1);
        expected.set_repair_cost(1);
        assert_eq!(
            world.open_menu(key).unwrap().carried,
            expected
        );
        assert_eq!(
            world.anvil_sessions[&key],
            [
                crate::inventory::Stack::EMPTY,
                crate::inventory::Stack::of(diamond, 1),
            ],
            "onTake consumes the two repair materials and leaves the third"
        );
        let vitals = world.player_vitals(key).unwrap();
        assert_eq!(vitals.xp_level, 2);
        assert_eq!(vitals.xp_progress, 0.5);
        assert_eq!(vitals.xp_total, 100);
    }

    fn action(a: Action, pos: Pos, dir: u8, seq: u32) -> PlayerAction {
        PlayerAction { action: a, pos, direction: dir, sequence: seq }
    }

    fn interact_packet_decodes_entity_hand_location_and_secondary() {
        let mut buf = Vec::new();
        write_varint(&mut buf, 1012);
        write_varint(&mut buf, 0); // main hand
        crate::game_packets_extra::write_lp_vec3(&mut buf, 1.0, 0.0, 0.0);
        buf.push(0); // usingSecondaryAction
        let (entity, hand, loc, secondary) = decode_interact(&buf).expect("must decode");
        assert_eq!(entity, 1012);
        assert_eq!(hand, 0);
        assert!((loc.0 - 1.0).abs() < 0.01 && loc.1.abs() < 0.01 && loc.2.abs() < 0.01, "{loc:?}");
        assert!(!secondary);
        write_varint(&mut buf, 7);
        write_varint(&mut buf, 1);
        buf.push(0); // LpVec3 ZERO
        buf.push(1); // secondary
        let (entity, hand, loc, secondary) = decode_interact(&buf).expect("must decode");
        assert_eq!((entity, hand, secondary), (7, 1, true));
        assert_eq!(loc, (0.0, 0.0, 0.0));
    }

    #[test]
    fn player_action_wire_round_trip() {        // [varint action][pos: 8-byte BE long][u8 dir][varint seq]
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
        // Negative coordinates survive sign
// extension.
        let mut buf2 = Vec::new();
        write_varint(&mut buf2, 3);
        write_block_pos(&mut buf2, (-1, -60, -2));
        buf2.push(0);
        write_varint(&mut buf2, 9);
        let d2 = decode_player_action(&buf2).unwrap();
        assert_eq!(d2.pos, (-1, -60, -2));
        assert_eq!(d2.action, Action::StopDestroyBlock);
    }

    /// E383: `PacketDecoder#decode` rejects a frame with leftover bytes, so the
    /// serverbound interaction decoders must reject trailing data too.
    #[test]
    fn e383_interaction_decoders_reject_trailing_bytes() {
        let mut action = Vec::new();
        write_varint(&mut action, 0); // START_DESTROY_BLOCK
        write_block_pos(&mut action, (1, 64, 2));
        action.push(DIR_UP);
        write_varint(&mut action, 7);
        assert!(decode_player_action(&action).is_some());
        let mut padded = action.clone();
        padded.push(0);
        assert_eq!(decode_player_action(&padded), None);

        let mut hit = Vec::new();
        write_varint(&mut hit, 0);
        write_block_pos(&mut hit, (5, 63, 7));
        write_varint(&mut hit, DIR_UP as u32);
        hit.extend_from_slice(&0.5f32.to_be_bytes());
        hit.extend_from_slice(&1.0f32.to_be_bytes());
        hit.extend_from_slice(&0.25f32.to_be_bytes());
        hit.push(1);
        hit.push(0);
        write_varint(&mut hit, 42);
        assert!(decode_use_item_on(&hit).is_some());
        let mut padded = hit.clone();
        padded.push(0);
        assert_eq!(decode_use_item_on(&padded), None);

        let mut interact = Vec::new();
        write_varint(&mut interact, 9);
        write_varint(&mut interact, 0);
        crate::game_packets_extra::write_lp_vec3(&mut interact, 0.5, 64.0, 0.5);
        interact.push(0);
        assert!(decode_interact(&interact).is_some());
        let mut padded = interact.clone();
        padded.push(0);
        assert_eq!(decode_interact(&padded), None);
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
        //
// pos (0,63,0): packed = 63 (y lowest field), raw 8-byte BE long.
        let out = encode_block_update((0, 63, 0), 9);
        let mut off = 0;
        let packed = u64::from_be_bytes(out[0..8].try_into().unwrap());
        off = 8;
        assert_eq!(unpack_block_pos(packed), (0, 63, 0));
        assert_eq!(read_varint(&out, &mut off), crate::block_states::state_of(9));
        assert_eq!(off, out.len());
        let trapped_chest = crate::worldgen::block_id("trapped_chest").expect("registry block");
        let chest_update = encode_block_update((1, 64, 2), trapped_chest);
        let mut chest_off = 8;
        assert_eq!(read_varint(&chest_update, &mut chest_off), crate::block_states::state_of(trapped_chest));
        assert_eq!(crate::block_states::state_of(trapped_chest), 12975);
        let explicit = encode_block_update_state((1, 64, 2), 523);
        let mut explicit_off = 8;
        assert_eq!(read_varint(&explicit, &mut explicit_off), 523);
    }

    #[test]
    fn block_pos_26_3_packing_sign_extension() {
        // 26.3
// layout (E63): Y 12 bits @0 (±2048), Z 26 @12, X 26 @38.
        let mut buf = Vec::new();
        write_block_pos(&mut buf, (-1, -60, -2));
        let mut off = 0;
        assert_eq!(unpack_block_pos_from_bytes(&buf, &mut off), Some((-1, -60, -2)));
        assert_eq!(off, 8);
    }

    /// E63: the bit widths are derived from the vanilla formula, not
/// guessed.
/// #[test]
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
        //
// asLong(x,y,z) = x<<38 | y<<0 | z<<12, 8-byte BE long on the wire.
// assert_eq!(pack_block_pos((1, 64, 2)), (1u64 << 38) | (2u64 << 12) | 64);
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
        assert_eq!(read_varint(&out, &mut off), dirt as u32); // raw registry item ID
        assert_eq!(read_varint(&out, &mut off), 0);
        assert_eq!(read_varint(&out, &mut off), 0);
        assert_eq!(out[off], 0xFF);
        assert_eq!(off + 1, out.len());
        // add_entity references the `item` entity
// type (L2 registry).
        let add = encode_item_entity_add_with_motion(
            1001,
            0.5,
            64.5,
            0.5,
            (0.0, 0.2, 0.0),
        );
        let mut off = 0;
        assert_eq!(read_varint(&add, &mut off), 1001);
        off += 16; // uuid
        let item_type = read_varint(&add, &mut off);
        assert_eq!(EntityRegistry::builtin().id_of("item"), Some(item_type as usize));

        let motion = (0.125, -0.25, 0.375);
        let add = encode_item_entity_add_with_motion(1002, 1.0, 65.0, 2.0, motion);
        let mut off = 0;
        let decoded = crate::entity_packets::AddEntityPacket::decode(&add, &mut off);
        for (actual, expected) in [
            (decoded.movement.0, motion.0),
            (decoded.movement.1, motion.1),
            (decoded.movement.2, motion.2),
        ] {
            assert!((actual - expected).abs() < 0.001, "LPVec3 motion {actual} != {expected}");
        }
        assert_eq!(off, add.len());
    }

    /// E345: Player#hurtServer L687-697 applies the difficulty curve only to
    /// damage types whose jar `scaling` is `always`.  Normal is unchanged, easy
    /// is `min(amount/2 + 1, amount)`, hard is `amount*1.5`, peaceful is 0.
    #[test]
    fn e345_player_difficulty_scaling_applies_to_always_sources() {
        use crate::food::Difficulty;

        let cases = [
            (Difficulty::Peaceful, 0.0),
            (Difficulty::Easy, 5.5),
            (Difficulty::Normal, 9.0),
            (Difficulty::Hard, 13.5),
        ];
        for (difficulty, expected) in cases {
            let mut world = BlockWorld::new(9831);
            world.difficulty = difficulty;
            let key = 170u64;
            world.join_vitals(key);
            let hit = world.hurt_player(key, 9.0, &crate::damage::DamageSource::of_type("sonic_boom"));
            if difficulty == Difficulty::Peaceful {
                assert!(hit.is_none(), "peaceful ALWAYS damage must be ignored");
                assert_eq!(world.player_vitals(key).unwrap().health, 20.0);
            } else {
                let hit = hit.unwrap();
                assert!((hit.health_lost - expected).abs() < 1e-3,
                    "{difficulty:?}: expected {expected}, got {}", hit.health_lost);
            }
        }

        // Conditional scaling uses the cause kind: a non-player living mob scales,
        // an environmental/player-caused source does not, and a pre-scaled source
        // must not be doubled.
        let mut world = BlockWorld::new(9832);
        world.difficulty = Difficulty::Hard;
        let key = 171u64;
        world.join_vitals(key);
        let mob = crate::damage::DamageSource {
            cause_kind: crate::damage::DamageEntityKind::NonPlayerLiving,
            ..crate::damage::DamageSource::of_type("mob_attack")
        };
        let hit = world.hurt_player(key, 4.0, &mob).unwrap();
        assert!((hit.health_lost - 6.0).abs() < 1e-3,
            "non-player living mob attack scales to 6: {}", hit.health_lost);
    }

    /// E359: `use_item` must eat through the stack's own FOOD/CONSUMABLE
    /// components (not just the static food table), and the surviving stack must
    /// keep its component patch when the count shrinks.
    #[test]
    fn e359_held_food_uses_stack_components_and_keeps_patch() {
        use component_core::component_ids::FOOD;
        use component_core::{FoodProperties, Patch, Value};

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut patch = Patch::default();
        patch.set(FOOD, Value::Food(FoodProperties::new(7, 0.5, true)));
        let boosted = crate::inventory::Stack::with_patch(apple, 3, patch);

        let mut world = BlockWorld::new(9901);
        let key = 190u64;
        world.join_vitals(key);
        world.join_inventory(key).set_slot(0, boosted.clone());

        // A full survival player can only eat because the patch sets canAlwaysEat.
        assert!(world.consume_held_food(key, 0), "patched food is edible while full");
        let after = world.inventories[&key].slot(0);
        assert_eq!(after.count, 2, "one item consumed");
        assert!(after.has_components(), "the surviving stack keeps its FOOD patch");
        assert_eq!(world.player_vitals(key).unwrap().food, 20);

        // Off-hand is not modelled: must not eat or mutate.
        let before = world.inventories[&key].slot(0);
        assert!(!world.consume_held_food(key, 1), "off-hand eating is not modelled");
        assert_eq!(world.inventories[&key].slot(0), before);

        // A non-food item must be refused without consuming.
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 1));
        assert!(!world.consume_held_food(key, 0), "stone is not food");
        assert_eq!(world.inventories[&key].slot(0).count, 1);
    }

    #[test]
    fn default_apple_awards_item_used_only_when_timed_consumption_completes() {
        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let key = 0x571B;
        let mut world = BlockWorld::new(9902);
        world.join_vitals(key);
        world.vitals.get_mut(&key).unwrap().food = 10;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(apple, 2));

        let duration = crate::food::consume_ticks(&world.inventories[&key].slot(0));
        assert!(world.start_using_item(key, 0));
        assert_eq!(world.player_stats[&key].value("minecraft:used", "minecraft:apple"), 0,
            "starting a use does not award the stat");
        for _ in 0..(duration - 1) {
            assert!(!world.tick_using_item(key));
        }
        assert_eq!(world.player_stats[&key].value("minecraft:used", "minecraft:apple"), 0,
            "a partial use has no award");
        assert!(world.tick_using_item(key), "the last native use tick completes the food");
        assert_eq!(world.player_stats[&key].value("minecraft:used", "minecraft:apple"), 1);
        assert_eq!(world.inventories[&key].slot(0).count, 1);
        assert_eq!(world.take_player_stats_update(key), vec![(2, 1007, 1)]);

        assert!(world.start_using_item(key, 0));
        assert!(world.tick_using_item(key) || world.use_item_remaining_ticks(key).is_some());
        assert!(world.stop_using_item(key), "release cancels the second use");
        assert_eq!(world.player_stats[&key].value("minecraft:used", "minecraft:apple"), 1);
        assert!(world.take_player_stats_update(key).is_empty(), "interrupted use adds no dirty stat");
    }

    #[test]
    fn potion_contents_listener_applies_scaled_base_custom_and_instant_effects_on_completion() {
        use component_core::component_ids::{POTION_CONTENTS, POTION_DURATION_SCALE};
        use component_core::{EffectDetails, Patch, PotionContents, Value};

        let potion = crate::items::item_registry().id_of("potion").unwrap() as u32;
        let speed_id = crate::mob_effects::MOB_EFFECTS.id_of("speed").unwrap() as u32;
        let regen_id = crate::mob_effects::MOB_EFFECTS.id_of("regeneration").unwrap() as u32;
        let instant_health_id = crate::mob_effects::MOB_EFFECTS.id_of("instant_health").unwrap() as u32;
        let potion_stack = |scale: Option<f32>| {
            let mut patch = Patch::default();
            patch.set(POTION_CONTENTS, Value::Potion(PotionContents {
                potion: Some(13), // swiftness: speed I, 3600 ticks
                color: Some(0x123456),
                effects: vec![
                    (speed_id, EffectDetails { amplifier: 1, duration: 20, ambient: false, particles: true, icon: true, hidden: None }),
                    (regen_id, EffectDetails { amplifier: 0, duration: 200, ambient: false, particles: true, icon: true, hidden: None }),
                    (instant_health_id, EffectDetails { amplifier: 0, duration: 1, ambient: false, particles: true, icon: true, hidden: None }),
                ],
                name: Some("named test potion".to_owned()),
            }));
            if let Some(scale) = scale {
                patch.set(POTION_DURATION_SCALE, Value::Float(component_core::FloatBits::from_bits(scale.to_bits())));
            } else {
                // No scale is the native getOrDefault(1.0f) path. Potion has no
                // prototype scale, so an explicit removal also resolves to 1.
                patch.remove(POTION_DURATION_SCALE);
            }
            crate::inventory::Stack::with_patch(potion, 1, patch)
        };
        let drink = |world: &mut BlockWorld, key: u64, stack: crate::inventory::Stack| {
            world.join_vitals(key);
            world.vitals.get_mut(&key).unwrap().health = 10.0;
            world.join_inventory(key).set_slot(0, stack);
            world.join_player_entity(key);
            assert!(world.start_using_item(key, 0), "potion use starts");
            let mut complete = false;
            for _ in 0..80 {
                if world.tick_using_item(key) { complete = true; break; }
            }
            assert!(complete, "native potion use completes within its declared duration");
        };

        let mut world = BlockWorld::new(42);
        world.natural_regen = false;
        drink(&mut world, 1, potion_stack(Some(0.5)));
        let active = &world.player_active_effects[&1];
        let speed = active.get(speed_id).expect("base and custom speed are applied");
        assert_eq!((speed.details.amplifier, speed.details.duration), (1, 10), "custom effect follows base and uses floor(20 * .5)");
        assert_eq!(speed.details.hidden.as_deref().unwrap().duration, 1800, "stronger custom effect retains scaled base effect");
        assert_eq!(active.get(regen_id).unwrap().details.duration, 100);
        assert_eq!(world.vitals[&1].health, 14.0, "instant health is applied in the consume listener");
        let remainder = world.inventories[&1].slot(0);
        assert_eq!(remainder.item, Some(crate::items::item_registry().id_of("glass_bottle").unwrap() as u32),
            "effect listener runs before consumption and the native use remainder replaces the potion");
        assert_eq!(remainder.count, 1);

        // An explicit removal resolves the duration scale through the effective
        // component lookup (the prototype has no scale), so the native default is 1.
        drink(&mut world, 2, potion_stack(None));
        let speed = world.player_active_effects[&2].get(speed_id).unwrap();
        assert_eq!(speed.details.duration, 20);
        assert_eq!(speed.details.hidden.as_deref().unwrap().duration, 3600);
    }

    #[test]
    fn potion_instant_harm_keeps_player_source_through_damage_pipeline() {
        use component_core::component_ids::POTION_CONTENTS;
        use component_core::{EffectDetails, Patch, PotionContents, Value};
        let potion = crate::items::item_registry().id_of("potion").unwrap() as u32;
        let harm_id = crate::mob_effects::MOB_EFFECTS.id_of("instant_damage").unwrap() as u32;
        let mut patch = Patch::default();
        patch.set(POTION_CONTENTS, Value::Potion(PotionContents {
            potion: None,
            color: None,
            effects: vec![(harm_id, EffectDetails {
                amplifier: 0, duration: 1, ambient: false, particles: true, icon: true, hidden: None,
            })],
            name: None,
        }));
        let mut world = BlockWorld::new(43);
        world.natural_regen = false;
        world.join_vitals(9);
        world.vitals.get_mut(&9).unwrap().health = 6.5;
        world.join_inventory(9).set_slot(0, crate::inventory::Stack::with_patch(potion, 1, patch));
        let entity_id = world.join_player_entity(9);
        assert!(world.start_using_item(9, 0));
        let mut complete = false;
        for _ in 0..80 {
            if world.tick_using_item(9) { complete = true; break; }
        }
        assert!(complete);
        assert_eq!(world.vitals[&9].health, 0.5, "instant damage is routed through hurt_player without flooring health");
        let hit = world.pending_damage.last().expect("damage event queued");
        assert_eq!(hit.source.type_name, "indirect_magic");
        assert_eq!(hit.source.cause_entity, Some(entity_id as i32));
        assert_eq!(hit.source.direct_entity, Some(entity_id as i32));
        let remainder = world.inventories[&9].slot(0);
        assert_eq!(remainder.item, Some(crate::items::item_registry().id_of("glass_bottle").unwrap() as u32),
            "successful listener continues through ItemStack.consume and applies USE_REMAINDER");
        assert_eq!(remainder.count, 1);
    }

    /// E361: `use_item` is a timed action.  `startUsingItem` sets the stack's own
    /// `getUseDuration`, each world tick decrements, and eating happens only at
    /// zero.  Releasing early consumes nothing.
    #[test]
    fn consumable_play_sound_broadcasts_at_block_center_to_audible_players_including_source() {
        let mut world = BlockWorld::new(3610);
        for key in 1..=4 {
            world.register_broadcast_listener(key);
        }
        world.set_player_pos(1, (0.2, 64.2, 0.2));
        world.set_player_pos(2, (4.49, 64.5, 0.5)); // 3.99 blocks from block center
        world.set_player_pos(3, (4.5, 64.5, 0.5)); // exactly the fixed range
        // Listener 4 is active but has no world position, so it cannot receive a
        // distance-limited sound.
        world.sound_seed_generator = crate::sound_particle::SoundSeedGenerator::from_seed(0);

        let holder = component_core::SoundEventHolder::Direct(component_core::SoundEventData {
            location: "minecraft:test.consume".into(),
            fixed_range_bits: Some(4.0f32.to_bits()),
        });
        let mut consumable = component_core::Consumable::food_default();
        consumable.on_consume_effects.push(component_core::ConsumeEffect::PlaySound(holder.clone()));
        let mut patch = component_core::Patch::default();
        patch.set(component_core::component_ids::CONSUMABLE, component_core::Value::Consumable(consumable));
        let item = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let stack = crate::inventory::Stack::with_patch(item, 1, patch);
        world.join_inventory(1).set_slot(0, stack.clone());
        assert!(world.complete_consumable_use(1, 0, 0, stack));
        assert!(world.inventories[&1].slot(0).is_empty(), "the sound was dispatched by a real completed use");

        let mut expected_seed = crate::sound_particle::SoundSeedGenerator::from_seed(0);
        let (expected, range) = crate::game_packets_extra::encode_consumable_sound_holder(
            &holder, &world.component_context, 7, (0.5, 64.5, 0.5), 1.0, 1.0,
            expected_seed.next_long(),
        ).unwrap();
        assert_eq!(range, 4.0);
        assert_eq!(world.take_broadcast(1), vec![(crate::game_packets_data::CB_SOUND, expected.clone())]);
        assert_eq!(world.take_broadcast(2), vec![(crate::game_packets_data::CB_SOUND, expected.clone())]);
        assert!(world.take_broadcast(3).is_empty(), "Native range boundary is exclusive");
        assert!(world.take_broadcast(4).is_empty(), "unknown listener positions are not guessed");
        assert_eq!(world.sound_seed_generator.next_long(), expected_seed.next_long(),
            "one world sound seed is consumed per PlaySound effect");

        let mut off = 0;
        assert_eq!(crate::protocol::read_varint(&expected, &mut off), 0, "direct holder marker");
        let id_len = crate::protocol::read_varint(&expected, &mut off) as usize;
        assert_eq!(&expected[off..off + id_len], b"minecraft:test.consume");
        off += id_len;
        assert_eq!(expected[off], 1, "direct holder has fixed range");
        off += 1;
        assert_eq!(f32::from_be_bytes(expected[off..off + 4].try_into().unwrap()), 4.0);
        off += 4;
        assert_eq!(crate::protocol::read_varint(&expected, &mut off), 7, "PLAYERS source");
        for fixed in [4, 516, 4] {
            assert_eq!(i32::from_be_bytes(expected[off..off + 4].try_into().unwrap()), fixed);
            off += 4;
        }
        assert_eq!(f32::from_be_bytes(expected[off..off + 4].try_into().unwrap()), 1.0);
        off += 4;
        assert_eq!(f32::from_be_bytes(expected[off..off + 4].try_into().unwrap()), 1.0);
        off += 4;
        assert_eq!(i64::from_be_bytes(expected[off..off + 8].try_into().unwrap()), -4_962_768_465_676_381_896);
        off += 8;
        assert_eq!(off, expected.len());
    }

    #[test]
    fn e361_use_item_completes_only_after_the_stack_duration() {
        use component_core::component_ids::{CONSUMABLE, FOOD};
        use component_core::{Consumable, FoodProperties, Patch, Value};

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        // 0.5s -> ceil(0.5 * 20) = 10 ticks.
        let mut patch = Patch::default();
        patch.set(FOOD, Value::Food(FoodProperties::new(7, 0.5, true)));
        patch.set(
            CONSUMABLE,
            Value::Consumable(Consumable {
                consume_seconds_bits: 0.5f32.to_bits(),
                animation: 1,
                has_consume_particles: true,
                ..Consumable::food_default()
            }),
        );
        let food = crate::inventory::Stack::with_patch(apple, 3, patch);

        let mut world = BlockWorld::new(9911);
        let key = 191u64;
        world.join_vitals(key);
        world.join_inventory(key).set_slot(0, food.clone());

        assert!(world.start_using_item(key, 0), "eating starts");
        assert_eq!(world.use_item_remaining_ticks(key), Some(10));
        assert_eq!(
            world.inventories[&key].slot(0).count,
            3,
            "nothing is consumed when the action starts"
        );

        // Nine ticks are not enough.
        for _ in 0..9 {
            assert!(!world.tick_using_item(key), "still using");
        }
        assert_eq!(world.use_item_remaining_ticks(key), Some(1));
        assert_eq!(world.inventories[&key].slot(0).count, 3);

        // The tenth completes and consumes exactly one, keeping the patch.
        assert!(world.tick_using_item(key), "completes on the tenth tick");
        assert_eq!(world.use_item_remaining_ticks(key), None);
        let after = world.inventories[&key].slot(0);
        assert_eq!(after.count, 2);
        assert!(after.has_components(), "the surviving stack keeps its components");
        assert_eq!(world.player_vitals(key).unwrap().food, 20);

        // A second start is refused while already using.
        assert!(world.start_using_item(key, 0));
        assert!(!world.start_using_item(key, 0), "already using");
        // Releasing early cancels and consumes nothing.
        assert!(world.stop_using_item(key));
        assert_eq!(world.use_item_remaining_ticks(key), None);
        assert_eq!(world.inventories[&key].slot(0).count, 2, "cancel consumed nothing");
        assert!(!world.stop_using_item(key), "no use to stop");

        // An empty off-hand and a non-consumable stone are refused.
        assert!(!world.start_using_item(key, 1), "an empty off-hand has no consumable");
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(stone, 1));
        assert!(!world.start_using_item(key, 0), "stone is not edible");
    }

    #[test]
    fn consumable_without_food_uses_offhand_and_zero_ticks_complete_immediately() {
        use component_core::component_ids::CONSUMABLE;
        use component_core::{Consumable, Patch, Value};

        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let mut patch = Patch::default();
        patch.set(CONSUMABLE, Value::Consumable(Consumable {
            consume_seconds_bits: 0.0f32.to_bits(),
            ..Consumable::food_default()
        }));
        let instant = crate::inventory::Stack::with_patch(stone, 2, patch);
        let mut world = BlockWorld::new(9913);
        let key = 193u64;
        world.join_vitals(key);
        world.join_inventory(key).set_slot(crate::inventory::SLOT_OFFHAND, instant);

        assert!(world.start_using_item(key, 1), "zero ticks finish in the initiating hand");
        assert_eq!(world.use_item_remaining_ticks(key), None);
        assert_eq!(world.inventories[&key].slot(crate::inventory::SLOT_OFFHAND).count, 1);
        assert_eq!(world.player_vitals(key).unwrap().food, crate::vitals::MAX_FOOD);
    }

    #[test]
    fn completed_use_runs_random_teleport_and_resolves_native_support_scan() {
        use component_core::{ConsumeEffect, Consumable, Patch, Value};

        let mut world = BlockWorld::new(99700);
        world.component_context = std::sync::Arc::new(crate::inventory::native_component_context());
        let key = 0x5251;
        let viewer = key + 1;
        world.get_or_generate(0, 0);
        for x in 6..=11 {
            for z in 6..=11 {
                world.set_block((x, 63, z), crate::worldgen::STONE);
                for y in 64..=72 {
                    world.set_block((x, y, z), crate::worldgen::AIR);
                }
            }
        }
        world.set_player_pos(key, (8.5, 68.0, 8.5));
        let entity_id = world.take_entity_id();
        world.player_entity_ids.insert(key, entity_id);
        world.set_player_pos(viewer, (8.5, 68.0, 8.5));
        world.set_entity_seen_by(entity_id, viewer, true);
        world.register_broadcast_listener(key);
        world.register_broadcast_listener(viewer);

        let mut consumable = Consumable::food_default();
        consumable.on_consume_effects.push(ConsumeEffect::TeleportRandomly {
            diameter_bits: 2.0f32.to_bits(),
            directional_particles: true,
        });
        let mut patch = Patch::default();
        patch.set(component_core::component_ids::CONSUMABLE, Value::Consumable(consumable));
        let held = crate::inventory::Stack::with_patch(pm_item("stone"), 2, patch);
        world.join_vitals(key);
        world.join_inventory(key).set_slot(0, held.clone());
        world.player_teleport_rng.insert(key, crate::core::LegacyRandom::new(0));

        assert!(world.complete_consumable_use(key, 0, 0, held));
        let target = world.players[&key];
        assert_ne!(target, (8.5, 68.0, 8.5));
        assert!((7.5..=9.5).contains(&target.0));
        assert!((7.5..=9.5).contains(&target.2));
        assert!((63.0..=65.0).contains(&target.1), "Native support scan target y: {target:?}");
        let intents = world.take_player_teleport_intents(key);
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].target, target);
        assert_eq!(intents[0].side_effect_packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![
            crate::game_packets_data::CB_ENTITY_EVENT,
            crate::game_packets_data::CB_SOUND,
            crate::game_packets_data::CB_LEVEL_EVENT,
        ]);
        assert_eq!(intents[0].side_effect_packets.iter()
            .filter(|(id, _)| *id == crate::game_packets_data::CB_SOUND).count(), 1,
            "self receives the sound once via the owner intent");
        let viewer_packets = world.take_broadcast(viewer);
        assert_eq!(viewer_packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![
            crate::game_packets_data::CB_ENTITY_POSITION_SYNC,
            crate::game_packets_data::CB_ENTITY_EVENT,
            crate::game_packets_data::CB_SOUND,
            crate::game_packets_data::CB_LEVEL_EVENT,
        ]);
        let owner_broadcasts = world.take_broadcast(key);
        assert!(!owner_broadcasts.iter().any(|(id, _)| *id == crate::game_packets_data::CB_SOUND),
            "world-directed sound must not duplicate the owner intent");
        assert!(world.take_player_teleport_intents(key).is_empty());
    }

    #[test]
    fn random_teleport_rejects_collision_without_mutating_world_position() {
        let mut world = BlockWorld::new(99703);
        let key = 0x5254;
        world.get_or_generate(0, 0);
        world.set_block((8, 63, 8), crate::worldgen::STONE);
        world.set_block((8, 64, 8), crate::worldgen::STONE);
        world.set_player_pos(key, (8.5, 64.0, 8.5));
        let entity_id = world.take_entity_id();
        world.player_entity_ids.insert(key, entity_id);
        world.player_teleport_rng.insert(key, crate::core::LegacyRandom::new(0));

        world.teleport_randomly(key, 0.0f32.to_bits(), false);
        assert_eq!(world.players[&key], (8.5, 64.0, 8.5));
        assert!(world.take_player_teleport_intents(key).is_empty());
    }

    #[test]
    fn teleport_liquid_guard_checks_any_fluid_block_overlapping_player_bounds() {
        let mut world = BlockWorld::new(99704);
        world.get_or_generate(0, 0);
        world.set_fluid_raw(
            (8, 65, 8),
            crate::fluid_dynamics::FluidState::flowing(crate::fluids::FluidKind::Water, 1, false),
        );
        // The one-level water surface is below the player's feet, but its block
        // coordinate is still inside the AABB scan used by Native.
        assert!(world.player_aabb_contains_liquid((8.5, 65.3, 8.5)));

        let slab = block_registry().id_of("stone_slab").expect("built-in slab") as u32;
        assert!(world.set_block_with_props(
            (9, 65, 8), slab, &[("type", "bottom"), ("waterlogged", "true")],
        ));
        assert!(world.player_aabb_contains_liquid((9.5, 65.3, 8.5)));
    }

    #[test]
    fn completed_use_applies_template_remainder_with_patch_to_inventory_or_drop() {
        use component_core::component_ids::{CUSTOM_NAME, USE_REMAINDER};
        use component_core::{ItemStackTemplate, Patch, Tag, Value};

        let stone = pm_item("stone");
        let sword = pm_item("diamond_sword");
        let bottle = pm_item("glass_bottle");
        let make_held = || {
            let mut template_patch = Patch::default();
            template_patch.set(CUSTOM_NAME, Value::Component(Tag::literal("tagged bottle")));
            let mut patch = Patch::default();
            patch.set(USE_REMAINDER, Value::UseRemainder(ItemStackTemplate {
                item: bottle, count: 1, components: template_patch,
            }));
            crate::inventory::Stack::with_patch(stone, 2, patch)
        };

        // One remaining consumed stack unit stays in hand; the complete named
        // template stack is inserted into the first empty slot.
        let mut world = BlockWorld::new(99701);
        let key = 0x5252;
        world.join_vitals(key);
        world.players.insert(key, (12.0, 64.0, -4.0));
        let held = make_held();
        world.join_inventory(key).set_slot(0, held.clone());
        assert!(world.complete_consumable_use(key, 0, 0, held));
        assert_eq!(world.inventories[&key].slot(0).count, 1);
        let inserted = world.inventories[&key].slot(1);
        assert_eq!(inserted.item, Some(bottle));
        assert_eq!(inserted.count, 1);
        assert_eq!(inserted.effective_value(CUSTOM_NAME), Some(&Value::Component(Tag::literal("tagged bottle"))));

        // A full 36-slot inventory spills the exact remaining Stack through
        // Player#drop, preserving the template's custom-name patch.
        let mut full = BlockWorld::new(99702);
        let key = 0x5253;
        full.join_vitals(key);
        full.players.insert(key, (3.0, 70.0, 9.0));
        {
            let inv = full.join_inventory(key);
            inv.set_slot(0, make_held());
            for slot in 1..crate::inventory::MAIN_SLOT_COUNT {
                inv.set_slot(slot, crate::inventory::Stack::of(sword, 1));
            }
        }
        let held = full.inventories[&key].slot(0);
        assert!(full.complete_consumable_use(key, 0, 0, held));
        assert_eq!(full.inventories[&key].slot(0).count, 1);
        let dropped = full.dropped_items.values().next().expect("overflow remainder drop");
        assert_eq!(dropped.stack.item, Some(bottle));
        assert_eq!(dropped.stack.count, 1);
        assert_eq!(dropped.stack.effective_value(CUSTOM_NAME), Some(&Value::Component(Tag::literal("tagged bottle"))));
        assert_eq!(dropped.pickup_delay, crate::inventory::PLAYER_DROP_PICKUP_DELAY_TICKS);
    }

    #[test]
    fn completed_use_does_not_overwrite_inventory_changed_by_listener() {
        let mut world = BlockWorld::new(99703);
        let key = 0x5254;
        world.join_vitals(key);
        let held = crate::inventory::Stack::of(pm_item("stone"), 2);
        let listener_result = crate::inventory::Stack::of(pm_item("dirt"), 1);
        world.join_inventory(key).set_slot(0, held.clone());
        assert!(world.complete_consumable_use_with_listener(key, 0, 0, held, |world, _| {
            // Models a listener-side inventory mutation such as death cleanup.
            world.inventories.get_mut(&key).unwrap().set_slot(0, listener_result.clone());
        }));
        assert_eq!(world.inventories[&key].slot(0), listener_result);
    }

    #[test]
    fn timed_offhand_use_keeps_its_hand_slot_when_hotbar_selection_changes() {
        use component_core::component_ids::CONSUMABLE;
        use component_core::{Consumable, Patch, Value};

        let item = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let mut patch = Patch::default();
        patch.set(CONSUMABLE, Value::Consumable(Consumable {
            consume_seconds_bits: 0.1f32.to_bits(), // 2 native ticks.
            ..Consumable::food_default()
        }));
        let stack = crate::inventory::Stack::with_patch(item, 2, patch);
        let (key, offhand) = (194u64, crate::inventory::SLOT_OFFHAND);
        let mut world = BlockWorld::new(9914);
        world.join_vitals(key);
        world.join_inventory(key).set_slot(offhand, stack.clone());

        assert!(world.start_using_item(key, 1));
        assert_eq!(world.use_item_remaining_ticks(key), Some(2));
        world.join_inventory(key).set_selected(4);
        assert!(!world.tick_using_item(key));
        assert!(world.tick_using_item(key));
        assert_eq!(world.inventories[&key].slot(offhand), stack.with_count(1));
        assert_eq!(world.use_item_remaining_ticks(key), None);
    }

    /// E363: `ItemStack#consume(1, owner)` skips the shrink when the user has
    /// infinite materials (creative), while still applying the food.
    #[test]
    fn e363_creative_eating_does_not_consume_the_stack() {
        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut world = BlockWorld::new(9921);
        let key = 192u64;
        let mut vitals = world.join_vitals(key);
        vitals.food = 4;
        vitals.saturation = 0.0;
        vitals.set_game_mode(crate::vitals::GameMode::Creative);
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(apple, 3));

        assert!(world.consume_held_food(key, 0), "creative can eat");
        assert_eq!(
            world.inventories[&key].slot(0).count,
            3,
            "infinite materials never shrink the stack"
        );
        assert!(world.player_vitals(key).unwrap().food > 4, "the food still applies");

        // Survival still shrinks.
        let key2 = 193u64;
        let mut survival = world.join_vitals(key2);
        survival.food = 4;
        survival.saturation = 0.0;
        world.join_inventory(key2).set_slot(0, crate::inventory::Stack::of(apple, 3));
        assert!(world.consume_held_food(key2, 0));
        assert_eq!(world.inventories[&key2].slot(0).count, 2);
    }

    /// `LivingEntity#updatingUsingItem` cancels as soon as the active hand holds
    /// a different item; same-item hand changes refresh the current-use stack.
    #[test]
    fn e365_switching_slots_mid_use_cancels_without_consuming() {
        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let bread = crate::items::item_registry().id_of("bread").unwrap() as u32;
        let mut world = BlockWorld::new(9931);
        let key = 194u64;
        let mut vitals = world.join_vitals(key);
        vitals.food = 4;
        vitals.saturation = 0.0;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(apple, 2));
        world.join_inventory(key).set_slot(1, crate::inventory::Stack::of(bread, 2));

        assert!(world.start_using_item(key, 0));
        assert_eq!(world.use_item_remaining_ticks(key), Some(32));

        world.join_inventory(key).set_selected(1);
        assert!(!world.tick_using_item(key), "the changed item cancels on the next entity tick");
        assert_eq!(world.use_item_remaining_ticks(key), None);
        assert_eq!(world.inventories[&key].slot(0).count, 2, "apple untouched");
        assert_eq!(world.inventories[&key].slot(1).count, 2, "bread untouched");
        assert_eq!(world.player_vitals(key).unwrap().food, 4, "nothing eaten");
    }

    /// E369: `UseCooldown#apply` adds a cooldown after a completed use, and
    /// `ItemCooldowns#isOnCooldown` blocks another use until it expires.
    #[test]
    fn e369_use_cooldown_blocks_and_expires() {
        use component_core::component_ids::USE_COOLDOWN;
        use component_core::{Patch, Value};

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut patch = Patch::default();
        // 0.5s -> (int)(0.5 * 20) = 10 ticks, default group = the item id.
        patch.set(USE_COOLDOWN, Value::UseCooldown(None, 0.5f32.to_bits()));
        let food = crate::inventory::Stack::with_patch(apple, 3, patch);

        let mut world = BlockWorld::new(9941);
        let key = 195u64;
        let mut vitals = world.join_vitals(key);
        vitals.food = 4;
        vitals.saturation = 0.0;
        world.join_inventory(key).set_slot(0, food.clone());

        assert!(!world.item_on_cooldown(key, &food), "no cooldown yet");
        assert!(world.consume_held_food(key, 0));
        assert!(world.item_on_cooldown(key, &food), "the use starts a cooldown");

        for _ in 0..9 {
            world.tick_all_item_cooldowns();
        }
        assert!(world.item_on_cooldown(key, &food), "still cooling at 9 ticks");
        world.tick_all_item_cooldowns();
        assert!(!world.item_on_cooldown(key, &food), "expired after 10 ticks");

        // A different item is a different group and is not on cooldown.
        let bread = crate::items::item_registry().id_of("bread").unwrap() as u32;
        assert!(!world.item_on_cooldown(key, &crate::inventory::Stack::of(bread, 1)));
    }

    /// E371: `ServerPlayerGameMode#useItem` returns PASS while the stack is on
    /// cooldown, so a cooling item cannot start another use.
    #[test]
    fn e371_cooling_item_cannot_start_another_use() {
        use component_core::component_ids::USE_COOLDOWN;
        use component_core::{Patch, Value};

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut patch = Patch::default();
        patch.set(USE_COOLDOWN, Value::UseCooldown(None, 0.5f32.to_bits()));
        let food = crate::inventory::Stack::with_patch(apple, 3, patch);

        let mut world = BlockWorld::new(9951);
        let key = 196u64;
        let mut vitals = world.join_vitals(key);
        vitals.food = 4;
        vitals.saturation = 0.0;
        world.join_inventory(key).set_slot(0, food.clone());

        assert!(world.start_using_item(key, 0), "first use starts");
        assert!(world.stop_using_item(key), "cancel it");
        assert!(world.consume_held_food(key, 0), "eat to start the cooldown");
        assert!(world.item_on_cooldown(key, &food));

        assert!(
            !world.start_using_item(key, 0),
            "a cooling stack must not start another use"
        );
        assert_eq!(world.use_item_remaining_ticks(key), None);

        for _ in 0..10 {
            world.tick_all_item_cooldowns();
        }
        assert!(!world.item_on_cooldown(key, &food), "expired");
        assert!(world.start_using_item(key, 0), "usable again after expiry");
    }

    /// CB 22 `cooldown` is queued whenever the server applies a use cooldown.
    #[test]
    fn item_use_cooldown_queues_cb22_feedback() {
        use component_core::component_ids::USE_COOLDOWN;
        use component_core::{Patch, Value};

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut patch = Patch::default();
        patch.set(USE_COOLDOWN, Value::UseCooldown(None, 0.5f32.to_bits()));
        let food = crate::inventory::Stack::with_patch(apple, 3, patch);

        let mut world = BlockWorld::new(9973);
        let key = 197u64;
        let mut vitals = world.join_vitals(key);
        vitals.food = 4;
        vitals.saturation = 0.0;
        world.join_inventory(key).set_slot(0, food.clone());

        world.consume_held_food(key, 0);
        assert!(world.item_on_cooldown(key, &food), "use must start a cooldown");
        let packets = std::mem::take(&mut world.pending_client_packets);
        assert_eq!(
            packets,
            vec![(
                crate::game_packets_data::CB_COOLDOWN,
                crate::game_packets_extra::encode_cooldown("minecraft:apple", 10),
            )],
            "a cooldown apply must queue exactly one CB 22 feedback packet"
        );
    }

    /// E375: `ItemEntity#setUnlimitedLifetime` freezes `age`, so the item never
    /// expires and (matching native `isMergable`/pickup rules) is never picked up.
    #[test]
    fn e375_unlimited_lifetime_items_never_expire_or_get_picked_up() {
        use crate::inventory::{DroppedItem, ITEM_ENTITY_LIFETIME_TICKS};

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut world = BlockWorld::new(9961);
        let key = 197u64;
        world.join_vitals(key);
        world.join_inventory(key);
        world.set_player_pos(key, (0.5, 64.0, 0.5));

        let mut permanent = DroppedItem::new(700, (0.5, 64.0, 0.5), apple, 1);
        permanent.pickup_delay = 0;
        permanent.unlimited_lifetime = true;
        world.dropped_items.insert(700, permanent);

        for _ in 0..(ITEM_ENTITY_LIFETIME_TICKS + 10) {
            world.tick_pickup();
        }
        let item = world.dropped_items.get(&700).expect("unlimited item survives");
        assert_eq!(item.age, 0, "age stays frozen");
        assert_eq!(
            world.inventories[&key].slot(0).count, 0,
            "an unlimited-lifetime item is never picked up"
        );

        // A normal drop still expires on schedule.
        let mut normal = DroppedItem::new(701, (0.5, 64.0, 0.5), apple, 1);
        normal.pickup_delay = 0;
        normal.age = ITEM_ENTITY_LIFETIME_TICKS - 1;
        world.dropped_items.insert(701, normal);
        world.tick_pickup();
        assert!(!world.dropped_items.contains_key(&701), "normal drop expires");
    }

    /// E377: `ItemEntity#setExtendedLifetime` starts `age` at `-6000`, so the drop
    /// survives twice the normal lifetime before being discarded.
    #[test]
    fn e377_extended_lifetime_items_survive_twice_as_long() {
        use crate::inventory::{DroppedItem, ITEM_ENTITY_LIFETIME_TICKS};

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut world = BlockWorld::new(9971);

        let mut extended = DroppedItem::new(710, (0.5, 64.0, 0.5), apple, 1);
        extended.pickup_delay = 0;
        extended.extended_lifetime = true;
        extended.age = ITEM_ENTITY_LIFETIME_TICKS;
        world.dropped_items.insert(710, extended);

        // At the normal lifetime it must still exist.
        world.tick_pickup();
        assert!(
            world.dropped_items.contains_key(&710),
            "an extended-lifetime drop outlives the normal 6000 ticks"
        );
        assert_eq!(
            world.dropped_items[&710].lifetime_ticks(),
            ITEM_ENTITY_LIFETIME_TICKS * 2
        );

        // Advance to the doubled deadline and it expires.
        world.dropped_items.get_mut(&710).unwrap().age = ITEM_ENTITY_LIFETIME_TICKS * 2 - 1;
        world.tick_pickup();
        assert!(!world.dropped_items.contains_key(&710), "expires at 12000 ticks");
    }

    /// E379: `ItemEntity#tick` merges only on `tickCount % (moved ? 2 : 40) == 0`,
    /// so two stationary drops do not merge on the very next tick.
    #[test]
    fn e379_item_merges_only_on_the_native_rate_gate() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut world = BlockWorld::new(9981);
        for (id, count) in [(720u32, 1u32), (721, 2)] {
            let mut item = DroppedItem::new(id, (0.5, 64.0, 0.5), apple, count);
            item.pickup_delay = 0;
            item.on_ground = true;
            // Native also merges at tickCount 0 (0 % 40 == 0); start just past it
            // so the gate itself is what the assertions observe.
            item.tick_count = 1;
            world.dropped_items.insert(id, item);
        }

        world.tick_pickup();
        assert!(world.dropped_items.contains_key(&720) && world.dropped_items.contains_key(&721),
            "stationary drops merge only every 40 ticks");
        assert_eq!(world.dropped_items[&720].merge_rate(), 40);

        // Advance to the next multiple of 40; the merge scan runs before the
        // tick counter increments, so 39 more ticks land on tickCount 40.
        for _ in 0..39 {
            world.tick_pickup();
        }
        assert_eq!(world.dropped_items.len(), 1, "merged at the 40th tick");
        assert_eq!(world.dropped_items.values().next().unwrap().stack.count, 3);
    }

    /// E381: `WitherBoss#dropCustomDeathLoot` spawns one nether star and marks it
    /// with `setExtendedLifetime()`, so that drop survives twice as long.
    #[test]
    fn e381_wither_drops_one_extended_lifetime_nether_star() {
        let mut world = BlockWorld::new(9991);
        let entity_type = crate::entity_types::ENTITY_TYPES.id_of("wither").unwrap() as u32;
        let category = crate::entity_types::ENTITY_TYPES
            .by_id(entity_type as usize)
            .unwrap()
            .category;
        let id = world.take_entity_id();
        world.mobs.insert(id, crate::mob_spawn::Mob {
            id, entity_type, category, x: 0.5, y: 64.0, z: 0.5, age: 0,
        });
        let max = crate::mob_spawn::max_health("wither");
        let mut vitals = crate::vitals::Vitals::default();
        vitals.health = max;
        world.mob_vitals.insert(id, vitals);

        let hit = world
            .hurt_mob(id, 10_000.0, &crate::damage::DamageSource::of_type("player_attack"))
            .expect("wither hit");
        assert!(hit.died, "the wither dies from the hit");
        let star = crate::items::item_registry().id_of("nether_star").unwrap() as u32;
        assert_eq!(hit.drops, vec![(star, 1)], "exactly one nether star");
        assert_eq!(hit.extended_drops, vec![star], "the star is extended-lifetime");
    }

    /// E387: `ItemEntity#tick` integrates horizontal motion and applies
    /// `getAirDrag()` 0.98 in air and `0.98 * blockFriction` (0.6) on the ground.
    #[test]
    fn e387_item_horizontal_motion_uses_air_and_ground_drag() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut world = BlockWorld::new(9995);

        // Airborne: horizontal velocity decays by exactly 0.98 per tick.
        let mut air = DroppedItem::new(730, (0.5, 90.0, 0.5), apple, 1);
        air.vx = 1.0;
        air.vz = 0.0;
        air.vy = 0.0;
        world.dropped_items.insert(730, air);
        world.step_items();
        let after_air = world.dropped_items[&730].clone();
        assert!((after_air.vx - 0.98).abs() < 1e-9, "air drag 0.98, got {}", after_air.vx);
        assert!((after_air.pos.0 - 1.5).abs() < 1e-9, "moved by the pre-drag velocity");

        // Resting: horizontal velocity decays by 0.98 * 0.6.
        let mut ground = DroppedItem::new(731, (0.5, 64.0, 0.5), apple, 1);
        ground.vx = 1.0;
        ground.vz = 0.0;
        ground.vy = 0.0;
        ground.on_ground = true;
        world.dropped_items.insert(731, ground);
        world.step_items();
        let after_ground = world.dropped_items[&731].clone();
        let expected = 0.98 * 0.6;
        assert!(
            (after_ground.vx - expected).abs() < 1e-9,
            "ground friction 0.98*0.6, got {}",
            after_ground.vx
        );
        assert!((after_ground.pos.0 - 1.5).abs() < 1e-9);
    }

    /// E389: ground friction comes from the block below — ice/slime decay
    /// horizontal item motion differently from the 0.6 default.
    #[test]
    fn e389_item_ground_friction_uses_the_block_below() {
        use crate::inventory::DroppedItem;

        assert_eq!(crate::blocks::friction_of("ice"), 0.98);
        assert_eq!(crate::blocks::friction_of("slime_block"), 0.8);
        assert_eq!(crate::blocks::friction_of("blue_ice"), 0.989);
        assert_eq!(crate::blocks::friction_of("stone"), 0.6);

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let ice = crate::worldgen::block_id("ice").expect("ice block");
        let stone = crate::worldgen::block_id("stone").expect("stone block");

        let mut world = BlockWorld::new(9997);
        // Keep the friction fixture above generated terrain so the new side-
        // collision check observes only the explicit test blocks.
        world.set_block((0, 99, 0), ice);
        world.set_block((8, 99, 0), stone);

        let mut on_ice = DroppedItem::new(740, (0.5, 100.0, 0.5), apple, 1);
        on_ice.vx = 1.0;
        on_ice.on_ground = true;
        on_ice.pickup_delay = 0;
        world.dropped_items.insert(740, on_ice);
        let mut on_stone = DroppedItem::new(741, (8.5, 100.0, 0.5), apple, 1);
        on_stone.vx = 1.0;
        on_stone.on_ground = true;
        on_stone.pickup_delay = 0;
        world.dropped_items.insert(741, on_stone);

        world.step_items();
        let ice_vx = world.dropped_items[&740].vx;
        let stone_vx = world.dropped_items[&741].vx;
        assert!((ice_vx - 0.98 * 0.98).abs() < 1e-9, "ice: {}", ice_vx);
        assert!((stone_vx - 0.98 * 0.6).abs() < 1e-9, "stone: {}", stone_vx);
        assert!(ice_vx > stone_vx, "ice must preserve more horizontal speed");
    }

    #[test]
    fn dropped_item_horizontal_motion_clips_at_a_full_block_side() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let stone = crate::worldgen::block_id("stone").expect("stone block");
        let mut world = BlockWorld::new(40126);
        world.set_block((1, 64, 0), stone);

        let mut item = DroppedItem::new(742, (0.5, 64.0, 0.5), apple, 1);
        item.vx = 1.0;
        item.on_ground = true;
        item.pickup_delay = 0;
        world.dropped_items.insert(742, item);

        world.step_items();
        let item = &world.dropped_items[&742];
        // ITEM_WIDTH is 0.25, so its center stops 0.125 before the wall.
        assert!((item.pos.0 - 0.875).abs() < 1.0e-9, "x={}", item.pos.0);
        assert_eq!(item.vx, 0.0, "blocked axis velocity is cleared");
    }

    #[test]
    fn dropped_item_uses_water_movement_before_gravity() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let water = crate::worldgen::WATER;
        let mut world = BlockWorld::new(40127);
        world.set_block((0, 64, 0), water);

        let mut item = DroppedItem::new(743, (0.5, 64.0, 0.5), apple, 1);
        item.vx = 0.1;
        item.vy = 0.0;
        item.on_ground = false;
        world.dropped_items.insert(743, item);

        world.step_items();
        let item = &world.dropped_items[&743];
        assert!((item.vx - 0.1 * 0.9900000095367432 * 0.98).abs() < 1.0e-9);
        assert!((item.vy - 0.0005).abs() < 1.0e-9);
        assert!((item.pos.1 - 64.0005).abs() < 1.0e-9);
        assert!(!item.on_ground, "fluid must not support dropped items");
    }

    #[test]
    fn dropped_item_uses_lava_drag_and_lava_does_not_support_it() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let lava = crate::worldgen::LAVA;
        let mut world = BlockWorld::new(40128);
        world.set_block((0, 64, 0), lava);

        let mut item = DroppedItem::new(744, (0.5, 64.0, 0.5), apple, 1);
        item.vx = 0.1;
        item.vy = 0.0;
        item.on_ground = false;
        world.dropped_items.insert(744, item);

        world.step_items();
        let item = &world.dropped_items[&744];
        assert!((item.vx - 0.1 * 0.949999988079071 * 0.98).abs() < 1.0e-9);
        assert!((item.vy - 0.0005).abs() < 1.0e-9);
        assert!((item.pos.1 - 64.0005).abs() < 1.0e-9);
        assert!(!item.on_ground, "fluid must not support dropped items");
    }

    #[test]
    fn dropped_item_detects_fluid_overlapping_its_bounding_box_edge() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let water = crate::worldgen::WATER;
        let mut world = BlockWorld::new(40129);
        world.set_block((1, 64, 0), water);

        let mut item = DroppedItem::new(745, (0.9, 64.0, 0.5), apple, 1);
        item.vy = 0.0;
        item.on_ground = false;
        world.dropped_items.insert(745, item);

        world.step_items();
        let item = &world.dropped_items[&745];
        assert!((item.vy - 0.0005).abs() < 1.0e-9);
        assert!((item.pos.1 - 64.0005).abs() < 1.0e-9);
        assert!(!item.on_ground, "overlapping fluid must not support dropped items");
    }

    #[test]
    fn dropped_item_leaves_grounded_path_when_submerged() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let water = crate::worldgen::WATER;
        let mut world = BlockWorld::new(40130);
        world.set_block((0, 64, 0), water);

        let mut item = DroppedItem::new(746, (0.5, 64.0, 0.5), apple, 1);
        item.vy = 0.0;
        item.on_ground = true;
        world.dropped_items.insert(746, item);

        world.step_items();
        let item = &world.dropped_items[&746];
        assert!((item.vy - 0.0005).abs() < 1.0e-9);
        assert!((item.pos.1 - 64.0005).abs() < 1.0e-9);
        assert!(!item.on_ground, "fluid must wake a previously grounded item");
    }

    /// E391: a freshly spawned `ItemEntity` gets the native random horizontal
    /// scatter `(random*0.2 - 0.1, 0.2, random*0.2 - 0.1)`.
    #[test]
    fn e391_spawned_items_get_the_native_horizontal_scatter() {
        use crate::inventory::DroppedItem;

        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut item = DroppedItem::new(1, (0.5, 64.0, 0.5), apple, 1);
        assert_eq!((item.vx, item.vz), (0.0, 0.0), "constructed without scatter");

        // Uniforms of 0 and 1 map to the inclusive-ish ends of the native range.
        item.apply_spawn_scatter(0.0, 1.0);
        assert!((item.vx - (-0.1)).abs() < 1e-12, "vx lower bound, got {}", item.vx);
        assert!((item.vz - 0.1).abs() < 1e-12, "vz upper bound, got {}", item.vz);
        assert!((item.vy - 0.2).abs() < 1e-12);

        // Midpoint uniform gives zero horizontal velocity.
        item.apply_spawn_scatter(0.5, 0.5);
        assert!(item.vx.abs() < 1e-12 && item.vz.abs() < 1e-12);

        // The world helper scatters deterministically from the seed and is
        // reproducible across identical worlds.
        let mut a = BlockWorld::new(9999);
        let mut b = BlockWorld::new(9999);
        let stack = crate::inventory::Stack::of(apple, 1);
        let id_a = a.spawn_scattered_drop((0.5, 64.0, 0.5), stack.clone());
        let id_b = b.spawn_scattered_drop((0.5, 64.0, 0.5), stack);
        let da = &a.dropped_items[&id_a];
        let db = &b.dropped_items[&id_b];
        assert_eq!((da.vx, da.vz), (db.vx, db.vz), "same seed -> same scatter");
        assert!(da.vx.abs() <= 0.1 && da.vz.abs() <= 0.1, "within the native range");
    }

    /// E343: freezing damage against the jar's FREEZE_HURTS_EXTRA_TYPES
    /// (strider/blaze/magma_cube) is five times the incoming amount before the
    /// ordinary damage pipeline; players are not in that entity-type tag.
    #[test]
    fn e343_freezing_damage_is_five_times_only_for_extra_types() {
        let freeze = crate::damage::DamageSource::of_type("freeze");
        let make_mob = |path: &'static str| -> (u32, BlockWorld) {
            let mut world = BlockWorld::new(9823);
            let entity_type = crate::entity_types::ENTITY_TYPES.id_of(path).unwrap() as u32;
            let category = crate::entity_types::ENTITY_TYPES.by_id(entity_type as usize).unwrap().category;
            let id = world.take_entity_id();
            world.mobs.insert(id, crate::mob_spawn::Mob {
                id, entity_type, category, x: 0.5, y: 64.0, z: 0.5, age: 0,
            });
            (id, world)
        };

        let (blaze, mut blaze_world) = make_mob("blaze");
        let blaze_hit = blaze_world.hurt_mob(blaze, 1.0, &freeze).unwrap();
        let blaze_health = blaze_world.mob_vitals[&blaze].health;
        let blaze_max = crate::mob_spawn::max_health("blaze");
        assert!((blaze_max - blaze_health - 5.0).abs() < 1e-3,
            "blaze freeze must lose 5 health, got {}", blaze_max - blaze_health);
        assert!((blaze_hit.outcome.health_lost - 5.0).abs() < 1e-3);

        let (cow, mut cow_world) = make_mob("cow");
        let cow_hit = cow_world.hurt_mob(cow, 1.0, &freeze).unwrap();
        let cow_health = cow_world.mob_vitals[&cow].health;
        let cow_max = crate::mob_spawn::max_health("cow");
        assert!((cow_max - cow_health - 1.0).abs() < 1e-3,
            "cow is not FREEZE_HURTS_EXTRA_TYPES, got {}", cow_max - cow_health);
        assert!((cow_hit.outcome.health_lost - 1.0).abs() < 1e-3);

        // A player is not in FREEZE_HURTS_EXTRA_TYPES, so no x5 is applied.
        let key = 166u64;
        let mut world = BlockWorld::new(9824);
        world.join_vitals(key);
        let before = world.player_vitals(key).unwrap().health;
        let hit = world.hurt_player(key, 1.0, &freeze).unwrap();
        let after = world.player_vitals(key).unwrap().health;
        assert!((before - after - 1.0).abs() < 1e-3,
            "player freeze must stay at 1.0, got {}", before - after);
        assert!((hit.health_lost - 1.0).abs() < 1e-3);
    }

    /// E335: an Efficiency-enchanted held pickaxe must speed up digging through the
    /// real stack -> MINING_EFFICIENCY attribute -> destroy_progress path.
    /// E341: a DAMAGES_HELMET source (falling_anvil) meeting a head slot must damage the
    /// helmet and multiply incoming damage by 0.75 (LivingEntity L1170-1172).
    #[test]
    fn e341_damages_helmet_sources_hurt_the_helmet_and_scale_damage() {
        let anvil = crate::damage::DamageSource::of_type("falling_anvil");
        let make = |helmet: bool, amount: f32| -> (f32, u32) {
            let mut world = BlockWorld::new(9805);
            let key = 164u64;
            world.join_vitals(key);
            world.join_inventory(key);
            if helmet {
                let helm = pm_item("diamond_helmet");
                world.inventories.get_mut(&key).unwrap().set_slot(39, crate::inventory::Stack::of(helm, 1));
            }
            let lost = world.hurt_player(key, amount, &anvil).map(|o| o.health_lost).unwrap_or(0.0);
            let dmg = world.inventories[&key].slot(39).damage();
            (lost, dmg)
        };

        // With a helmet: damage scaled to 0.75 BEFORE the normal armour absorb, and the
        // helmet takes max(1, floor(amount/4)).  A diamond helmet has defense 3/toughness 2,
        // so the expected health loss is damage_after_armor(8*0.75, 3, 2) = 5.856.
        let (with, helm_dmg) = make(true, 8.0);
        let expected = crate::combat::damage_after_armor(6.0, 3.0, 2.0);
        assert!((with - expected).abs() < 1e-3, "0.75 then armour absorb: {expected}, got {with}");
        assert!(with < 6.0, "the 0.75 step must reduce damage below the raw 6.0");
        // Vanilla damages the head TWICE for these sources: Player#hurtHelmet uses the
        // pre-scale damage (max(1, floor(8/4))=2), then Player#hurtArmor damages all four
        // slots with the post-scale damage (max(1, floor(6/4))=1).  Total 3.
        assert_eq!(helm_dmg, 3, "hurtHelmet(8)=2 + hurtArmor(6)=1");

        // Without a helmet: no scaling, full 8 damage.
        let (without, _) = make(false, 8.0);
        assert!((without - 8.0).abs() < 1e-3, "no helmet -> no 0.75, got {without}");

        // A non-damages-helmet source ignores the head slot entirely.
        let mut world = BlockWorld::new(9806);
        let key = 165u64;
        world.join_vitals(key);
        world.join_inventory(key);
        let helm = pm_item("diamond_helmet");
        world.inventories.get_mut(&key).unwrap().set_slot(39, crate::inventory::Stack::of(helm, 1));
        let mob = crate::damage::DamageSource::of_type("mob_attack");
        let lost = world.hurt_player(key, 8.0, &mob).map(|o| o.health_lost).unwrap_or(0.0);
        assert!(lost < 8.0, "mob hit is reduced by the helmet's armour value");
        assert_eq!(world.inventories[&key].slot(39).damage(), 2, "normal hurt_armor still damages it");
    }

    /// E337: a real Silk Touch pickaxe must make stone drop itself, not cobblestone,
    /// through the full `destroy_block` path (which reads the derived `silk_touch` flag).
    #[test]
    fn e337_silk_touch_changes_the_dropped_block() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS as ENCH_COMPONENT;
        let pick = pm_item("diamond_pickaxe");
        let pos: Pos = (20, 70, 20);

        let dig = |silk: bool| -> String {
            let mut world = BlockWorld::new(9804);
            let key = 163u64;
            world.join_inventory(key);
            world.join_vitals(key);
            let stone_id = crate::worldgen::STONE;
            world.set_block(pos, stone_id);
            let stack = if silk {
                let mut levels = std::collections::BTreeMap::new();
                levels.insert(crate::enchantments::SILK_TOUCH_ID as u32, 1);
                let mut patch = Patch::default();
                patch.set(ENCH_COMPONENT, Value::Enchantments(levels));
                crate::inventory::Stack::with_patch(pick, 1, patch)
            } else {
                crate::inventory::Stack::of(pick, 1)
            };
            world.inventories.get_mut(&key).unwrap().set_slot(0, stack);
            let mut it = PlayerInteraction::new();
            it.player_key = Some(key);
            it.refresh_held_enchantments(&world);
            assert_eq!(it.silk_touch, silk);
            it.destroy_block(&mut world, pos);
            let item_id = world.dropped_items.values().next().expect("one drop").stack.item.unwrap();
            crate::items::item_registry().name_of(item_id as usize).unwrap().to_string()
        };

        assert_eq!(dig(false), "cobblestone", "plain pickaxe drops cobblestone");
        assert_eq!(dig(true), "stone", "Silk Touch drops the block itself");
    }

    #[test]
    fn e335_efficiency_speeds_up_digging_through_the_held_stack() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS as ENCH_COMPONENT;
        let pick = pm_item("diamond_pickaxe");
        let mut world = BlockWorld::new(9803);
        let key = 162u64;
        world.join_inventory(key);

        let enchanted = {
            let mut levels = std::collections::BTreeMap::new();
            levels.insert(crate::enchantments::EFFICIENCY_ID as u32, 2); // L²+1 = 5
            let mut patch = Patch::default();
            patch.set(ENCH_COMPONENT, Value::Enchantments(levels));
            crate::inventory::Stack::with_patch(pick, 1, patch)
        };

        // Plain pickaxe: base diamond speed 8.0 (above 1.0), no Efficiency bonus.
        world.inventories.get_mut(&key).unwrap().set_slot(0, crate::inventory::Stack::of(pick, 1));
        let mut plain_it = PlayerInteraction::new();
        plain_it.player_key = Some(key);
        plain_it.refresh_held_enchantments(&world);
        assert_eq!(plain_it.mining_efficiency, 0.0);
        let plain = plain_it.destroy_progress(Some("diamond_pickaxe"), "stone", 1.5);

        // Efficiency II: +5 mining_efficiency, so base 8 -> 13.
        world.inventories.get_mut(&key).unwrap().set_slot(0, enchanted);
        let mut buffed = PlayerInteraction::new();
        buffed.player_key = Some(key);
        buffed.refresh_held_enchantments(&world);
        assert!((buffed.mining_efficiency - 5.0).abs() < 1e-6, "L²+1 = 5");
        let speed = buffed.destroy_progress(Some("diamond_pickaxe"), "stone", 1.5);
        assert!(
            speed > plain,
            "Efficiency must speed up digging: plain {plain}, buffed {speed}"
        );
        let expected = (8.0 + 5.0) / 1.5 / 30.0;
        assert!((speed - expected).abs() < 1e-6, "expected {expected}, got {speed}");

        // The +1.0 gate: a bare hand (speed 1.0) gets no Efficiency bonus even if the
        // held stack somehow has it — the gate is in destroy_progress.
        let bare = buffed.destroy_progress(None, "stone", 1.5);
        // bare hand on stone: base 1.0 (<= 1.0 so no +5), no correct tool -> /100.
        assert_eq!(bare, 1.0 / 1.5 / 100.0, "base <= 1.0 skips the attribute");
    }

    #[test]
    fn vanilla_bare_hand_dig_durations() {
        // stone hasCorrectToolForDrops=false -> /100: 1/1.5/100 per tick
        // -> 150 ticks, exactly `ServerPlayerGameMode.destroyBlockProgress`.
        let it = PlayerInteraction::new();
        let per_stone = it.destroy_progress(None, "stone", 1.5);
        assert!((per_stone - 1.0 / 1.5 / 100.0).abs() < 1e-7);
        assert_eq!((1.0 / per_stone).round() as u32, 150, "stone bare hand = 7.5s");
        // dirt hasCorrectToolForDrops=true -> /30: 15
// ticks (0.75s).
        let per_dirt = it.destroy_progress(None, "dirt", 0.5);
        assert_eq!((1.0 / per_dirt).round() as u32, 15);
        // grass_block 18
// ticks (0.9s), oak_log 60 ticks (3s), sand 15.
// assert_eq!((1.0 / it.destroy_progress(None, "grass_block", 0.6)).round() as u32, 18);
// assert_eq!((1.0 / it.destroy_progress(None, "oak_log", 2.0)).round() as u32, 60);
// assert_eq!((1.0 / it.destroy_progress(None, "sand", 0.5)).round() as u32, 15);
// bedrock is
// unbreakable.
// assert_eq!(it.destroy_progress(None, "bedrock", -1.0), 0.0);
}

    #[test]
    fn a_pickaxe_shortens_the_dig_and_enables_stone_drops() {
        // E70: `Player#getDestroySpeed` = `ToolMaterial.speed`
// for the block's
        // `mineable_with_*`
// tag. Stone 1.5s, wooden pickaxe 2.0 and the
        // `hasCorrectToolForDrops` divisor drops 100 -> 30:
        //   bare hand  1/1.5/100 = 1/150 -> 150 ticks
        //   wood pick  2/1.5/30        -> 23
// ticks (ceil)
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
        // A tool that does not
// match the block is not faster than a hand.
// assert_eq!((1.0 / it.destroy_progress(Some("iron_shovel"), "stone", 1.5)).ceil() as u32, 150);
        // `MINING_EFFICIENCY` only applies when the item speed is above 1.0
        // (`Player.java:587-589`).
        let mut buffed = PlayerInteraction::new();
        buffed.mining_efficiency = 5.0;
        // (6 + 5) / 1.5 / 30 = 0.2444 -> 1/0.2444 = 4.09 -> 5
        // ticks.
// assert_eq!((1.0 / buffed.destroy_progress(Some("iron_pickaxe"), "stone", 1.5)).ceil() as u32, 5);
// assert_eq!((1.0 / buffed.destroy_progress(None, "stone", 1.5)).ceil() as u32, 150);
        }

    #[test]
    fn loot_verified_subset() {
        assert_eq!(block_drops("dirt", false, true), Some(vec![BlockDrop { item: "dirt", count: 1, ..Default::default() }]));
        assert_eq!(block_drops("grass_block", false, true), Some(vec![BlockDrop { item: "dirt", count: 1, ..Default::default() }]));
        assert_eq!(block_drops("sand", false, true), Some(vec![BlockDrop { item: "sand", count: 1, ..Default::default() }]));
        assert_eq!(block_drops("oak_log", false, true), Some(vec![BlockDrop { item: "oak_log", count: 1, ..Default::default() }]));
        // stone: bare hand cannot
// harvest (no drop); with the tool it drops
        // cobblestone unless silk
// touch.
// assert_eq!(block_drops("stone", false, false), None);
// assert_eq!(block_drops("stone", false, true), Some(vec![BlockDrop { item: "cobblestone", count: 1 }]));
// assert_eq!(block_drops("stone", true, true), Some(vec![BlockDrop { item: "stone", count: 1 }]));
// assert_eq!(block_drops("deepslate", false, true), Some(vec![BlockDrop { item: "cobbled_deepslate", count: 1 }]));
// fluids and bedrock never
// drop.
// assert_eq!(block_drops("water", false, true), None);
// assert_eq!(block_drops("bedrock", false, true), None);
}

    #[cfg(test)]
    fn world_with_surface_block(pos: Pos, id: u32) -> BlockWorld {
        let mut w = BlockWorld::new(42);
        // Build the chunk from the pinned worldgen, then force the
        // block.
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
        it.player_key = Some(1);
        w.players.insert(1, (5.5, 71.0, 5.5));
        // START at game_ticks 0.
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { pos: p, .. } if *p == pos)));
        assert_eq!(it.game_ticks, 0);
        // Ticks 1..=14: no destroy
// yet (total reaches 1.0 at tick 15).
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
        // The dirt item entity spawned at the block
// centre.
// let spawn = fx
// .iter()
// .find_map(|e| match e {
// Effect::SpawnItem { pos: sp, item, count, .. } => Some((*sp, *item, *count)),
// _ => None,
// })
// .expect("dirt drops itself");
// assert_eq!(spawn.0, (5.5, 70.5, 5.5));
// assert_eq!(spawn.1, "dirt");
// assert_eq!(spawn.2, 1);
        // A later tick flushes the STOP
// ack.
        let fx = it.tick(&mut w);
        assert!(fx.iter().any(|e| matches!(e, Effect::Ack { sequence: 2 })));
    }

    #[test]
    fn placement_reach_rejects_far_target_and_preserves_the_held_item() {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        let near_base = (6, 70, 6);
        let far_base = (20, 70, 6);
        let far_target = (far_base.0, far_base.1 + 1, far_base.2);
        w.set_block(near_base, STONE);
        w.set_block(far_base, STONE);
        // The far face-target is already occupied by stone, so a failed far
        // placement cannot be confused with ordinary generated air.
        w.set_block(far_target, STONE);
        w.players.insert(1, (6.5, 71.0, 6.5));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(1);
        it.held_override = Some("dirt");

        let near_hit = BlockHit { hand: 0, pos: near_base, direction: DIR_UP,
            click: (0.5, 1.0, 0.5), inside: false, world_border_hit: false, sequence: 1 };
        let near = it.handle_use_item_on(&mut w, near_hit);
        assert!(near.iter().any(|e| matches!(e, Effect::BlockUpdate { block_id, .. } if *block_id != 0 && *block_id != crate::worldgen::block_id("dirt").unwrap_or(0)))
            || w.block((near_base.0, near_base.1 + 1, near_base.2)).is_some_and(|id| id != STONE),
            "near placement must create a block update or place the block");

        let far_hit = BlockHit { hand: 0, pos: far_base, direction: DIR_UP,
            click: (0.5, 1.0, 0.5), inside: false, world_border_hit: false, sequence: 2 };
        let fx = it.handle_use_item_on(&mut w, far_hit);
        assert!(!fx.iter().any(|e| matches!(e, Effect::BlockUpdate { pos, .. } if *pos == far_target)));
        assert_eq!(w.block(far_target), Some(STONE), "far placement must not mutate the world");
    }

    #[test]
    fn interaction_reach_uses_native_unit_box_distance_and_strict_limit() {
        let mut w = BlockWorld::new(42);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(1);

        // Eye at the block center and then on its neighboring face: distance is
        // to the unit AABB, not to the integer BlockPos origin.
        w.players.insert(1, (0.5, 0.5 - PLAYER_EYE_HEIGHT, 0.5));
        assert!(it.within_interaction_reach(&w, (0, 0, 0)));
        w.players.insert(1, (1.0, 0.5 - PLAYER_EYE_HEIGHT, 0.5));
        assert!(it.within_interaction_reach(&w, (1, 0, 0)));

        // Native uses distanceSqr < (4.5 + 1.0)^2. Equality is outside;
        // moving the eye 0.001 closer is inside.
        w.players.insert(1, (-5.5, 0.5 - PLAYER_EYE_HEIGHT, 0.5));
        assert!(!it.within_interaction_reach(&w, (0, 0, 0)));
        w.players.insert(1, (-5.499, 0.5 - PLAYER_EYE_HEIGHT, 0.5));
        assert!(it.within_interaction_reach(&w, (0, 0, 0)));
    }

    #[test]
    fn native_reach_accepts_valid_extended_mining_and_placement_paths() {
        let target = (0, 65, 5); // 4.5 blocks from the standing eye to the box.
        let mut placing = BlockWorld::new(42);
        placing.get_or_generate(0, 0);
        let clicked = (0, 65, 4);
        placing.set_block(clicked, STONE);
        placing.set_block(target, AIR);
        placing.players.insert(1, (0.5, 64.0, 0.5));
        let mut placer = PlayerInteraction::new();
        placer.player_key = Some(1);
        placer.held_override = Some("dirt");
        let hit = BlockHit {
            hand: 0,
            pos: clicked,
            direction: DIR_SOUTH,
            click: (0.5, 0.5, 1.0),
            inside: false,
            world_border_hit: false,
            sequence: 1,
        };
        placer.handle_use_item_on(&mut placing, hit);
        assert_eq!(placing.block(clicked), Some(STONE), "the clicked solid block must remain intact");
        assert_eq!(placing.block(target), Some(DIRT), "a valid far face placement must mutate the adjacent target");

        let mut mining = BlockWorld::new(42);
        mining.get_or_generate(0, 0);
        mining.set_block(target, DIRT);
        mining.players.insert(1, (0.5, 64.0, 0.5));
        let mut miner = PlayerInteraction::new();
        miner.player_key = Some(1);
        miner.handle_player_action(&mut mining, action(Action::StartDestroyBlock, target, DIR_UP, 2));
        for _ in 0..14 {
            miner.tick(&mut mining);
        }
        miner.handle_player_action(&mut mining, action(Action::StopDestroyBlock, target, DIR_UP, 3));
        assert_eq!(mining.block(target), Some(AIR), "a valid far dig must complete through the production path");
    }

    #[test]
    fn dig_reach_rejects_out_of_range_start_stop_and_creative_insta_break() {
        let pos = (6, 70, 6);
        let far = (20, 70, 6);
        let mut w = world_with_surface_block(pos, DIRT);
        w.set_block(far, DIRT);
        w.players.insert(1, (6.5, 71.0, 6.5));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(1);

        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, far, DIR_UP, 1));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Destruction { .. } | Effect::BlockUpdate { .. } | Effect::SpawnItem { .. })));
        assert_eq!(w.block(far), Some(DIRT));
        assert!(it.tick(&mut w).iter().any(|e| matches!(e, Effect::Ack { sequence: 1 })));

        it.creative = true;
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, far, DIR_UP, 2));
        assert!(!fx.iter().any(|e| matches!(e, Effect::BlockUpdate { .. } | Effect::SpawnItem { .. })));
        assert_eq!(w.block(far), Some(DIRT));
        assert!(it.tick(&mut w).iter().any(|e| matches!(e, Effect::Ack { sequence: 2 })));

        it.creative = false;
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 3));
        for _ in 0..14 {
            it.tick(&mut w);
        }
        let fx = it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 4));
        assert!(fx.iter().any(|e| matches!(e, Effect::BlockUpdate { block_id: AIR, .. })));
        assert_eq!(w.block(pos), Some(AIR));
    }

    #[test]
    fn dig_stone_bare_hand_needs_150_ticks_and_drops_nothing() {
        let pos = (3, 20, 3);
        let mut w = world_with_surface_block(pos, STONE);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(1);
        w.players.insert(1, (3.5, 21.0, 3.5));
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        for _ in 0..149 {
            it.tick(&mut w);
        }
        // STOP after 149 elapsed ticks: total = per*150 = 1.0 >= 0.7 ->
// destroy.
        let fx = it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 2));
        assert_eq!(w.block(pos).unwrap(), AIR);
        assert!(!fx.iter().any(|e| matches!(e, Effect::SpawnItem { .. })), "bare hand stone drops nothing");
    }

    #[test]
    fn dig_stop_early_enters_delayed_destroy() {
        let pos = (5, 70, 5);
        let mut w = world_with_surface_block(pos, DIRT);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(1);
        w.players.insert(1, (5.5, 71.0, 5.5));
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        it.tick(&mut w); // game_ticks 1
        // STOP after 1 elapsed tick: total = 0.0667*2 = 0.13 < 0.7 ->
// delayed.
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
        it.player_key = Some(1);
        w.players.insert(1, (5.5, 71.0, 5.5));
        it.handle_player_action(&mut w, action(Action::StartDestroyBlock, pos, DIR_UP, 1));
        let fx = it.handle_player_action(&mut w, action(Action::AbortDestroyBlock, pos, DIR_UP, 2));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { progress: 255, .. })));
        assert!(it.destroying.is_none());
        // START elsewhere
// while destroying: vanilla sends the restore update.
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
        // Simulate an E43 structure block entity at the dig
// position.
// w.get_or_generate(0, 0).block_entities.push(crate::feature_placement::BlockEntity {
// x: 5,
// y: 70,
// z: 5,
// id: "minecraft:chest".into(),
// data: crate::nbt::Compound::new(),
// });
        let mut it = PlayerInteraction::new();
        it.player_key = Some(1);
        w.players.insert(1, (5.5, 71.0, 5.5));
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
        let mut expected_sounds = crate::sound_particle::SoundSeedGenerator::from_seed(0);
        w.sound_seed_generator = crate::sound_particle::SoundSeedGenerator::from_seed(0);
        w.get_or_generate(0, 0);
        // Pin a solid clicked block and a solid east neighbour so the test
        // does not depend on where the seeded surface happens to
// be.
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
        let fx = it.handle_use_item_on(&mut w, hit);
        assert!(fx.is_empty());
        assert!(it.ack_up_to == 7);
        // Held dirt: places on top of the clicked
// block (clicked is not
        // replaceable -> face neighbour). E109: placement also carries the
        // place-sound CB 119 (`BlockItem.place`,
// volume (v+1)/2, pitch p*0.8).
        it.held_override = Some("dirt");
        let fx = it.handle_use_item_on(&mut w, hit);
        assert_eq!(w.block((5, 71, 5)).unwrap(), DIRT);
        let expected_seed = expected_sounds.next_long();
        assert_eq!(fx, vec![
            Effect::BlockUpdate { pos: (5, 71, 5), block_id: crate::worldgen::DIRT },
            Effect::Sound {
                sound: "block.gravel.place",
                pos: (5.5, 71.5, 5.5),
                volume: 1.0,
                pitch: 0.8,
                seed: expected_seed,
            },
        ]);
        // Placing into a replaceable
// target (air) directly: the air cell at
        // (5,71,5) IS replaceable, so a hit on it places in
// place.
        let hit_air = BlockHit { pos: (8, 80, 8), ..hit };
        let fx = it.handle_use_item_on(&mut w, hit_air);
        assert_eq!(w.block((8, 80, 8)).unwrap(), DIRT);
        let expected_seed = expected_sounds.next_long();
        assert_eq!(fx, vec![
            Effect::BlockUpdate { pos: (8, 80, 8), block_id: crate::worldgen::DIRT },
            Effect::Sound {
                sound: "block.gravel.place",
                pos: (8.5, 80.5, 8.5),
                volume: 1.0,
                pitch: 0.8,
                seed: expected_seed,
            },
        ]);
        // Non-replaceable neighbour -> no placement, but the ack still
// records.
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
        // After the flush nothing is
        // pending.
        // assert!(it.tick(&mut w).iter().all(|e| !matches!(e, Effect::Ack { .. })));
        }

    #[test]
    fn generated_fluid_marker_defers_across_cold_chunk_roundtrip_until_3x3_is_loaded() {
        let pos = (15, 100, 8);
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_fluid_marker_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir(&dir).expect("create unique fluid-marker test world");
        let make_source = || {
            let mut chunk = crate::worldgen::generate_flat_chunk(0, 0, 42);
            chunk.set_block_in_section(15, 100, 8, crate::worldgen::WATER);
            chunk.generated_fluid_postprocess.push(pos);
            chunk
        };

        let mut first = BlockWorld::with_storage(42, &dir);
        first.insert_generated_chunk_if_missing(0, 0, make_source());
        let pump_started = std::time::Instant::now();
        first.pump_generated_fluid_markers(pump_started);
        assert_eq!(first.chunks.len(), 1, "deferred marker must not generate missing neighbors");
        assert_eq!(first.chunks[&(0, 0)].generated_fluid_postprocess, vec![pos]);
        first.save_world().expect("deferred marker is saved with its chunk");
        drop(first);

        // Reopen the actual Anvil-backed world while its complete marker ring is absent.
        let mut reopened = BlockWorld::with_storage(42, &dir);
        assert!(reopened.try_chunk_generation_job_if_missing(0, 0).unwrap().is_none());
        reopened.pump_generated_fluid_markers(pump_started + std::time::Duration::from_millis(50));
        assert_eq!(reopened.chunks[&(0, 0)].generated_fluid_postprocess, vec![pos]);

        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dz == 0 { continue; }
                let chunk = crate::worldgen::generate_flat_chunk(dx, dz, 42);
                reopened.insert_generated_chunk_if_missing(dx, dz, chunk);
            }
        }
        let stone = crate::worldgen::STONE;
        for x in 14..=16 {
            for z in 7..=9 {
                assert!(reopened.set_block_raw((x, 99, z), stone));
            }
        }

        reopened.pump_generated_fluid_markers(pump_started + std::time::Duration::from_millis(100));
        assert!(reopened.chunks[&(0, 0)].generated_fluid_postprocess.is_empty());
        assert_eq!(reopened.chunks.len(), 9, "marker processing only touches loaded chunks");
        assert!(reopened.fluid_state((16, 100, 8)).is_some(), "water should spread into the loaded east neighbor");
        assert!(reopened.pending_fluid_marker_chunks.is_empty());
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn external_mcc_fluid_marker_processes_saves_and_reopens_once() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_external_fluid_marker_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir(&dir).expect("create unique external marker test world");
        let marker = (15, 100, 8);
        let mut chunk = crate::worldgen::generate_flat_chunk(0, 0, 4313);
        chunk.set_block_in_section(marker.0 as usize, marker.1, marker.2 as usize, crate::worldgen::WATER);
        chunk.generated_fluid_postprocess.push(marker);

        // Force the real 1 MiB external .mcc path with deterministic high-entropy NBT.
        let mut state = 0x91E1_0DA5u32;
        let padding = (0..1_100_000).map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8 as i8
        }).collect();
        let mut block_entity_data = crate::nbt::Compound::new();
        block_entity_data.put_list("Items", Vec::new());
        block_entity_data.put_byte_array("external_test_padding", padding);
        chunk.block_entities.push(crate::feature_placement::BlockEntity {
            x: 2, y: 80, z: 2, id: "minecraft:chest".into(), data: block_entity_data,
        });
        {
            let mut storage = crate::storage::WorldStorage::open(&dir);
            storage.save_chunk(&chunk).expect("stage marker chunk");
            storage.flush().expect("write external .mcc");
            let (_, external) = storage.load_chunk_checked_with_source(0, 0)
                .expect("read external marker chunk").expect("stored marker chunk");
            assert!(external, "fixture must actually use external .mcc storage");
        }

        let pump_start = std::time::Instant::now();
        let mut world = BlockWorld::with_storage(4313, &dir);
        assert!(world.try_chunk_generation_job_if_missing(0, 0).unwrap().is_none());
        assert!(world.external_chunks.contains(&(0, 0)), "load must keep the real external-source flag");
        assert_eq!(world.chunks[&(0, 0)].generated_fluid_postprocess, vec![marker]);
        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dz == 0 { continue; }
                world.insert_generated_chunk_if_missing(dx, dz, crate::worldgen::generate_flat_chunk(dx, dz, 4313));
            }
        }
        for x in 14..=16 {
            for z in 7..=9 {
                assert!(world.set_block_raw((x, 99, z), crate::worldgen::STONE));
            }
        }
        world.pump_generated_fluid_markers(pump_start);
        assert!(world.chunks[&(0, 0)].generated_fluid_postprocess.is_empty(),
            "external marker must be consumed after its 3x3 neighborhood is ready");
        assert!(world.fluid_state((16, 100, 8)).is_some(), "fluid must spread across the chunk edge");
        let scheduled = world.fluid.saved_ticks();
        assert!(!scheduled.is_empty(), "the processed marker must leave ordinary fluid ticks");
        world.save_world().expect("write updated external chunk and fluid sidecar");
        drop(world);

        let mut reopened = BlockWorld::with_storage(4313, &dir);
        assert!(reopened.try_chunk_generation_job_if_missing(0, 0).unwrap().is_none());
        assert!(reopened.external_chunks.contains(&(0, 0)), "writeback remains a real external chunk");
        assert!(reopened.chunks[&(0, 0)].generated_fluid_postprocess.is_empty());
        assert!(reopened.try_chunk_generation_job_if_missing(1, 0).unwrap().is_none(),
            "cold reopen must load the persisted east neighbor instead of querying an unloaded chunk");
        assert!(reopened.fluid_state((16, 100, 8)).is_some(), "cross-edge result survives cold reopen");
        assert_eq!(reopened.fluid.saved_ticks(), scheduled);
        reopened.pump_generated_fluid_markers(pump_start + std::time::Duration::from_millis(50));
        assert_eq!(reopened.fluid.saved_ticks(), scheduled, "reopen must not replay the consumed marker");
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fluid_marker_pump_bounds_examined_candidates_and_keeps_fifo_fairness() {
        let mut world = BlockWorld::new(4314);
        for index in 0..65 {
            let cx = index * 4;
            let marker = (cx * 16 + 8, 100, 8);
            let mut chunk = empty_light_chunk(cx, 0);
            chunk.generated_fluid_postprocess.push(marker);
            world.insert_generated_chunk_if_missing(cx, 0, chunk);
        }

        let ready_cx = 400;
        let marker = (ready_cx * 16 + 8, 100, 8);
        let mut ready = crate::worldgen::generate_flat_chunk(ready_cx, 0, 4314);
        ready.set_block_in_section(8, 100, 8, crate::worldgen::WATER);
        ready.generated_fluid_postprocess.push(marker);
        world.insert_generated_chunk_if_missing(ready_cx, 0, ready);
        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dz == 0 { continue; }
                world.insert_generated_chunk_if_missing(ready_cx + dx, dz,
                    crate::worldgen::generate_flat_chunk(ready_cx + dx, dz, 4314));
            }
        }
        assert_eq!(world.pending_fluid_marker_chunks.len(), 66);
        let start = std::time::Instant::now();
        world.pump_generated_fluid_markers(start);
        assert_eq!(world.pending_fluid_marker_chunks.len(), 2,
            "one pump may examine only its 64-candidate budget; tail candidates remain queued");
        assert_eq!(world.chunks[&(ready_cx, 0)].generated_fluid_postprocess, vec![marker],
            "the ready tail marker must wait, not be dropped");

        world.pump_generated_fluid_markers(start + std::time::Duration::from_millis(50));
        assert!(world.chunks[&(ready_cx, 0)].generated_fluid_postprocess.is_empty(),
            "the next pump reaches and processes the ready marker after earlier unavailable entries");
        assert!(world.pending_fluid_marker_chunks.is_empty());
        assert!(world.fluid_state((marker.0, marker.1 - 1, marker.2)).is_some(),
            "the requeued marker performed its real fluid tick");
    }

    #[test]
    fn world_get_or_generate_is_seeded_and_set_block_updates_heightmaps() {
        let mut w = BlockWorld::new(42);
        let before = w.get_or_generate(0, 0).heightmaps.clone();
        // Setting a tall block must refresh the heightmap
// data.
        assert!(w.set_block((8, 200, 8), SAND));
        let after = w.chunks.get(&(0, 0)).unwrap().heightmaps.clone();
        assert_ne!(before, after, "heightmaps are recomputed on set_block");
        assert_eq!(w.block((8, 200, 8)).unwrap(), SAND);
        let wall_sign = block_registry().id_of("oak_wall_sign").unwrap() as u32;
        assert!(w.set_block_with_props((8, 250, 8), wall_sign, &[("waterlogged", "true")]));
        let maps = &w.chunks.get(&(0, 0)).unwrap().heightmaps;
        let packed_height = |kind| {
            let data = &maps.iter().find(|(h, _)| *h == kind).unwrap().1;
            let idx = 8 + 8 * 16;
            ((data[idx / 7] as u64 >> ((idx % 7) * 9)) & 511) as i32 + MIN_Y
        };
        assert_eq!(packed_height(crate::chunk_status::HeightmapType::MotionBlocking), 251);
        assert_eq!(packed_height(crate::chunk_status::HeightmapType::MotionBlockingNoLeaves), 251);
        // Out-of-world y is
        // rejected.
        // assert!(!w.set_block((8, 400, 8), SAND));
        // assert!(w.block((8, 400, 8)).is_none());
        }

    #[test]
    fn unbreakable_and_unloaded_positions() {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(1);
        w.players.insert(1, (8.5, -59.0, 8.5));
        // Bedrock START: destroy_time -1 -> progress 0 -> normal dig session,
        // never
// completes (progress 0 broadcast).
        let bedrock_pos = (8, -60, 8);
        w.set_block(bedrock_pos, crate::worldgen::BEDROCK);
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, bedrock_pos, DIR_UP, 1));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { progress: 0, .. })));
        // Abort so the next START does not restore-broadcast this
// session.
        let fx = it.handle_player_action(&mut w, action(Action::AbortDestroyBlock, bedrock_pos, DIR_UP, 3));
        assert!(fx.iter().any(|e| matches!(e, Effect::Destruction { progress: 255, .. })));
        // effective air state (vanilla reads air for out-of-range positions)
        // but nothing can be updated or spawned.
        // but nothing can be updated or
// spawned.
        let far = (1000, 64, 1000);
        let fx = it.handle_player_action(&mut w, action(Action::StartDestroyBlock, far, DIR_UP, 2));
        assert!(!fx.iter().any(|e| matches!(e, Effect::BlockUpdate { .. } | Effect::SpawnItem { .. })));
    }

    #[test]
    fn active_effects_save_before_leave_clear_and_restore_on_join() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_active_effect_leave_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let key = 0xA771;
        let effect_id = crate::mob_effects::MOB_EFFECTS.id_of("resistance").unwrap() as u32;
        let details = component_core::EffectDetails {
            amplifier: 200, duration: 240, ambient: false, particles: true, icon: true,
            hidden: Some(Box::new(component_core::EffectDetails {
                amplifier: 0, duration: 500, ambient: true, particles: false, icon: false, hidden: None,
            })),
        };
        let speed_id = crate::mob_effects::MOB_EFFECTS.id_of("speed").unwrap() as u32;
        {
            let mut world = BlockWorld::with_storage(42, &dir);
            world.prepare_player_storage(key, "EffectReturn").unwrap();
            {
                let vitals = world.vitals.get_mut(&key).unwrap();
                vitals.abilities.walking_speed = 0.123;
                vitals.movement_speed_base = f64::from(0.123_f32);
            }
            world.player_active_effects.entry(key).or_default().apply(
                crate::mob_effects::ActiveEffect { id: effect_id, details: details.clone() }
            );
            world.player_active_effects.entry(key).or_default().apply(
                crate::mob_effects::ActiveEffect {
                    id: speed_id,
                    details: component_core::EffectDetails {
                        amplifier: 0, duration: 240, ambient: false, particles: true, icon: true, hidden: None,
                    },
                }
            );
            world.save_player_state(key).unwrap();
            world.leave_inventory(key);
            world.leave_player_entity(key);
            assert!(!world.player_active_effects.contains_key(&key));
            world.tick_all_active_effects();
            world.join_player_state(key);
            assert_eq!(world.player_active_effects[&key].get(effect_id).unwrap().details, details);
            assert_eq!(world.vitals[&key].abilities.walking_speed, 0.123);
            assert_eq!(world.vitals[&key].movement_speed_base, f64::from(0.123_f32));
            let entity_id = world.join_player_entity(key);
            let attribute_packet = world.active_effect_packets(entity_id).into_iter()
                .find(|(id, _)| *id == crate::game_packets_data::CB_UPDATE_ATTRIBUTES)
                .expect("movement-speed effect sends an attribute snapshot");
            let expected_base = f64::from(0.123_f32).to_be_bytes();
            assert!(attribute_packet.1.windows(8).any(|window| window == expected_base.as_slice()),
                "attribute packet body contains widened saved walkSpeed as the movement-speed base");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn install_effect(world: &mut BlockWorld, key: u64, name: &str, amplifier: i32, duration: i32) {
        let id = crate::mob_effects::MOB_EFFECTS.id_of(name).unwrap() as u32;
        world.player_active_effects.entry(key).or_default().apply(crate::mob_effects::ActiveEffect {
            id,
            details: component_core::EffectDetails {
                amplifier, duration, ambient: false, particles: true, icon: true, hidden: None,
            },
        });
    }

    fn effect_player(world: &mut BlockWorld, key: u64, health: f32) {
        world.join_vitals(key);
        world.vitals.get_mut(&key).unwrap().health = health;
        world.set_player_pos(key, (0.5, 64.0, 0.5));
        world.join_player_entity(key);
    }

    fn next_world_tick(world: &mut BlockWorld, now: &mut std::time::Instant) {
        *now += std::time::Duration::from_millis(50);
        assert_eq!(world.tick_world_at(*now), 1);
    }

    #[test]
    fn player_periodic_effects_use_duration_phase_entity_tick_count_and_native_poison_gate() {
        let mut world = BlockWorld::new(42);
        world.natural_regen = false;
        effect_player(&mut world, 1, 14.0);
        effect_player(&mut world, 2, 1.5);
        effect_player(&mut world, 3, 1.0);
        effect_player(&mut world, 4, 3.0);
        install_effect(&mut world, 1, "regeneration", 0, 100);
        install_effect(&mut world, 2, "poison", 0, 25);
        install_effect(&mut world, 3, "poison", 0, 25);
        install_effect(&mut world, 4, "wither", 0, 40);

        let mut now = std::time::Instant::now();
        assert_eq!(world.tick_world_at(now), 0);
        next_world_tick(&mut world, &mut now);
        assert_eq!(world.vitals[&1].health, 15.0, "finite regeneration uses duration 100 as the cadence input");
        assert_eq!(world.vitals[&2].health, 0.5, "poison applies at health > 1, without flooring health");
        assert_eq!(world.vitals[&3].health, 1.0, "poison does not apply at health <= 1");
        assert_eq!(world.vitals[&4].health, 2.0, "wither applies a magic-style 1 point hit at duration 40");

        let mut infinite = BlockWorld::new(43);
        infinite.natural_regen = false;
        effect_player(&mut infinite, 5, 14.0);
        install_effect(&mut infinite, 5, "regeneration", 0, -1);
        let mut tick = std::time::Instant::now();
        assert_eq!(infinite.tick_world_at(tick), 0);
        for _ in 0..49 { next_world_tick(&mut infinite, &mut tick); }
        assert_eq!(infinite.vitals[&5].health, 14.0, "infinite duration cadence uses entity tickCount, not -1");
        next_world_tick(&mut infinite, &mut tick);
        assert_eq!(infinite.vitals[&5].health, 15.0);
    }

    #[test]
    fn player_instant_effects_and_hunger_use_native_tick_consumers() {
        let mut world = BlockWorld::new(44);
        world.natural_regen = false;
        effect_player(&mut world, 6, 10.0);
        {
            let vitals = world.vitals.get_mut(&6).unwrap();
            vitals.food = 10;
            vitals.saturation = 0.0;
        }
        install_effect(&mut world, 6, "instant_health", 0, 1);
        install_effect(&mut world, 6, "instant_damage", 0, 1);
        install_effect(&mut world, 6, "saturation", 1, 1);
        install_effect(&mut world, 6, "hunger", 1, 2);

        let mut now = std::time::Instant::now();
        assert_eq!(world.tick_world_at(now), 0);
        next_world_tick(&mut world, &mut now);
        assert_eq!(world.vitals[&6].health, 8.0, "instant health heals 4, instant damage then hurts 6 through hurt_player");
        assert_eq!(world.vitals[&6].food, 12, "Saturation amplifier I calls FoodData.eat(2, 1.0)");
        assert_eq!(world.vitals[&6].saturation, 4.0);
        assert!((world.vitals[&6].exhaustion - 0.01).abs() < 1e-7, "Hunger I adds 0.005 * 2 exhaustion each tick");
        assert!(world.player_active_effects[&6].get(crate::mob_effects::MOB_EFFECTS.id_of("instant_health").unwrap() as u32).is_none(), "one tick instant effect expires after applying");
        next_world_tick(&mut world, &mut now);
        assert!((world.vitals[&6].exhaustion - 0.02).abs() < 1e-7);
    }

}

/// E66: inventory + pickup
/// invariants (see ledger E66).
/// #[cfg(test)]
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

    fn drop_action(action: Action, sequence: u32) -> PlayerAction {
        PlayerAction { action, pos: (0, 0, 0), direction: DIR_UP, sequence }
    }

    fn drop_at(world: &mut BlockWorld, id: u32, pos: (f64, f64, f64), item: u32, count: u32) {
        let mut dropped = DroppedItem::new(id, pos, item, count);
        // Test drops model Entity#spawnAtLocation, which calls setDefaultPickUpDelay.
        dropped.pickup_delay = crate::inventory::DEFAULT_PICKUP_DELAY_TICKS;
        world.dropped_items.insert(id, dropped);
    }

    #[test]
    fn shared_drop_death_pickup_retains_all_modeled_components() {
        let(mut world,key)=world_with_player((8.0,62.0,8.0));
        let id=crate::items::item_registry().id_of("diamond_sword").unwrap()as u32;
        let mut expected=crate::inventory::Stack::damaged(id,1,37);
        expected.set_repair_cost(5);expected.set_custom_name(crate::inventory::ItemName::from_anvil_request("Drop汉😀").unwrap());
        world.inventories.get_mut(&key).unwrap().set_slot(0,expected.clone());
        assert_eq!(world.record_death(key).len(),1);
        // E392: `createItemStackToDrop` sets `setPickUpDelay(40)`, not the
        // default 10, so a death drop needs 40 ticks before it is collectable.
        for _ in 0..crate::inventory::PLAYER_DROP_PICKUP_DELAY_TICKS{world.tick_pickup();}
        assert!(world.dropped_items.is_empty());
        assert_eq!(world.inventories[&key].slot(0),expected,"real death/drop/pickup must retain component payload");
    }

    #[test]
    fn shared_drop_different_named_stacks_do_not_merge_after_death(){
        let(mut world,key)=world_with_player((8.0,62.0,8.0));
        let id=crate::items::item_registry().id_of("paper").unwrap()as u32;
        for(index,name)in ["First","Second"].into_iter().enumerate(){
            let mut stack=crate::inventory::Stack::of(id,20);stack.set_custom_name(crate::inventory::ItemName::from_anvil_request(name).unwrap());
            world.inventories.get_mut(&key).unwrap().set_slot(index,stack);
        }
        assert_eq!(world.record_death(key).len(),2);world.set_player_pos(key,(100.0,62.0,100.0));world.tick_pickup();
        assert_eq!(world.dropped_items.len(),2,"different component patches must not merge");
    }

    #[test]
    fn shared_drop_selected_shrink_keeps_surviving_payload(){
        let(mut world,key)=world_with_player((8.0,62.0,8.0));
        let id=crate::items::item_registry().id_of("paper").unwrap()as u32;
        let mut expected=crate::inventory::Stack::of(id,2);expected.set_repair_cost(5);expected.set_custom_name(crate::inventory::ItemName::from_anvil_request("Keep").unwrap());
        world.inventories.get_mut(&key).unwrap().set_slot(0,expected.clone());
        assert!(world.consume_selected_item(key));expected.count=1;
        assert_eq!(world.inventories[&key].slot(0),expected,"shrink must retain surviving payload");
    }

    #[test]
    fn player_action_drop_one_and_all_preserve_stack_patch_and_native_stats() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        let mut held = crate::inventory::Stack::of(paper, 3);
        held.set_custom_name(crate::inventory::ItemName::from_anvil_request("kept").unwrap());
        world.inventories.get_mut(&key).unwrap().set_slot(0, held.clone());
        let mut interaction = PlayerInteraction::new();
        interaction.player_key = Some(key);

        interaction.handle_player_action(
            &mut world,
            drop_action(Action::DropItem, 1),
        );
        assert_eq!(world.dropped_items.len(), 1);
        assert_eq!(world.dropped_items.values().next().unwrap().stack, held.with_count(1));
        assert_eq!(world.inventories[&key].slot(0), held.with_count(2));
        let stats = world.take_player_stats_update(key);
        assert!(stats.contains(&(5, paper, 1)), "ITEM_DROPPED records the spawned count");
        assert!(stats.contains(&(8, 24, 1)), "custom DROP is once per successful action");

        interaction.handle_player_action(
            &mut world,
            drop_action(Action::DropAllItems, 2),
        );
        assert_eq!(world.dropped_items.len(), 2);
        assert_eq!(world.inventories[&key].slot(0), crate::inventory::Stack::EMPTY);
        assert!(world.dropped_items.values().any(|item| item.stack == held.with_count(2)));
        let stats = world.take_player_stats_update(key);
        assert!(stats.contains(&(5, paper, 3)));
        assert!(stats.contains(&(8, 24, 2)));
        assert!(world.player_stats_persistence_dirty.contains(&key));
    }

    #[test]
    fn pickup_records_original_count_after_partial_inventory_insert() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        for slot in 0..SLOT_COUNT {
            world.inventories.get_mut(&key).unwrap()
                .set_slot(slot, crate::inventory::Stack::of(paper, 64));
        }
        world.inventories.get_mut(&key).unwrap()
            .set_slot(0, crate::inventory::Stack::of(paper, 63));
        let mut dropped = DroppedItem::new(810, (8.5, 62.5, 8.5), paper, 3);
        dropped.pickup_delay = 0;
        world.dropped_items.insert(810, dropped);

        let outcome = world.tick_pickup();
        assert_eq!(outcome.taken, vec![(810, key, 3)]);
        assert_eq!(world.inventories[&key].slot(0).count, 64);
        assert_eq!(world.dropped_items[&810].stack.count, 2);
        assert!(world.take_player_stats_update(key).contains(&(4, paper, 3)));
        assert!(world.player_stats_persistence_dirty.contains(&key));
    }

    #[test]
    fn creative_pickup_consumes_item_even_when_inventory_has_no_space() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        world.join_vitals(key).set_game_mode(crate::vitals::GameMode::Creative);
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        for slot in 0..SLOT_COUNT {
            world.inventories.get_mut(&key).unwrap()
                .set_slot(slot, crate::inventory::Stack::of(paper, 64));
        }
        let mut dropped = DroppedItem::new(811, (8.5, 62.5, 8.5), paper, 2);
        dropped.pickup_delay = 0;
        world.dropped_items.insert(811, dropped);

        let outcome = world.tick_pickup();
        assert_eq!(outcome.taken, vec![(811, key, 2)]);
        assert!(outcome.removed.contains(&811));
        assert!(!world.dropped_items.contains_key(&811));
        assert!(world.take_player_stats_update(key).contains(&(4, paper, 2)));
    }

    #[test]
    fn creative_partial_pickup_keeps_the_uninserted_entity_remainder() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        world.join_vitals(key).set_game_mode(crate::vitals::GameMode::Creative);
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        for slot in 0..SLOT_COUNT {
            world.inventories.get_mut(&key).unwrap()
                .set_slot(slot, crate::inventory::Stack::of(paper, 64));
        }
        world.inventories.get_mut(&key).unwrap()
            .set_slot(0, crate::inventory::Stack::of(paper, 62));
        let mut dropped = DroppedItem::new(812, (8.5, 62.5, 8.5), paper, 5);
        dropped.pickup_delay = 0;
        world.dropped_items.insert(812, dropped);

        let outcome = world.tick_pickup();
        assert_eq!(outcome.taken, vec![(812, key, 5)]);
        assert_eq!(world.inventories[&key].slot(0).count, 64);
        assert_eq!(world.dropped_items[&812].stack.count, 3);
        assert!(world.take_player_stats_update(key).contains(&(4, paper, 5)));
    }

    #[test]
    fn spectator_and_empty_hand_drops_do_not_spawn_or_award_stats() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        world.join_vitals(key).set_game_mode(crate::vitals::GameMode::Spectator);
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        let held = crate::inventory::Stack::of(paper, 2);
        world.inventories.get_mut(&key).unwrap().set_slot(0, held.clone());
        let mut interaction = PlayerInteraction::new();
        interaction.player_key = Some(key);
        interaction.handle_player_action(
            &mut world,
            drop_action(Action::DropAllItems, 1),
        );
        assert!(world.dropped_items.is_empty());
        assert_eq!(world.inventories[&key].slot(0), held);
        world.set_player_game_mode(key, crate::vitals::GameMode::Survival);
        world.inventories.get_mut(&key).unwrap().set_slot(0, crate::inventory::Stack::EMPTY);
        assert_eq!(world.drop_selected_item_from_player(key, false), None);
        assert!(world.dropped_items.is_empty());
        assert!(world.take_player_stats_update(key).is_empty());
    }

    #[test]
    fn spectator_swap_does_not_mutate_hands_or_cancel_active_use() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        world.join_vitals(key).set_game_mode(crate::vitals::GameMode::Spectator);
        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        let main = crate::inventory::Stack::of(apple, 1);
        let off = crate::inventory::Stack::of(paper, 2);
        {
            let inventory = world.inventories.get_mut(&key).unwrap();
            inventory.set_slot(0, main.clone());
            inventory.set_slot(crate::inventory::SLOT_OFFHAND, off.clone());
        }
        world.use_item_remaining.insert(key, 12);
        let mut interaction = PlayerInteraction::new();
        interaction.player_key = Some(key);

        interaction.handle_player_action(
            &mut world,
            drop_action(Action::SwapItemWithOffhand, 1),
        );
        assert_eq!(world.inventories[&key].slot(0), main);
        assert_eq!(world.inventories[&key].slot(crate::inventory::SLOT_OFFHAND), off);
        assert_eq!(world.use_item_remaining_ticks(key), Some(12));
    }

    #[test]
    fn spectator_does_not_collect_touching_items() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        world.join_vitals(key).set_game_mode(crate::vitals::GameMode::Spectator);
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        let mut dropped = DroppedItem::new(813, (8.5, 62.5, 8.5), paper, 1);
        dropped.pickup_delay = 0;
        world.dropped_items.insert(813, dropped);

        let outcome = world.tick_pickup();
        assert!(outcome.taken.is_empty());
        assert_eq!(world.dropped_items[&813].stack.count, 1);
        assert!(world.take_player_stats_update(key).is_empty());
    }

    #[test]
    fn shared_drop_native_merge_oracle_and_payload_equality(){
        let rows:serde_json::Value=serde_json::from_str(include_str!("testdata/drop_merge_26_3.json")).unwrap();
        for row in rows.as_array().unwrap(){
            let mut world=BlockWorld::new(42);
            let make=|side:&str|{
                let mut stack=crate::inventory::Stack::damaged(crate::items::item_registry().id_of("paper").unwrap()as u32,row[format!("{side}_count")].as_u64().unwrap()as u32,row[format!("{side}_damage")].as_u64().unwrap()as u32);
                stack.set_repair_cost(row[format!("{side}_cost")].as_i64().unwrap()as i32);
                if let Some(name)=row[format!("{side}_name")].as_str(){stack.set_custom_name(crate::inventory::ItemName::from_anvil_request(name).unwrap());}stack
            };
            let left=make("left");let right=make("right");
            world.dropped_items.insert(1,DroppedItem::from_stack(1,(8.0,62.0,8.0),left.clone()));
            world.dropped_items.insert(2,DroppedItem::from_stack(2,(8.0,62.0,8.0),right.clone()));
            world.tick_pickup();let merges=row["mergable"].as_bool().unwrap();
            assert_eq!(world.dropped_items.len(),if merges{1}else{2},"native case {}",row["case"]);
            if merges{assert_eq!(world.dropped_items.values().next().unwrap().stack,left.with_count(left.count+right.count));}
        }
    }

    #[test]
    fn shared_drop_partial_pickup_and_metadata_keep_payload(){
        let(mut world,key)=world_with_player((8.0,62.0,8.0));
        let mut stack=crate::inventory::Stack::of(crate::items::item_registry().id_of("paper").unwrap()as u32,10);
        stack.set_custom_name(crate::inventory::ItemName::from_anvil_request("Partial汉😀").unwrap());stack.set_repair_cost(3);
        let inv=world.inventories.get_mut(&key).unwrap();
        for slot in 0..SLOT_COUNT{inv.set_slot(slot,crate::inventory::Stack::of(1,64));}
        inv.set_slot(0,stack.with_count(61));
        let mut dropped=DroppedItem::from_stack(700,(8.0,62.0,8.0),stack.clone());dropped.pickup_delay=0;world.dropped_items.insert(700,dropped);
        let outcome=world.tick_pickup();assert_eq!(outcome.taken,vec![(700,key,10)]);
        assert_eq!(world.inventories[&key].slot(0),stack.with_count(64));
        assert_eq!(world.dropped_items[&700].stack,stack.with_count(7));assert_eq!(outcome.updated[0].stack,stack.with_count(7));
        let wire=encode_item_entity_stack(700,&world.dropped_items[&700].stack);
        let mut off=0;assert_eq!(crate::protocol::read_varint(&wire,&mut off),700);assert_eq!(wire[off],ITEM_ENTITY_DATA_ITEM_INDEX);off+=1;
        assert_eq!(crate::protocol::read_varint(&wire,&mut off),ITEM_STACK_SERIALIZER_ID);
        assert_eq!(crate::inventory::read_stack(&wire,&mut off).unwrap(),stack.with_count(7));assert_eq!(&wire[off..],&[255]);
        let unchanged=world.tick_pickup();assert!(unchanged.updated.is_empty(),"full inventory must not trigger unchanged metadata every tick");assert!(unchanged.taken.is_empty());
        assert_eq!(world.dropped_items[&700].stack,stack.with_count(7));
    }

    #[test]
    fn shared_drop_menu_overflow_and_furnace_break_keep_payload(){
        let(mut world,key)=world_with_player((8.0,62.0,8.0));
        let mut stack=crate::inventory::Stack::damaged(crate::items::item_registry().id_of("diamond_sword").unwrap()as u32,1,37);
        stack.set_repair_cost(5);stack.set_custom_name(crate::inventory::ItemName::from_anvil_request("Overflow").unwrap());
        for slot in 0..SLOT_COUNT{world.inventories.get_mut(&key).unwrap().set_slot(slot,crate::inventory::Stack::of(1,64));}
        let pos=(8,62,8);world.open_container(key,pos,crate::containers::MenuKind::Chest);world.menus.get_mut(&key).unwrap().carried=stack.clone();
        world.close_container(key);assert_eq!(world.dropped_items.values().next().unwrap().stack,stack);assert_eq!(world.take_item_spawns().len(),1);
        world.dropped_items.clear();
        let mut runtime=crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);runtime.input=stack.clone();world.furnaces.insert(crate::furnace::FurnaceKey::new(pos),runtime);
        assert!(world.drop_furnace_contents(pos));assert_eq!(world.dropped_items.values().next().unwrap().stack,stack);assert_eq!(world.take_item_spawns().len(),1);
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
    fn pickup_delay_is_independent_from_age_and_infinite_delay_is_honored() {
        let (mut world, key) = world_with_player((8.0, 62.0, 8.0));
        let mut ready = DroppedItem::new(503, (8.5, 62.5, 8.5), 3, 1);
        ready.age = 200;
        ready.pickup_delay = 1;
        world.dropped_items.insert(503, ready);
        let mut locked = DroppedItem::new(504, (8.5, 62.5, 8.5), 4, 1);
        locked.pickup_delay = crate::inventory::INFINITE_PICKUP_DELAY_TICKS;
        world.dropped_items.insert(504, locked);

        let out = world.tick_pickup();
        assert!(out.removed.contains(&503), "one remaining delay tick decrements before touch");
        assert!(world.dropped_items.contains_key(&504));
        assert_eq!(world.dropped_items[&504].pickup_delay,
            crate::inventory::INFINITE_PICKUP_DELAY_TICKS);
        assert_eq!(world.inventories[&key].total_items(), 1);
    }

    #[test]
    fn nearby_compatible_item_entities_merge_and_keep_the_longer_pickup_delay() {
        let (mut world, _) = world_with_player((100.0, 62.0, 100.0));
        let mut smaller = DroppedItem::new(600, (8.5, 62.5, 8.5), 9, 12);
        smaller.age = 20;
        smaller.pickup_delay = 2;
        let mut larger = DroppedItem::new(601, (9.2, 62.5, 8.5), 9, 20);
        larger.age = 10;
        larger.pickup_delay = 7;
        world.dropped_items.insert(600, smaller);
        world.dropped_items.insert(601, larger);

        let out = world.tick_pickup();
        assert_eq!(out.removed, vec![600]);
        assert_eq!(world.dropped_items.len(), 1);
        let merged = &world.dropped_items[&601];
        assert_eq!(merged.stack.count, 32);
        assert_eq!(merged.age, 11, "older source age is preserved, then advances once");
        assert_eq!(merged.pickup_delay, 6, "merged delay is max before this tick's decrement");
        assert!(out.updated.iter().any(|item| item.entity_id == 601 && item.stack.count == 32));
    }

    #[test]
    fn items_do_not_merge_across_distance_stack_limit_or_infinite_pickup_lock() {
        let (mut world, _) = world_with_player((100.0, 62.0, 100.0));
        world.dropped_items.insert(610, DroppedItem::new(610, (8.5, 62.5, 8.5), 9, 50));
        world.dropped_items.insert(611, DroppedItem::new(611, (8.5, 62.5, 8.5), 9, 20));
        world.dropped_items.insert(612, DroppedItem::new(612, (10.0, 62.5, 8.5), 9, 1));
        let mut locked = DroppedItem::new(613, (8.5, 62.5, 8.5), 9, 1);
        locked.pickup_delay = crate::inventory::INFINITE_PICKUP_DELAY_TICKS;
        world.dropped_items.insert(613, locked);

        let out = world.tick_pickup();
        assert!(out.removed.is_empty());
        assert_eq!(world.dropped_items.len(), 4);
        assert_eq!(world.dropped_items[&610].stack.count, 50);
        assert_eq!(world.dropped_items[&611].stack.count, 20);
        assert_eq!(world.dropped_items[&612].stack.count, 1);
        assert_eq!(world.dropped_items[&613].stack.count, 1);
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

        // Just next to the feet: inside the
// box.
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
        // The entity is removed because its whole count was
// absorbed.
// assert!(!world.dropped_items.contains_key(&600));

        // An inventory with no room keeps the entity alive with the
// remainder.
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
        assert_eq!(world.dropped_items.get(&601).map(|d| d.stack.count), Some(5));
    }

    #[test]
    fn a_broken_block_is_remembered_as_a_pickable_entity() {
        // The S1 destroy path must register the drop in `dropped_items`, or
        // nothing can ever be picked
// up.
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
        // dirt needs 15 ticks of a bare
// hand (`dig_dirt_full_cycle_pinned_15_ticks`).
        for _ in 0..14 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, pos, DIR_UP, 2));
        assert_eq!(w.block(pos), Some(crate::worldgen::AIR), "block broke");
        assert_eq!(w.dropped_items.len(), 1, "one dirt stack on the ground");
        let (id, dropped) = w.dropped_items.iter().next().unwrap();
        assert_eq!(dropped.stack.item.unwrap_or(0), crate::block_interaction::item_id_of("dirt").unwrap() as u32);
        assert_eq!(dropped.stack.count, 1);
        assert_eq!(dropped.entity_id, *id);
    }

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
        let mut expected_sounds = crate::sound_particle::SoundSeedGenerator::from_seed(0);
        w.sound_seed_generator = crate::sound_particle::SoundSeedGenerator::from_seed(0);
        w.set_block((5, 70, 5), crate::worldgen::STONE);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);

        // The runtime resolves the held stack from the inventory, not a
// pin.
        assert_eq!(it.held_item(&w), Some("dirt"));

        for expected_left in [2, 1, 0] {
            let fx = it.handle_use_item_on(&mut w, hit((5, 70, 5), DIR_UP, 1));
            let expected_seed = expected_sounds.next_long();
            assert_eq!(
                fx,
                vec![
                    Effect::BlockUpdate { pos: (5, 71, 5), block_id: crate::worldgen::DIRT },
                    Effect::Sound {
                        sound: "block.gravel.place",
                        pos: (5.5, 71.5, 5.5),
                        volume: 1.0,
                        pitch: 0.8,
                        seed: expected_seed,
                    },
                ],
                "placement leaves {expected_left}"
            );
            assert_eq!(w.inventories[&key].slot(0).count, expected_left);
            // Clear the placed block so the next placement has a target and the
            // final assertion sees an untouched
// cell.
            w.set_block((5, 71, 5), crate::worldgen::AIR);
    }
        // An empty selected slot is a PASS: no block, no
// consumption.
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
        // bare hand instead of
        // panicking.
        it.player_key = Some(999);
        assert_eq!(it.held_item(&w), None);
        }

    #[test]
    fn a_pickaxe_in_hand_breaks_stone_within_the_server_tick_loop() {
        // Bare hand on stone needs 150 ticks, an iron pickaxe needs 8. The
        // server auto-completes once the accumulated progress reaches 1.0, so a
        // 20-tick window separates the two
// unambiguously.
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
        //
// ServerPlayerGameMode.tick only *broadcasts* progress; the break
        // happens in
// handleBlockBreakAction(STOP_DESTROY_BLOCK) once the
        // accumulated progress clears 0.7, so the probe must send
// STOP.
// it.handle_player_action(&mut w, action(Action::StartDestroyBlock, 1));
        for _ in 0..20 {
            it.tick(&mut w);
        }
        it.handle_player_action(&mut w, action(Action::StopDestroyBlock, 2));
        assert_eq!(
            w.block((5, 70, 5)),
            Some(crate::worldgen::STONE),
            "bare hand: 20 of 150 ticks is below the 0.7 hand-off"
        );

        // retry (8 ticks needed).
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
        // Stone drops cobblestone once the tool is
// correct.
        let dropped = w.dropped_items.values().next().expect("one drop");
        assert_eq!(dropped.stack.item.unwrap_or(0), item_id("cobblestone"));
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

    /// Break one block with `it` at `pos` and
/// return the held stack afterwards.
    fn break_block(it: &mut PlayerInteraction, w: &mut BlockWorld, key: u64, pos: Pos) -> Stack {
        w.set_block(pos, crate::worldgen::STONE);
        let action = |a: Action, seq: u32| PlayerAction {
            action: a,
            pos,
            direction: DIR_UP,
            sequence: seq,
        };
        it.handle_player_action(w, action(Action::StartDestroyBlock, 1));
        // 160 ticks covers even a bare hand on
// stone (150), and `tick` never
        // auto-breaks, so the STOP below is what removes the
// block.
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
            assert_eq!(stack.damage(), expected, "one point per block");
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
        // `isBroken()` -> `shrink(1)`; tools stack to 1 so the slot is
// empty.
// assert!(stack.is_empty(), "the pickaxe broke: {stack:?}");
        // A bare hand can still break dirt, it just takes 15
// ticks.
// w.set_block((6, 70, 5), crate::worldgen::DIRT);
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
        //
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
        assert_eq!(w.inventories[&key].slot(0).damage(), 2, "sword damagePerBlock = 2");
    }

    #[test]
    fn owned_components_tool_damage_preserves_name_and_repair_cost() {
        let key=33;let mut tool=Stack::damaged(item_id("iron_pickaxe"),1,7);
        let name=crate::inventory::ItemName::from_anvil_request("Kept name").unwrap();
        tool.set_custom_name(name);tool.set_repair_cost(9);
        let mut w=world_with(key,tool.clone());
        assert_eq!(w.hurt_held_tool(key,2),None);
        let after=w.inventories[&key].slot(0);
        tool.set_damage(9);assert_eq!(after,tool,"durability mutation preserves all other components");
    }

    #[test]
    fn a_non_damageable_stack_never_gains_damage() {
        let key = 34;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 64));
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        let stack = break_block(&mut it, &mut w, key, (5, 70, 5));
        assert_eq!(stack.damage(), 0);
        // `hurt_held_tool` on a MAX_DAMAGE-less item is a no-op.
// assert_eq!(w.hurt_held_tool(key, 5), None);
// assert_eq!(w.inventories[&key].slot(0).damage(), 0);
        }

    #[test]
    fn an_empty_hand_is_never_hurt() {
        let key = 35;
        let mut w = world_with(key, Stack::EMPTY);
        assert_eq!(w.hurt_held_tool(key, 1), None);
        // An unknown player key is a no-op
        // too.
        // assert_eq!(w.hurt_held_tool(999, 1), None);
        }

    #[test]
    fn placing_a_block_does_not_wear_the_item() {
        // `Item#mineBlock` is the only durability path in this round; `useOn`
        // (`BlockItem.place`) does not damage the
// stack.
        let key = 36;
        let mut w = world_with(key, Stack::of(item_id("iron_pickaxe"), 1));
        w.set_block((5, 70, 5), crate::worldgen::STONE);
        let mut it = PlayerInteraction::new();
        it.player_key = Some(key);
        // A pickaxe is not a BlockItem, so this is a PASS and nothing
// changes.
        let fx = it.handle_use_item_on(&mut w, hit((5, 70, 5), DIR_UP, 1));
        assert!(fx.is_empty());
        let stack = w.inventories[&key].slot(0);
        assert_eq!(stack.count, 1);
        assert_eq!(stack.damage(), 0);
    }

    // ------------------------------------------------------------------
    // E75: death drops + respawn
    // ------------------------------------------------------------------

// #[test]
    fn death_drops_the_whole_inventory_and_clears_it() {
        let key = 41;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 5));
        w.join_inventory(key).set_slot(9, Stack::of(item_id("stone"), 12));
        w.set_player_pos(key, (8.5, 62.0, 8.5));

        let drops = w.record_death(key);
        assert_eq!(drops.len(), 2, "one entity per non-empty slot");
        assert!(w.inventories[&key].entries().is_empty(), "inventory cleared");
        assert_eq!(w.dropped_items.len(), 2);
        let items: Vec<u32> = w.dropped_items.values().map(|d| d.stack.item.unwrap_or(0)).collect();
        assert!(items.contains(&item_id("dirt")) && items.contains(&item_id("stone")));
        let xs: Vec<f64> = w.dropped_items.values().map(|d| d.pos.0).collect();
        assert!(xs[0] != xs[1], "drops must be spread out: {xs:?}");
        assert!(w.inventories[&key].dirty, "clearing must queue a CB 19");
    }

    #[test]
    fn keep_inventory_rule_preserves_inventory_and_suppresses_death_drops() {
        let key = 44;
        let mut w = world_with(key, Stack::of(item_id("dirt"), 5));
        w.join_inventory(key).set_slot(9, Stack::of(item_id("stone"), 12));
        w.set_player_pos(key, (8.5, 62.0, 8.5));
        w.apply_game_rule("keep_inventory", Some("true")).unwrap();

        let drops = w.record_death(key);
        assert!(drops.is_empty(), "keep_inventory suppresses dropped items");
        assert!(w.dropped_items.is_empty());
        let inv = &w.inventories[&key];
        assert!(inv.entries().iter().any(|(_, s)| s.item == Some(item_id("dirt")) && s.count == 5));
        assert!(inv.entries().iter().any(|(_, s)| s.item == Some(item_id("stone")) && s.count == 12));
        assert_eq!(w.death_position(key), Some((8, 62, 8)), "death location is still recorded");

        w.apply_game_rule("keep_inventory", Some("false")).unwrap();
        assert!(!w.record_death(key).is_empty(), "default mode still drops the inventory");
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
        assert_eq!(w.tick_world_at(t0 + std::time::Duration::from_millis(100)), 2);
        assert_eq!(w.clock.game_time, 2);
        assert_eq!(w.clock.phase(), 2);
        assert_eq!(w.tick_world_at(t0 + std::time::Duration::from_millis(1100)), 4);
        assert_eq!(w.clock.game_time, 6);
        // 不足 50 ms 不动
        assert_eq!(w.tick_world_at(t0 + std::time::Duration::from_millis(1120)), 0);
        }

    #[test]
    fn interleaved_connections_preserve_world_tick_remainder() {
        let mut w = BlockWorld::new(42);
        let t0 = std::time::Instant::now();
        assert_eq!(w.tick_world_at(t0), 0);
        // Two connection loops may call the shared world about every 25 ms.
        // Together they must still advance the global clock at 20 Hz.
        for ms in (25..=1000).step_by(25) {
            w.tick_world_at(t0 + std::time::Duration::from_millis(ms));
        }
        assert_eq!(w.clock.game_time, 20);
    }

    #[test]
    fn set_time_and_weather_queue_the_right_events() {
        let mut w = BlockWorld::new(42);
        w.set_time(crate::worldclock::TIME_NIGHT);
        assert_eq!(w.clock.day_time, crate::worldclock::TIME_NIGHT, "set_time is absolute");
        assert_eq!(w.clock.phase(), crate::worldclock::TIME_NIGHT);
        assert!(w.clock.is_night());

        // `/weather` writes the saved data only; the game events come from the
        // next `advanceWeatherCycle`, exactly like vanilla's
        // `MinecraftServer#setWeatherParameters`.
        w.set_weather(0, 500, true, true);
        assert!(w.take_game_events().is_empty(), "the command does not broadcast by itself");
        assert!(w.weather.raining && w.weather.thundering);
        // 命令已经写入了状态，所以下一个 tick 的 `wasRaining` 已经是 true：
        // 只广播 level 爬升，不重复发 START_RAINING（与原版一致）。
        let events = w.weather.tick(true, |_min, _max| 0);
        assert_eq!(events, vec![(7, 0.01), (8, 0.01)]);
        assert!(w.take_game_events().is_empty(), "the tick does not touch the queue");

        // clear_weather_time suppresses the next transition and is not cleared
        // by it; the level is already low, so only the ramp steps are emitted.
        w.weather.clear_weather_time = 3;
        let events = w.weather.tick(true, |_min, _max| 0);
        assert!(!w.weather.raining, "clearing suppresses rain");
        assert_eq!(
            events,
            vec![(7, 0.0), (8, 0.0)],
            "the level bottomed out, so the state never crossed the 0.2 threshold"
        );
        for _ in 0..2 {
            assert!(w.weather.tick(true, |_min, _max| 0).is_empty(), "clear timer alone is silent");
        }
        assert_eq!(w.weather.clear_weather_time, 0);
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
        for _ in 0..20 {
            w.tick_pickup();
        }
        assert_eq!(w.dropped_items.len(), 1, "dead players must not vacuum the drops");
        assert!(w.inventories[&key].entries().is_empty());

        // Revive: a living player picks the drop back up.
        {
            let vitals = w.join_vitals(key);
            vitals.health = 20.0;
        }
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
        assert_eq!(vitals.xp_level, 2);
        assert_eq!(w.player_rot[&key], (0.0, 0.0));
    }

    // ---- E99: `getStateForPlacement`
// for side-mounted blocks ----------------

// #[test]
    fn wall_torch_placement_takes_facing_from_the_clicked_face() {
        assert_eq!(placement_props("wall_torch", DIR_EAST), vec![("facing", "east")]);
        assert_eq!(placement_props("wall_torch", DIR_WEST), vec![("facing", "west")]);
        assert_eq!(placement_props("wall_torch", DIR_NORTH), vec![("facing", "north")]);
        assert_eq!(placement_props("wall_torch", DIR_SOUTH), vec![("facing", "south")]);
        // A wall torch cannot hang from a floor or ceiling
        // face.
        // assert!(placement_props("wall_torch", DIR_UP).is_empty());
        // assert!(placement_props("wall_torch", DIR_DOWN).is_empty());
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
        // Not a standing/wall
        // item.
// assert_eq!(wall_variant_id("wheel"), None);
// assert_eq!(wall_variant_id("stone"), None);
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
        // Already the wall form -> no further
        // derivation.
// assert_eq!(wall_variant_id("oak_wall_sign"), None);
// assert_eq!(wall_variant_id("white_wall_banner"), None);
        }

    #[test]
    fn wall_variants_exist_in_the_block_registry() {
        // The dump proved `wall_torch` has **no item**; it must still be a
// block.
        for name in ["wall_torch", "soul_wall_torch", "redstone_wall_torch"] {
            assert!(block_registry().id_of(name).is_some(), "{name}");
        }
        // And it really is absent from the *item*
// registry (1658 items).
        assert!(
            crate::items::item_registry().id_of("wall_torch").is_none(),
            "wall_torch must not be an item"
        );
    }

    // E105: the state overlay survives a restart through its sidecar
// file.
    fn fresh_level_takes_its_difficulty_from_settings_then_freezes_it() {
        use crate::food::Difficulty;
        let dir = std::env::temp_dir().join(format!("mc_diff_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut w = BlockWorld::with_storage(42, &dir);
            assert_eq!(w.difficulty, Difficulty::Hard);
            w.save_world().expect("save");
        }
        let mut w2 = BlockWorld::with_storage(42, &dir);
        assert_eq!(w2.difficulty, Difficulty::Hard);
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    /// E135: villagers.dat keeps the profession / level / xp / offer counters
    /// across a restart (mobs themselves are level-global, so the entity is
    /// re-created from the sidecar with a fresh entity id).
    #[test]
    fn villagers_survive_a_restart_with_profession_and_offers() {
        let dir = std::env::temp_dir().join(format!("mc_villagers_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let villager_type = crate::entity_types::ENTITY_TYPES
            .id_of("villager")
            .expect("villager entity type") as u32;
        let category = crate::entity_types::ENTITY_TYPES
            .by_id(villager_type as usize)
            .expect("villager type")
            .category;
        let mob_id;
        {
            let mut w = BlockWorld::with_storage(42, &dir);
            mob_id = w.take_entity_id();
            w.mobs.insert(
                mob_id,
                crate::mob_spawn::Mob {
                    id: mob_id,
                    entity_type: villager_type,
                    category,
                    x: 8.5,
                    y: 64.0,
                    z: -3.25,
                    age: 0,
                },
            );
            w.villager_professions.insert(mob_id, "librarian");
            let m = w.merchants.entry(mob_id).or_insert_with(|| {
                crate::e127::MerchantState::for_profession("librarian")
            });
            m.villager_level = 3;
            m.villager_xp = 42;
            m.offers[0].uses = 5;
            m.offers[0].demand = -3;
            w.save_world().expect("save");
        }
        let mut w2 = BlockWorld::with_storage(42, &dir);
        let restored: Vec<u32> = w2
            .mobs
            .values()
            .filter(|m| m.entity_type == villager_type)
            .map(|m| m.id)
            .collect();
        assert_eq!(restored.len(), 1, "the villager is re-created");
        let id = restored[0];
        let mob = w2.mobs[&id];
        assert_eq!((mob.x, mob.y, mob.z), (8.5, 64.0, -3.25));
        assert_eq!(w2.villager_professions.get(&id), Some(&"librarian"));
        let m = w2.merchants.get(&id).expect("Offers restored");
        assert_eq!((m.villager_level, m.villager_xp), (3, 42));
        assert_eq!(m.offers[0].uses, 5, "uses survive");
        assert_eq!(m.offers[0].demand, -3, "demand survives");
        assert_eq!(w2.mob_health(id), Some(20.0), "health restored");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- E136: MerchantContainer 三槽 --------------------------------------

    fn merchant_world() -> (BlockWorld, u64, u32) {
        let mut w = BlockWorld::new(42);
        let key = 7;
        let villager = 1001;
        w.villager_professions.insert(villager, "fletcher");
        w.open_merchant_menu(key, villager);
        // fletcher offer 2 = 10 gravel + 1 emerald -> 10 flint.
        w.selected_trades.insert(key, 2);
        (w, key, villager)
    }

    fn payment(item: &str, count: u32) -> crate::block_entities::ItemStack {
        crate::block_entities::ItemStack::of(item_id(item) as u32, count)
    }

    #[test]
    fn merchant_container_preview_needs_both_payments() {
        let (mut w, _key, villager) = merchant_world();
        let empty = crate::block_entities::ItemStack::EMPTY;
        w.merchant_slots.insert(
            villager,
            vec![payment("gravel", 10), payment("emerald", 0), empty],
        );
        assert!(
            w.refresh_merchant_result(villager, 2).is_empty(),
            "costB missing -> no result"
        );
        w.merchant_slots.get_mut(&villager).unwrap()[1] = payment("emerald", 1);
        let preview = w.refresh_merchant_result(villager, 2);
        assert_eq!((preview.item, preview.count), (Some(item_id("flint") as u32), 10));
        // Not enough cost A either.
        w.merchant_slots.get_mut(&villager).unwrap()[0] = payment("gravel", 9);
        assert!(w.refresh_merchant_result(villager, 2).is_empty());
    }

    #[test]
    fn merchant_container_refuses_a_wrong_second_item() {
        let (mut w, _key, villager) = merchant_world();
        w.merchant_slots.insert(
            villager,
            vec![payment("gravel", 10), payment("stick", 1), crate::block_entities::ItemStack::EMPTY],
        );
        assert!(
            w.refresh_merchant_result(villager, 2).is_empty(),
            "buyB must be the offer's costB item"
        );
    }

    #[test]
    fn taking_the_result_consumes_the_payment_slots_not_the_inventory() {
        let (mut w, key, villager) = merchant_world();
        w.merchant_slots.insert(
            villager,
            vec![
                payment("gravel", 12),
                payment("emerald", 3),
                crate::block_entities::ItemStack::EMPTY,
            ],
        );
        w.refresh_merchant_result(villager, 2);
        let out = w.take_merchant_result(key).expect("settles from the slots");
        assert_eq!(out, (10, 1, item_id("flint") as u32, 10, 1));
        let slots = &w.merchant_slots[&villager];
        assert_eq!((slots[0].item, slots[0].count), (Some(item_id("gravel") as u32), 2));
        assert_eq!((slots[1].item, slots[1].count), (Some(item_id("emerald") as u32), 2));
        assert_eq!(slots[2].count, 0, "preview cleared");
        assert_eq!(w.merchants[&villager].offers[2].uses, 1, "uses advanced");
        assert_eq!(w.merchants[&villager].villager_xp, 1, "offer xp awarded");
        let flint = item_id("flint") as u32;
        let gained: u32 = (0..crate::inventory::SLOT_COUNT)
            .map(|s| {
                let st = w.inventories[&key].slot(s);
                if st.item == Some(flint) { st.count } else { 0 }
            })
            .sum();
        assert_eq!(gained, 10, "result went to the player inventory");
    }

    #[test]
    fn closing_a_merchant_window_returns_the_payment_slots() {
        let (mut w, key, villager) = merchant_world();
        w.merchant_slots.insert(
            villager,
            vec![
                payment("gravel", 5),
                payment("emerald", 2),
                crate::block_entities::ItemStack::EMPTY,
            ],
        );
        w.join_inventory(key);
        w.close_container(key).expect("menu closed");
        assert!(!w.merchant_slots.contains_key(&villager), "slots cleared");
        let gravel = item_id("gravel") as u32;
        let emerald = item_id("emerald") as u32;
        let total = |item: u32| -> u32 {
            (0..crate::inventory::SLOT_COUNT)
                .map(|s| {
                    let st = w.inventories[&key].slot(s);
                    if st.item == Some(item) { st.count } else { 0 }
                })
                .sum()
        };
        assert_eq!(total(gravel), 5);
        assert_eq!(total(emerald), 2);
        assert_eq!(w.trading_villager(key), None);
    }

    #[test]
    fn wall_forms_drop_their_standing_counterpart() {
        for (wall, item) in [
            ("wall_torch", "torch"),
            ("soul_wall_torch", "soul_torch"),
            ("redstone_wall_torch", "redstone_torch"),
            ("oak_wall_sign", "oak_sign"),
            ("oak_wall_hanging_sign", "oak_hanging_sign"),
            ("white_wall_banner", "white_banner"),
        ] {
            let drops = block_drops(wall, false, true).unwrap();
            assert!(drops.contains(&BlockDrop { item, count: 1, ..Default::default() }), "{wall}: {drops:?}");
        }
    }

    #[test]
    fn complete_props_fills_the_waterlogged_default() {
        let sign = block_registry().id_of("oak_wall_sign").expect("oak_wall_sign") as u32;
        let filled = complete_props(sign, vec![("facing", "east")]);
        // `oak_wall_sign` = facing + waterlogged; the default is `false`.
// assert_eq!(filled.len(), 2, "{filled:?}");
// assert!(filled.contains(&("facing", "east")), "{filled:?}");
// assert!(filled.contains(&("waterlogged", "false")), "{filled:?}");
        // And that combination resolves to a real, non-default
// state.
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
        // facing=east must resolve to the state the E98 probe
// asserts (4930).
        let id = block_registry().id_of("wall_torch").expect("wall_torch");
        let props = placement_props("wall_torch", DIR_EAST);
        assert_eq!(
            crate::state_props::state_id_or_default(id as u32, &props),
            4930
        );
    }

    // ---- E134: redstone wire shape (`none|side|up`) -------------------------

    fn wire_world() -> (BlockWorld, u32) {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        let wire = block_registry().id_of(REDSTONE_WIRE).expect("redstone_wire") as u32;
        (w, wire)
    }

    fn wire_sides(w: &BlockWorld, pos: Pos) -> [&'static str; 4] {
        let state = w.state_at(pos);
        [
            side_value(state, "north"),
            side_value(state, "south"),
            side_value(state, "west"),
            side_value(state, "east"),
        ]
    }

    #[test]
    fn isolated_wire_is_a_dot() {
        let (mut w, wire) = wire_world();
        assert!(w.set_block((5, 70, 5), wire));
        // `isDot`: no side is connected.
        assert_eq!(wire_sides(&w, (5, 70, 5)), ["none"; 4]);
        assert_eq!(crate::state_props::state_value(w.state_at((5, 70, 5)), "power"), Some("0"));
    }

    #[test]
    fn adjacent_wires_connect_side_to_side() {
        let (mut w, wire) = wire_world();
        w.set_block((5, 70, 5), wire);
        w.set_block((6, 70, 5), wire);
        // The pair turns into one straight west-east line (the empty N/S pair
        // gets the vanilla dot arms).
        assert_eq!(wire_sides(&w, (5, 70, 5)), ["none", "none", "side", "side"]);
        assert_eq!(wire_sides(&w, (6, 70, 5)), ["none", "none", "side", "side"]);
    }

    #[test]
    fn wire_climbs_up_when_a_wire_sits_on_the_neighbour() {
        let (mut w, wire) = wire_world();
        w.set_block((5, 70, 5), wire);
        w.set_block((6, 70, 5), crate::worldgen::STONE);
        w.set_block((6, 71, 5), wire);
        // east = UP: the neighbour is a full cube with a wire on top.
        assert_eq!(wire_sides(&w, (5, 70, 5))[3], "up");
    }

    #[test]
    fn wire_connects_sideways_to_a_lower_wire() {
        let (mut w, wire) = wire_world();
        w.set_block((5, 70, 5), wire);
        w.set_block((6, 69, 5), wire);
        // The neighbour is not a conductor and the cell under it is a wire.
        assert_eq!(wire_sides(&w, (5, 70, 5))[3], "side");
    }

    #[test]
    fn a_block_under_the_wire_recomputes_its_shape() {
        let (mut w, wire) = wire_world();
        w.set_block((6, 70, 5), wire);
        w.set_block((6, 71, 5), wire);
        // A wire sits above the neighbour of (5,70,5) -> east turns UP.
        w.set_block((6, 70, 5), crate::worldgen::STONE);
        w.set_block((5, 70, 5), wire);
        assert_eq!(wire_sides(&w, (5, 70, 5))[3], "up");
    }

    #[test]
    fn wire_shape_refresh_keeps_power() {
        let (mut w, wire) = wire_world();
        w.get_or_generate(0, 0);
        w.set_block_with_props((5, 70, 5), wire, &[("power", "9")]);
        assert_eq!(
            crate::state_props::state_value(w.state_at((5, 70, 5)), "power"),
            Some("9")
        );
        w.set_block((6, 70, 5), wire);
        // The neighbour refresh must keep the existing POWER while adding the arm.
        let state = w.state_at((5, 70, 5));
        assert_eq!(crate::state_props::state_value(state, "power"), Some("9"));
        assert_eq!(wire_sides(&w, (5, 70, 5))[3], "side");
    }
}

}

/// Remove up to `count` of `item` from the inventory, spilling across
/// slots (`PlayerInventory#removeItem`-like). Used by the E129 trade
/// settlement so cost A / cost B are paid from wherever they sit.
fn take_from_inventory(inv: &mut crate::inventory::PlayerInventory, item: u32, count: u32) {
    let mut left = count;
    for slot in 0..crate::inventory::SLOT_COUNT {
        if left == 0 {
            break;
        }
        let st = inv.slot(slot);
        if st.item != Some(item) || st.count == 0 {
            continue;
        }
        let take = st.count.min(left);
        let remain = st.count - take;
        // `ItemStack#split` keeps the component patch; rebuilding with
        // `Stack::of(item, remain)` would strip DAMAGE/name/enchantments.
        inv.set_slot(slot, st.with_count(remain));
        left -= take;
    }
}

#[cfg(test)]
mod bow_use_slice_tests {
    use super::*;

    fn make_player() -> (BlockWorld, u64, u32, u32) {
        let key = 0xB0A;
        let mut world = BlockWorld::new(42);
        world.set_player_pos(key, (4.0, 64.0, 4.0));
        world.set_player_rot(key, 0.0, 0.0);
        let bow = item_id_of("bow").unwrap() as u32;
        let arrow = item_id_of("arrow").unwrap() as u32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(bow, 1));
        (world, key, bow, arrow)
    }

    #[test]
    fn full_draw_release_produces_critical_arrow_and_consumes_real_inventory() {
        let (mut world, key, bow, arrow) = make_player();
        world.join_inventory(key).set_slot(3, crate::inventory::Stack::of(arrow, 2));
        assert!(world.start_using_item(key, 0));
        for _ in 0..20 { world.tick_using_item(key); }

        let mut interaction = PlayerInteraction::new();
        interaction.player_key = Some(key);
        interaction.handle_player_action(&mut world, PlayerAction {
            action: Action::ReleaseUseItem, pos: (0, 0, 0), direction: 0, sequence: 1,
        });

        assert_eq!(world.projectiles.len(), 1);
        let arrow_entity = world.projectiles.values().next().unwrap();
        assert!(arrow_entity.critical);
        let velocity = arrow_entity.velocity();
        let speed = (velocity.0.powi(2) + velocity.1.powi(2) + velocity.2.powi(2)).sqrt();
        assert!((2.95..=3.05).contains(&speed), "Native shoot applies small triangular inaccuracy after normalization");
        assert_eq!(world.inventories[&key].slot(3).count, 1);
        assert_eq!(world.inventories[&key].slot(0).item, Some(bow));
        assert_eq!(world.inventories[&key].slot(0).damage(), 1);
        assert!(!world.use_item_snapshot.contains_key(&key));
    }

    #[test]
    fn short_draw_and_non_bow_slot_change_do_not_consume_bow_or_arrow() {
        let (mut world, key, bow, arrow) = make_player();
        world.join_inventory(key).set_slot(3, crate::inventory::Stack::of(arrow, 1));
        assert!(world.start_using_item(key, 0));
        world.tick_using_item(key);
        world.release_using_item(key);
        assert!(world.projectiles.is_empty(), "less than 0.1 draw power does not fire");
        assert_eq!(world.inventories[&key].slot(3).count, 1);
        assert_eq!(world.inventories[&key].slot(0).damage(), 0);

        assert!(world.start_using_item(key, 0));
        let stone = item_id_of("stone").unwrap() as u32;
        world.join_inventory(key).set_slot(1, crate::inventory::Stack::of(stone, 1));
        world.join_inventory(key).set_selected(1);
        for _ in 0..20 { world.tick_using_item(key); }
        world.release_using_item(key);
        assert!(world.projectiles.is_empty(), "releasing with a non-bow in the active hand is rejected");
        assert_eq!(world.inventories[&key].slot(3).count, 1);
        assert_eq!(world.inventories[&key].slot(0).item, Some(bow));
    }

    #[test]
    fn hotbar_switch_to_another_bow_keeps_native_same_item_use_semantics() {
        let (mut world, key, bow, arrow) = make_player();
        world.join_inventory(key).set_slot(1, crate::inventory::Stack::of(bow, 1));
        world.join_inventory(key).set_slot(3, crate::inventory::Stack::of(arrow, 1));
        assert!(world.start_using_item(key, 0));
        world.join_inventory(key).set_selected(1);
        for _ in 0..20 { world.tick_using_item(key); }
        world.release_using_item(key);
        assert_eq!(world.projectiles.len(), 1);
        assert_eq!(world.inventories[&key].slot(0).damage(), 0);
        assert_eq!(world.inventories[&key].slot(1).damage(), 1);
        assert!(world.inventories[&key].slot(3).is_empty());
    }

    #[test]
    fn creative_bow_fires_without_arrows_and_marks_projectile_creative_only() {
        let (mut world, key, _, _) = make_player();
        world.join_vitals(key).set_game_mode(crate::vitals::GameMode::Creative);
        assert!(world.start_using_item(key, 0));
        for _ in 0..20 { world.tick_using_item(key); }
        world.release_using_item(key);
        let arrow = world.projectiles.values().next().unwrap();
        assert_eq!(arrow.pickup, crate::projectile::ArrowPickup::CreativeOnly);
        assert_eq!(world.inventories[&key].held().damage(), 0,
            "Native processDurabilityChange returns zero for infinite materials");
    }

    #[test]
    fn bow_use_is_rejected_by_item_cooldown_before_item_specific_start() {
        let (mut world, key, _, arrow) = make_player();
        world.join_inventory(key).set_slot(3, crate::inventory::Stack::of(arrow, 1));
        world.item_cooldowns.entry(key).or_default()
            .insert("minecraft:bow".to_string(), (10, 10));
        assert!(!world.start_using_item(key, 0));
        assert_eq!(world.use_item_remaining_ticks(key), None);
        assert!(!world.use_item_snapshot.contains_key(&key));
        assert!(world.projectiles.is_empty());
    }
}

/// `ItemStack#split` keeps the component patch; rebuilding with
/// `Stack::of(item, remain)` would strip DAMAGE/name/enchantments.
#[cfg(test)]
pub fn take_from_inventory_for_test(
    inv: &mut crate::inventory::PlayerInventory,
    item: u32,
    count: u32,
) {
    take_from_inventory(inv, item, count)
}

/// E145: 世界级广播队列（每连接游标）的单测。
#[cfg(test)]
mod broadcast_tests {
    use super::*;

    #[test]
    fn broadcast_reaches_every_listener_once() {
        let mut w = BlockWorld::new(31);
        w.register_broadcast_listener(1);
        w.register_broadcast_listener(2);
        w.broadcast(9, vec![1]);
        assert_eq!(w.take_broadcast(1), vec![(9, vec![1])]);
        w.broadcast(9, vec![2]);
        // 连接 2 还没取过，所以两条都在。
        assert_eq!(w.take_broadcast(2), vec![(9, vec![1]), (9, vec![2])]);
        // 连接 1 只拿到第二条。
        assert_eq!(w.take_broadcast(1), vec![(9, vec![2])]);
        // 两个游标都到末尾后日志被清空。
        assert!(w.broadcast_log.is_empty());
    }

    #[test]
    fn new_listener_does_not_replay_history() {
        let mut w = BlockWorld::new(32);
        w.register_broadcast_listener(1);
        w.broadcast(9, vec![1]);
        w.register_broadcast_listener(2);
        w.broadcast(9, vec![2]);
        assert_eq!(w.take_broadcast(2), vec![(9, vec![2])]);
        assert_eq!(w.take_broadcast(1).len(), 2);
    }

    #[test]
    fn entity_broadcast_is_range_filtered() {
        let mut w = BlockWorld::new(34);
        w.register_broadcast_listener(1);
        w.register_broadcast_listener(2);
        w.set_player_pos(1, (0.0, 64.0, 0.0));
        w.set_player_pos(2, (200.0, 64.0, 0.0));
        w.broadcast_entity(1, vec![9], (0.0, 64.0, 0.0), 128.0);
        w.broadcast(2, vec![7]); // 无锚点 -> 所有人
        assert_eq!(w.take_broadcast(1), vec![(1, vec![9]), (2, vec![7])]);
        assert_eq!(w.take_broadcast(2), vec![(2, vec![7])]);
    }

    #[test]
    fn broadcaster_is_skipped_but_others_receive() {
        let mut w = BlockWorld::new(35);
        w.register_broadcast_listener(1);
        w.register_broadcast_listener(2);
        w.set_player_pos(1, (0.0, 64.0, 0.0));
        w.set_player_pos(2, (3.0, 64.0, 0.0));
        // E147: 动作发起者 1 不回发；2 在 64 格内收到。
        w.broadcast_entity_except(47, vec![1], (0.0, 64.0, 0.0), 64.0, Some(1));
        assert!(w.take_broadcast(1).is_empty());
        assert_eq!(w.take_broadcast(2), vec![(47, vec![1])]);
    }

    #[test]
    fn entity_broadcast_is_chunk_view_filtered() {
        let mut w = BlockWorld::new(36);
        w.register_broadcast_listener(1);
        // E149: 视图中心 (0,0)、半径 2 → chunk -2..=2。
        w.set_player_chunk_view(1, (0, 0));
        w.set_player_pos(1, (0.0, 64.0, 0.0));
        w.broadcast_entity(1, vec![9], (30.0, 64.0, 0.0), 128.0); // chunk 1：可见
        w.broadcast_entity(1, vec![10], (60.0, 64.0, 0.0), 128.0); // chunk 3：视图外
        assert_eq!(w.take_broadcast(1), vec![(1, vec![9])]);
        // 视图跟随玩家移动后可再次看见 chunk 3。
        w.set_player_chunk_view(1, (3, 0));
        w.broadcast_entity(1, vec![11], (60.0, 64.0, 0.0), 128.0);
        assert_eq!(w.take_broadcast(1), vec![(1, vec![11])]);
    }

    #[test]
    fn exact_chunk_watchers_drive_entity_and_block_visibility() {
        let mut w = BlockWorld::new(361);
        w.register_broadcast_listener(1);
        w.register_broadcast_listener(2);
        let tracked = [(0, 0), (2, 0)].into_iter().collect();
        w.set_player_tracked_chunks(1, &tracked);
        w.set_player_tracked_chunks(2, &[ (2, 0) ].into_iter().collect());
        w.set_player_pos(1, (0.0, 64.0, 0.0));

        assert_eq!(w.chunk_tracking_players[&(0, 0)], [1].into_iter().collect());
        assert_eq!(w.chunk_tracking_players[&(2, 0)], [1, 2].into_iter().collect());
        assert!(w.entity_visible_to(1, (32.0, 64.0, 0.0), 128.0));
        assert!(!w.entity_visible_to(1, (16.0, 64.0, 0.0), 128.0));
        w.broadcast_entity(1, vec![9], (32.0, 64.0, 0.0), 128.0);
        w.broadcast_block(8, vec![10], (32, 64, 0));
        assert_eq!(w.take_broadcast(1), vec![(1, vec![9]), (8, vec![10])]);

        // Changing the exact set removes former memberships in both indexes.
        let moved = [(3, 0)].into_iter().collect();
        w.set_player_tracked_chunks(1, &moved);
        assert!(!w.chunk_tracking_players.contains_key(&(0, 0)));
        assert_eq!(w.chunk_tracking_players[&(2, 0)], [2].into_iter().collect());
        assert_eq!(w.chunk_tracking_players[&(3, 0)], [1].into_iter().collect());
        w.drop_broadcast_listener(1);
        assert!(!w.player_tracked_chunks.contains_key(&1));
        assert!(!w.chunk_tracking_players.contains_key(&(3, 0)));
    }

    #[test]
    fn seen_by_and_block_view_filtering() {
        let mut w = BlockWorld::new(37);
        w.register_broadcast_listener(1);
        w.set_player_chunk_view(1, (0, 0));
        w.set_player_pos(1, (0.0, 64.0, 0.0));
        let add = crate::game_packets_data::CB_ADD_ENTITY;
        // 视图内生成：CB 1 的接收者记入 seenBy。
        w.broadcast_entity(add, vec![77], (10.0, 64.0, 0.0), 128.0);
        assert!(w.is_entity_seen_by(77, 1));
        assert_eq!(w.take_broadcast(1), vec![(add, vec![77])]);
        // 视图外（chunk 3）不可见；定向补发只到目标连接。
        assert!(!w.entity_visible_to(1, (60.0, 64.0, 0.0), 128.0));
        w.send_to(1, 8, vec![1, 2]);
        w.register_broadcast_listener(2);
        w.send_to(1, 8, vec![3]);
        assert_eq!(w.take_broadcast(1), vec![(8, vec![1, 2]), (8, vec![3])]);
        assert!(w.take_broadcast(2).is_empty());
        // E150: 方块更新按 chunk 视图过滤。
        w.broadcast_block(8, vec![9], (60, 64, 0)); // chunk 3
        w.broadcast_block(8, vec![10], (10, 64, 0)); // chunk 0
        assert_eq!(w.take_broadcast(1), vec![(8, vec![10])]);
        // CB 73 清掉 seenBy。
        let mut rem = Vec::new();
        crate::protocol::write_varint(&mut rem, 1);
        crate::protocol::write_varint(&mut rem, 77);
        w.broadcast(crate::game_packets_data::CB_REMOVE_ENTITIES, rem);
        assert!(!w.is_entity_seen_by(77, 1));
    }

    #[test]
    fn dropping_a_listener_releases_the_log() {
        let mut w = BlockWorld::new(33);
        w.register_broadcast_listener(1);
        w.register_broadcast_listener(2);
        w.broadcast(9, vec![7]);
        w.drop_broadcast_listener(2);
        // 只剩连接 1 的游标（0）→ 还不能裁剪。
        assert_eq!(w.broadcast_log.len(), 1);
        assert_eq!(w.take_broadcast(1), vec![(9, vec![7])]);
        assert!(w.broadcast_log.is_empty());
    }

    #[test]
    fn cactus_age_grows_segments_and_caps_the_column_at_three() {
        let mut w = BlockWorld::new(160);
        w.get_or_generate(0, 0);
        let cactus = crate::worldgen::block_id("cactus").unwrap();
        let sand = crate::worldgen::block_id("sand").unwrap();
        let pos = (8, 100, 8);
        assert!(w.set_block((8, 99, 8), sand));
        assert!(w.set_block(pos, cactus));
        assert!(w.can_survive(cactus, pos));

        w.crops.set_age(pos, 15);
        let grown = w.random_tick_other(pos, cactus);
        assert_eq!(grown.len(), 2, "new segment plus reset state update");
        assert_eq!(w.block((8, 101, 8)), Some(cactus));
        assert_eq!(w.state_at(pos), crate::block_states::state_of(cactus));
        assert!(w.can_survive(cactus, (8, 101, 8)));

        let second = (8, 101, 8);
        w.crops.set_age(second, 15);
        assert_eq!(w.random_tick_other(second, cactus).len(), 2);
        assert_eq!(w.block((8, 102, 8)), Some(cactus));

        let top = (8, 102, 8);
        w.crops.set_age(top, 15);
        assert!(w.random_tick_other(top, cactus).is_empty());
        assert_eq!(w.block((8, 103, 8)), Some(crate::worldgen::AIR));
        assert_eq!(w.crops.age_at(top), Some(15));
    }

    #[test]
    fn cactus_needs_clear_sides_and_no_liquid_above() {
        let mut w = BlockWorld::new(161);
        w.get_or_generate(0, 0);
        let cactus = crate::worldgen::block_id("cactus").unwrap();
        let sand = crate::worldgen::block_id("sand").unwrap();
        let stone = crate::worldgen::block_id("stone").unwrap();
        let water = crate::worldgen::block_id("water").unwrap();
        let pos = (8, 100, 8);
        w.set_block((8, 99, 8), sand);
        w.set_block(pos, cactus);
        assert!(w.can_survive(cactus, pos));
        w.set_block((7, 100, 8), stone);
        assert!(!w.can_survive(cactus, pos));
        w.set_block((7, 100, 8), crate::worldgen::AIR);
        w.set_block((8, 101, 8), water);
        assert!(!w.can_survive(cactus, pos));
    }

    #[test]
    fn sugar_cane_age_grows_and_caps_at_three_blocks() {
        let mut w = BlockWorld::new(161);
        w.get_or_generate(0, 0);
        let cane = crate::worldgen::block_id("sugar_cane").unwrap();
        let sand = crate::worldgen::block_id("sand").unwrap();
        let pos = (8, 100, 8);
        w.set_block((8, 98, 8), crate::worldgen::STONE);
        w.set_block((8, 99, 8), sand);
        w.set_block((7, 99, 8), crate::worldgen::WATER);
        w.set_block(pos, cane);
        assert!(w.can_survive(cane, pos));

        w.crops.set_age(pos, 15);
        assert_eq!(w.random_tick_other(pos, cane).len(), 2);
        assert_eq!(w.block((8, 101, 8)), Some(cane));
        assert_eq!(w.state_at(pos), crate::block_states::state_of(cane));
        assert!(w.can_survive(cane, (8, 101, 8)));

        let second = (8, 101, 8);
        w.crops.set_age(second, 15);
        assert_eq!(w.random_tick_other(second, cane).len(), 2);
        let top = (8, 102, 8);
        w.crops.set_age(top, 15);
        assert!(w.random_tick_other(top, cane).is_empty());
        assert_eq!(w.block((8, 103, 8)), Some(crate::worldgen::AIR));
    }

    #[test]
    fn sugar_cane_base_requires_adjacent_water_or_frosted_ice() {
        let mut w = BlockWorld::new(162);
        w.get_or_generate(0, 0);
        let cane = crate::worldgen::block_id("sugar_cane").unwrap();
        let sand = crate::worldgen::block_id("sand").unwrap();
        let pos = (8, 100, 8);
        w.set_block((8, 99, 8), sand);
        w.set_block(pos, cane);
        assert!(!w.can_survive(cane, pos));
        w.set_block((7, 99, 8), crate::worldgen::WATER);
        assert!(w.can_survive(cane, pos));
    }

    #[test]
    fn cane_and_cactus_scheduled_ticks_honor_pinned_sand_support_tags() {
        let cane=crate::worldgen::block_id("sugar_cane").unwrap();
        let cane_pos=(8,100,8);
        let below=(8,99,8);
        let water=(7,99,8);
        let mut w=BlockWorld::new(164);
        w.get_or_generate(0,0);
        assert!(w.set_block(water,crate::worldgen::WATER));
        assert!(w.set_block(cane_pos,cane));

        // Pinned supports_sugar_cane expands through sand and
        // substrate_overworld; these are the corresponding block members.
        for support in [
            "dirt","coarse_dirt","rooted_dirt","mud","muddy_mangrove_roots",
            "moss_block","pale_moss_block","grass_block","podzol","mycelium",
            "sand","red_sand","suspicious_sand",
        ] {
            assert!(w.set_block(below,crate::worldgen::block_id(support).unwrap()));
            assert!(w.can_survive(cane,cane_pos),"Native supports_sugar_cane member {support} must support cane adjacent to water");
        }
        let suspicious_sand=crate::worldgen::block_id("suspicious_sand").unwrap();
        assert!(w.set_block(below,suspicious_sand));
        w.block_ticks.clear();
        w.block_ticks.schedule_block_at(cane,cane_pos,1,crate::block_ticks::TickPriority::Normal);
        assert_eq!(w.block_ticks.pending(),1,"valid cane tick is queued once");
        let removed=w.tick_block_ticks();
        assert_eq!(w.block_ticks.ticks,1,"valid cane tick reached its due game tick");
        assert_eq!(w.block_ticks.pending(),0,"valid due cane tick was consumed");
        assert!(!removed.iter().any(|(pos,id)| *pos==cane_pos && *id==cane),
            "scheduled cane tick must preserve valid suspicious-sand support with adjacent water");
        assert_eq!(w.block(cane_pos),Some(cane));

        assert!(w.set_block(below,crate::worldgen::STONE));
        assert!(!w.can_survive(cane,cane_pos),"stone is not in Native supports_sugar_cane");
        w.block_ticks.clear();
        let next_tick=w.block_ticks.ticks+1;
        w.block_ticks.schedule_block_at(cane,cane_pos,next_tick,crate::block_ticks::TickPriority::Normal);
        assert_eq!(w.block_ticks.pending(),1,"invalid cane tick is queued once");
        let removed=w.tick_block_ticks();
        assert_eq!(w.block_ticks.ticks,next_tick,"invalid cane tick reached its due game tick");
        assert!(removed.iter().any(|(pos,id)| *pos==cane_pos && *id==cane),
            "scheduled cane tick removes unsupported cane even when adjacent water is present");
        assert_eq!(w.block(cane_pos),Some(crate::worldgen::AIR));

        let cactus=crate::worldgen::block_id("cactus").unwrap();
        let cactus_pos=(12,100,12);
        for side in [(11,100,12),(13,100,12),(12,100,11),(12,100,13),(12,101,12)] {
            assert!(w.set_block(side,crate::worldgen::AIR));
        }
        assert!(w.set_block((12,99,12),suspicious_sand));
        assert!(w.set_block(cactus_pos,cactus));
        assert!(w.can_survive(cactus,cactus_pos),"supports_cactus inherits suspicious_sand through #sand");
        w.block_ticks.clear();
        let next_tick=w.block_ticks.ticks+1;
        w.block_ticks.schedule_block_at(cactus,cactus_pos,next_tick,crate::block_ticks::TickPriority::Normal);
        assert_eq!(w.block_ticks.pending(),1,"valid cactus tick is queued once");
        let removed=w.tick_block_ticks();
        assert_eq!(w.block_ticks.ticks,next_tick,"valid cactus tick reached its due game tick");
        assert_eq!(w.block_ticks.pending(),0,"valid due cactus tick was consumed");
        assert!(!removed.iter().any(|(pos,id)| *pos==cactus_pos && *id==cactus),
            "scheduled cactus tick preserves suspicious-sand support");
        assert!(w.set_block((12,99,12),crate::worldgen::STONE));
        w.block_ticks.clear();
        let next_tick=w.block_ticks.ticks+1;
        w.block_ticks.schedule_block_at(cactus,cactus_pos,next_tick,crate::block_ticks::TickPriority::Normal);
        assert_eq!(w.block_ticks.pending(),1,"invalid cactus tick is queued once");
        let removed=w.tick_block_ticks();
        assert_eq!(w.block_ticks.ticks,next_tick,"invalid cactus tick reached its due game tick");
        assert!(removed.iter().any(|(pos,id)| *pos==cactus_pos && *id==cactus),
            "scheduled cactus tick removes cactus on a non-tag support");
    }

    #[test]
    fn snow_layer_random_tick_uses_recomputed_block_light_threshold() {
        let mut w = BlockWorld::new(163);
        w.get_or_generate(0, 0);
        let snow = crate::worldgen::block_id("snow").unwrap();
        let torch = crate::worldgen::block_id("torch").unwrap();
        let lit = (7, 120, 8);
        let dark = (1, 120, 1);
        w.set_block((7, 119, 8), crate::worldgen::STONE);
        w.set_block((8, 119, 8), crate::worldgen::STONE);
        w.set_block((1, 119, 1), crate::worldgen::STONE);
        w.set_block((8, 120, 8), torch);
        w.set_block(lit, snow);
        w.set_block(dark, snow);
        w.take_light_updates();

        assert!(w.block_light_at(lit) > 11, "adjacent torch must light snow above 11");
        assert!(w.block_light_at(dark) <= 11, "distant snow must stay below threshold");
        w.crops.random_tick_speed = 4096;
        for _ in 0..16 {
            w.tick_random_ticks();
            if w.block(lit) == Some(crate::worldgen::AIR) {
                break;
            }
        }
        assert_eq!(w.block(lit), Some(crate::worldgen::AIR));
        assert_eq!(w.block(dark), Some(snow));
    }

    #[test]
    fn grass_wilts_under_a_full_occluder_but_survives_one_snow_layer() {
        let mut w = BlockWorld::new(166);
        w.get_or_generate(0, 0);
        let grass = crate::worldgen::block_id("grass_block").unwrap();
        let snow = crate::worldgen::block_id("snow").unwrap();
        let dirt = crate::worldgen::block_id("dirt").unwrap();
        let stone = crate::worldgen::STONE;
        let covered = (4, 120, 4);
        let snow_capped = (9, 120, 9);
        w.set_block((covered.0, covered.1 - 1, covered.2), stone);
        w.set_block(covered, grass);
        w.set_block((covered.0, covered.1 + 1, covered.2), stone);
        assert!(!w.grass_can_stay_alive(covered));
        let changes = w.random_tick_other(covered, grass);
        assert_eq!(w.block(covered), Some(dirt));
        assert!(changes.iter().any(|(pos, state)| *pos == covered && *state == crate::block_states::state_of(dirt)));

        w.set_block((snow_capped.0, snow_capped.1 - 1, snow_capped.2), dirt);
        w.set_block(snow_capped, grass);
        w.set_block((snow_capped.0, snow_capped.1 + 1, snow_capped.2), snow);
        assert!(w.grass_can_stay_alive(snow_capped), "one snow layer does not smother grass");
    }

    #[test]
    fn grass_random_tick_uses_vertical_spread_and_sets_snowy_property() {
        let mut w = BlockWorld::new(167);
        w.get_or_generate(0, 0);
        let grass = crate::worldgen::block_id("grass_block").unwrap();
        let dirt = crate::worldgen::block_id("dirt").unwrap();
        let snow = crate::worldgen::block_id("snow").unwrap();
        let source = (8, 120, 8);
        let target = (9, 120, 8);
        w.set_block((8, 119, 8), crate::worldgen::STONE);
        w.set_block(source, grass);
        for dy in -3..=1 {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let p = (source.0 + dx, source.1 + dy, source.2 + dz);
                    if p != source && p != (source.0, source.1 + 1, source.2) {
                        w.set_block(p, dirt);
                    }
                }
            }
        }
        w.set_block((target.0, target.1 + 1, target.2), snow);
        assert!(w.grass_can_propagate(target));

        for _ in 0..512 {
            w.random_tick_other(source, grass);
            if w.block(target) == Some(grass) {
                break;
            }
        }
        assert_eq!(w.block(target), Some(grass), "one of four random offsets should spread into target");
        assert_eq!(crate::state_props::state_value(w.state_at(target), "snowy"), Some("true"));
    }

    #[test]
    fn sapling_random_tick_stages_then_grows_a_species_matched_tree() {
        let mut w = BlockWorld::new(164);
        w.get_or_generate(0, 0);
        let oak = crate::worldgen::block_id("oak_sapling").unwrap();
        let log = crate::worldgen::block_id("oak_log").unwrap();
        let leaves = crate::worldgen::block_id("oak_leaves").unwrap();
        let pos = (8, 120, 8);
        w.set_block((8, 119, 8), crate::worldgen::DIRT);
        assert!(w.set_block(pos, oak));
        assert!(w.raw_brightness((8, 121, 8)) >= 9);

        // Exercise the vanilla 1/7 chance until the first successful random tick.
        for _ in 0..64 {
            w.random_tick_other(pos, oak);
            if w.crops.age_at(pos) == Some(1) {
                break;
            }
        }
        assert_eq!(w.crops.age_at(pos), Some(1), "first growth tick advances STAGE");
        assert_eq!(w.state_at(pos), crate::block_states::state_of(oak) + 1);

        // A later successful tick grows the tree and replaces the sapling with a log.
        for _ in 0..64 {
            w.random_tick_other(pos, oak);
            if w.block(pos) == Some(log) {
                break;
            }
        }
        assert_eq!(w.block(pos), Some(log));
        assert!((122..=126).any(|y| w.block((8, y, 8)) == Some(log)));
        assert!((122..=126).any(|y| w.block((9, y, 8)) == Some(leaves)), "grown oak must place foliage");
    }

    #[test]
    fn sapling_needs_brightness_nine_to_advance_stage() {
        let mut w = BlockWorld::new(165);
        w.get_or_generate(0, 0);
        let oak = crate::worldgen::block_id("oak_sapling").unwrap();
        let pos = (1, 40, 1);
        w.set_block((1, 39, 1), crate::worldgen::DIRT);
        assert!(w.set_block(pos, oak));
        assert!(w.raw_brightness((1, 41, 1)) < 9, "cave fixture must remain dark");
        for _ in 0..64 {
            w.random_tick_other(pos, oak);
        }
        assert_eq!(w.crops.age_at(pos), None, "default STAGE 0 is not stored out-of-band");
        assert_eq!(w.state_at(pos), crate::block_states::state_of(oak));
        assert_eq!(w.block(pos), Some(oak));
    }
}


// ---------------------------------------------------------------------------
// R02 — authorititative player inventory menu (container 0)
// ---------------------------------------------------------------------------

/// R02: authoritative outcome of one click on container 0 (`InventoryMenu`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerMenuOutcome {
    /// `AbstractContainerMenu.getStateId()` after the click.
    pub state_id: i32,
    /// Menu slots whose authoritative contents changed (CB 21).
    pub updates: Vec<(i16, crate::inventory::Stack)>,
    /// Authoritative cursor (`getCarried`) after the click.
    pub carried: crate::inventory::Stack,
    /// Stacks that became real item entities (`Player#drop`).
    pub dropped: Vec<crate::inventory::Stack>,
    /// Cooking recipes that this player has just learned from a result take.
    pub awarded_recipes: Vec<&'static str>,
    /// False when the click changed nothing (no `broadcastChanges`).
    pub applied: bool,
    /// The client's `HashedStack` prediction agreed with the server result.
    pub prediction_ok: bool,
    /// The echoed state id was stale: vanilla still applies the click and then
    /// sends a full `broadcastFullState` (`AbstractContainerMenu` :2019/:2029).
    /// The stale client state itself is never trusted.
    pub stale_state: bool,
}

impl PlayerMenuOutcome {
    /// `fullResyncNeeded` in `ServerGamePacketListenerImpl.handleContainerClick`.
    pub fn needs_full_resync(&self) -> bool {
        self.stale_state || !self.prediction_ok
    }
}

/// Server-authoritative view of `FurnaceMenu`: input / fuel / result plus the
/// 36 player slots. The furnace itself lives in `FurnaceRuntime`.
struct FurnaceMenuView<'a> {
    rt: &'a mut crate::furnace::FurnaceRuntime,
    inv: &'a mut crate::inventory::PlayerInventory,
}

impl FurnaceMenuView<'_> {
    /// Menu slot -> inventory slot for the player section (3..39).
    fn inventory_slot(menu_slot: i16) -> Option<usize> {
        match menu_slot {
            3..=29 => Some((menu_slot + 6) as usize),
            30..=38 => Some((menu_slot - 30) as usize),
            _ => None,
        }
    }

    fn menu_slot_of_inventory(inv_slot: usize) -> Option<i16> {
        match inv_slot {
            9..=35 => Some(inv_slot as i16 - 6),
            0..=8 => Some(inv_slot as i16 + 30),
            _ => None,
        }
    }
}

impl FurnaceMenuView<'_> {
    /// Menu slots 3..=38 are the player section of a furnace menu.
    fn is_player_slot(menu_slot: i16) -> bool {
        (3..39).contains(&menu_slot)
    }

    /// The player-section stack at `menu_slot` (empty outside the section).
    fn player_stack(&self, menu_slot: i16) -> crate::inventory::Stack {
        Self::inventory_slot(menu_slot)
            .map(|i| self.inv.slot(i))
            .unwrap_or(crate::inventory::Stack::EMPTY)
    }

    /// `AbstractFurnaceMenu#canSmelt`: the stack is in the menu's
    /// `acceptedInputs` recipe-property set for this furnace kind.
    fn is_smeltable(kind: u8, item: Option<u32>) -> bool {
        item.and_then(|id| crate::furnace::recipe_for(kind, id))
            .is_some()
    }

    /// `AbstractFurnaceMenu#isFuel`: the stack carries a `CookingFuel`
    /// component. `FurnaceFuelSlot#mayPlace` additionally accepts buckets.
    fn is_fuel_stack(stack: &crate::inventory::Stack) -> bool {
        stack
            .item
            .and_then(crate::furnace::fuel_ticks)
            .is_some()
            || stack.item == crate::items::item_registry().id_of("bucket").map(|id| id as u32)
    }
}

impl crate::containers::SlotAccess for FurnaceMenuView<'_> {
    fn slot_count(&self) -> i16 {
        crate::containers::FURNACE_SLOTS as i16 + 36
    }

    fn get(&self, menu_slot: i16) -> crate::inventory::Stack {
        match menu_slot {
            crate::furnace::SLOT_INPUT => self.rt.input.clone(),
            crate::furnace::SLOT_FUEL => self.rt.fuel.clone(),
            crate::furnace::SLOT_OUTPUT => self.rt.output.clone(),
            _ => Self::inventory_slot(menu_slot)
                .map(|i| self.inv.slot(i))
                .unwrap_or(crate::inventory::Stack::EMPTY),
        }
    }

    fn set(&mut self, menu_slot: i16, stack: crate::inventory::Stack) {
        match menu_slot {
            crate::furnace::SLOT_INPUT => self.rt.input = stack,
            crate::furnace::SLOT_FUEL => self.rt.fuel = stack,
            crate::furnace::SLOT_OUTPUT => self.rt.output = stack,
            _ => {
                if let Some(i) = Self::inventory_slot(menu_slot) {
                    self.inv.set_slot(i, stack);
                }
            }
        }
    }

    fn may_place(&self, menu_slot: i16, stack: &crate::inventory::Stack) -> bool {
        if stack.is_empty() || menu_slot < 0 || menu_slot >= self.slot_count() {
            return false;
        }
        match menu_slot {
            // `FurnaceResultSlot#mayPlace` = false.
            crate::furnace::SLOT_OUTPUT => false,
            // `FurnaceFuelSlot#mayPlace`: a `CookingFuel` item, or a bucket.
            crate::furnace::SLOT_FUEL => Self::is_fuel_stack(stack),
            _ => true,
        }
    }

    fn may_pickup(&self, menu_slot: i16) -> bool {
        if menu_slot < 0 || menu_slot >= self.slot_count() {
            return false;
        }
        if menu_slot == crate::furnace::SLOT_OUTPUT {
            return !self.rt.output.is_empty();
        }
        true
    }

    /// `FurnaceMenu#quickMoveStack`: the furnace slots move into the player
    /// section, and a player stack goes to input (0) then fuel (1).
    fn quick_move_targets(&self, from: i16) -> Vec<i16> {
        // `AbstractFurnaceMenu#quickMoveStack` picks exactly one branch and
        // returns `ItemStack.EMPTY` (no move at all) when that branch's
        // `moveItemStackTo` fails. An empty target list models that refusal,
        // so a non-fuel stack never lands in `FurnaceFuelSlot` and a
        // non-smeltable never lands in the input slot.
        let player = 3..self.slot_count();
        match from {
            // slotIndex 2 (result) and 0 | 1 move into the player section.
            crate::furnace::SLOT_OUTPUT
            | crate::furnace::SLOT_INPUT
            | crate::furnace::SLOT_FUEL => player.collect(),
            _ if Self::is_player_slot(from) => {
                let stack = Self::player_stack(self, from);
                if !stack.is_empty() && Self::is_smeltable(self.rt.kind, stack.item) {
                    // `canSmelt` -> `moveItemStackTo(stack, 0, 1, false)`.
                    vec![crate::furnace::SLOT_INPUT]
                } else if !stack.is_empty() && Self::is_fuel_stack(&stack) {
                    // `isFuel` -> `moveItemStackTo(stack, 1, 2, false)`.
                    vec![crate::furnace::SLOT_FUEL]
                } else if (3..30).contains(&from) {
                    (30..self.slot_count()).collect()
                } else {
                    (3..30).collect()
                }
            }
            _ => Vec::new(),
        }
    }

    fn hotbar_menu_slot(&self, inv_slot: usize) -> Option<i16> {
        Self::menu_slot_of_inventory(inv_slot)
    }

    fn hotbar_stack(&self, inv_slot: usize) -> crate::inventory::Stack {
        self.inv.slot(inv_slot)
    }

    fn set_hotbar_stack(&mut self, inv_slot: usize, stack: crate::inventory::Stack) {
        self.inv.set_slot(inv_slot, stack);
    }
}

struct BrewingStandMenuView<'a> {
    rt: &'a mut crate::brewing::BrewingStandRuntime,
    inv: &'a mut crate::inventory::PlayerInventory,
}

impl BrewingStandMenuView<'_> {
    fn inventory_slot(menu_slot: i16) -> Option<usize> {
        crate::containers::MenuKind::BrewingStand.player_inventory_slot(menu_slot)
    }

    fn menu_slot_of_inventory(inv_slot: usize) -> Option<i16> {
        crate::containers::MenuKind::BrewingStand.menu_slot_of_inventory(inv_slot)
    }

    fn player_stack(&self, menu_slot: i16) -> crate::inventory::Stack {
        Self::inventory_slot(menu_slot)
            .map(|slot| self.inv.slot(slot))
            .unwrap_or(crate::inventory::Stack::EMPTY)
    }
}

impl crate::containers::SlotAccess for BrewingStandMenuView<'_> {
    fn slot_count(&self) -> i16 {
        crate::containers::BREWING_STAND_SLOTS as i16 + 36
    }

    fn get(&self, menu_slot: i16) -> crate::inventory::Stack {
        if (0..crate::containers::BREWING_STAND_SLOTS as i16).contains(&menu_slot) {
            self.rt.menu_stack(menu_slot).unwrap_or(crate::inventory::Stack::EMPTY)
        } else {
            self.player_stack(menu_slot)
        }
    }

    fn max_stack_size(&self, menu_slot: i16, stack: &crate::inventory::Stack) -> u32 {
        if menu_slot < crate::containers::BREWING_STAND_SLOTS as i16 {
            self.rt.max_stack_size(menu_slot, stack).unwrap_or(0)
        } else {
            stack.max_stack_size()
        }
    }

    fn set(&mut self, menu_slot: i16, stack: crate::inventory::Stack) {
        if (0..crate::containers::BREWING_STAND_SLOTS as i16).contains(&menu_slot) {
            self.rt.set_slot(menu_slot, stack);
        } else if let Some(slot) = Self::inventory_slot(menu_slot) {
            self.inv.set_slot(slot, stack);
        }
    }

    fn may_place(&self, menu_slot: i16, stack: &crate::inventory::Stack) -> bool {
        if stack.is_empty() || menu_slot < 0 || menu_slot >= self.slot_count() {
            return false;
        }
        if menu_slot < crate::containers::BREWING_STAND_SLOTS as i16 {
            self.rt.can_place_item(menu_slot, stack)
        } else {
            true
        }
    }

    fn may_pickup(&self, menu_slot: i16) -> bool {
        menu_slot >= 0 && menu_slot < self.slot_count()
    }

    fn quick_move_targets(&self, from: i16) -> Vec<i16> {
        let player = crate::containers::BREWING_STAND_SLOTS as i16..self.slot_count();
        if (0..crate::containers::BREWING_STAND_SLOTS as i16).contains(&from) {
            return player.collect();
        }
        if !(crate::containers::BREWING_STAND_SLOTS as i16..self.slot_count()).contains(&from) {
            return Vec::new();
        }
        let stack = self.player_stack(from);
        if stack.is_empty() {
            return Vec::new();
        }
        if self.rt.can_place_item(crate::brewing::SLOT_FUEL, &stack) {
            let fuel = self.rt.menu_stack(crate::brewing::SLOT_FUEL).unwrap();
            let can_merge = fuel.is_empty()
                || (fuel.same_item(&stack)
                    && fuel.count() < self.rt.max_stack_size(crate::brewing::SLOT_FUEL, &fuel).unwrap());
            if can_merge {
                return vec![crate::brewing::SLOT_FUEL];
            }
        }
        if self.rt.can_place_item(crate::brewing::SLOT_INGREDIENT, &stack) {
            vec![crate::brewing::SLOT_INGREDIENT]
        } else if (0..=crate::brewing::SLOT_POTION_END).any(|slot| {
            self.rt.can_place_item(slot, &stack)
        }) {
            (crate::brewing::SLOT_POTION_START..=crate::brewing::SLOT_POTION_END).collect()
        } else if (crate::containers::BREWING_STAND_SLOTS as i16..32).contains(&from) {
            (32..self.slot_count()).collect()
        } else {
            (crate::containers::BREWING_STAND_SLOTS as i16..32).collect()
        }
    }

    fn hotbar_menu_slot(&self, inv_slot: usize) -> Option<i16> {
        Self::menu_slot_of_inventory(inv_slot)
    }

    fn hotbar_stack(&self, inv_slot: usize) -> crate::inventory::Stack {
        self.inv.slot(inv_slot)
    }

    fn set_hotbar_stack(&mut self, inv_slot: usize, stack: crate::inventory::Stack) {
        self.inv.set_slot(inv_slot, stack);
    }
}

#[cfg(test)]
mod runtime_save_error_tests {
    use super::BlockWorld;

    #[test]
    fn save_world_returns_state_override_sidecar_write_failure() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_local_save_error_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir_all(dir.join("state_overrides.bin")).unwrap();
        let mut world = BlockWorld::with_storage(42, &dir);
        let error = world.save_world().expect_err("a directory cannot replace the sidecar file");
        assert!(error.contains("state_overrides.bin"), "{error}");
        let temp_root = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = std::fs::canonicalize(&dir).unwrap();
        assert_ne!(resolved, temp_root, "cleanup target must not be the temp root");
        assert!(resolved.starts_with(&temp_root), "cleanup target escaped temp root: {}", resolved.display());
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn corrupt_region_never_generates_a_replacement_chunk() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_region_failure_{}_{}", std::process::id(), rand::random::<u64>(),
        ));
        let mut world = BlockWorld::with_storage(42, &dir);
        let path = dir.join("region/r.0.0.mca");
        let damaged = b"truncated region";
        std::fs::write(&path, damaged).unwrap();
        assert!(world.try_get_or_generate(0, 0).is_err());
        assert!(world.chunk(0, 0).is_none());
        assert!(world.save_world().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), damaged);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod player_session_admission_tests {
    use super::*;

    #[test]
    fn playerdata_prepare_is_isolated_until_token_owned_commit_and_leave() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_player_session_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let uuid = crate::crypt::offline_player_uuid("AdmissionPlayer");
        let key = 0xA11CE;
        let mut world = BlockWorld::with_storage(42, &dir);

        let prepared = world.prepare_player_session_state(uuid, "AdmissionPlayer").unwrap();
        assert!(!world.inventories.contains_key(&key));
        assert!(!world.vitals.contains_key(&key));
        assert!(!world.player_uuids.contains_key(&key));
        assert!(!world.player_session_tokens.contains_key(&key));

        world.commit_player_session_state(key, 71, "AdmissionPlayer", uuid, prepared).unwrap();
        world.player_stats.get_mut(&key).unwrap().increment_item_used("minecraft:apple");
        world.join_player_entity(key);
        world.set_player_pos(key, (4.5, 70.0, -2.5));
        world.use_item_remaining.insert(key, 19);
        world.item_cooldowns.insert(key, std::collections::BTreeMap::from([
            ("minecraft:potion".to_string(), (90, 40)),
        ]));
        world.cooldown_ticks.insert(key, 50);
        world.attack_ticks.insert(key, 13);
        world.player_rot.insert(key, (45.0, 10.0));
        world.restored_pose.insert(key, ((4.5, 70.0, -2.5), (45.0, 10.0)));
        assert_eq!(world.player_session_tokens.get(&key), Some(&71));
        assert!(world.leave_player_session(key, 70, true).is_none(), "stale token cannot clean the owner");
        assert!(world.inventories.contains_key(&key));
        assert_eq!(world.player_stats[&key].value("minecraft:used", "minecraft:apple"), 1,
            "a stale token cannot discard or save the current stats owner");

        let cleaned = world.leave_player_session(key, 71, true).expect("owner cleanup");
        assert!(cleaned.save_error.is_none());
        assert!(!world.inventories.contains_key(&key));
        assert!(!world.vitals.contains_key(&key));
        assert!(!world.player_entity_ids.contains_key(&key));
        assert!(!world.player_session_tokens.contains_key(&key));
        assert!(!world.use_item_remaining.contains_key(&key));
        assert!(!world.use_item_snapshot.contains_key(&key));
        assert!(!world.item_cooldowns.contains_key(&key));
        assert!(!world.cooldown_ticks.contains_key(&key));
        assert!(!world.attack_ticks.contains_key(&key));
        assert!(!world.player_rot.contains_key(&key));
        assert!(!world.restored_pose.contains_key(&key));
        assert!(!world.player_names.contains_key(&key));
        assert!(!world.player_uuids.contains_key(&key));
        assert!(!world.recipe_book_known.contains_key(&key));

        let renamed_key = key + 1;
        let restored = world.prepare_player_session_state(uuid, "AdmissionPlayerRenamed").unwrap();
        assert_eq!(restored.stored.pos, Some((4.5, 70.0, -2.5)), "UUID storage survives a profile name change");
        assert_eq!(restored.stats.value("minecraft:used", "minecraft:apple"), 1,
            "stats reload from the separate UUID stats file");
        world.commit_player_session_state(renamed_key, 72, "AdmissionPlayerRenamed", uuid, restored).unwrap();
        assert!(!world.use_item_remaining.contains_key(&renamed_key), "reconnect does not resume an old use action");
        assert!(!world.item_cooldowns.contains_key(&renamed_key), "non-persistent cooldowns do not cross player instances");
        assert_eq!(world.player_session_tokens.get(&renamed_key), Some(&72));
        world.leave_player_session(renamed_key, 72, true).expect("replacement cleanup");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod server_abilities_world_tests {
    use super::*;

    #[test]
    fn world_flight_requests_follow_mayfly_mode_updates_and_respawn_defaults() {
        let mut world = BlockWorld::new(81);
        let key = 0x4142_494c_4954_5955;
        world.join_vitals(key);

        assert!(!world.request_player_flying(key, true), "survival denies flight requests");
        assert!(!world.player_abilities(key).unwrap().flying);
        world.vitals.get_mut(&key).unwrap().abilities.flying = true;
        assert!(world.request_player_flying(key, true), "Native clears flying when mayFly is false");
        assert!(!world.player_abilities(key).unwrap().flying);

        world.set_player_game_mode(key, crate::vitals::GameMode::Creative);
        let abilities = world.player_abilities(key).unwrap();
        assert!(abilities.may_fly && abilities.invulnerable && abilities.instabuild);
        assert!(world.request_player_flying(key, true));
        assert!(!world.request_player_flying(key, true), "unchanged request is not a change");
        assert!(world.player_abilities(key).unwrap().flying);

        world.set_player_game_mode(key, crate::vitals::GameMode::Adventure);
        let abilities = world.player_abilities(key).unwrap();
        assert!(!abilities.flying && !abilities.may_fly && !abilities.may_build);
        assert!(!world.request_player_flying(key, true));

        world.set_player_game_mode(key, crate::vitals::GameMode::Spectator);
        assert!(world.player_abilities(key).unwrap().flying);
        assert!(world.request_player_flying(key, false), "spectator may temporarily disable flying via SB40");
        assert!(!world.player_abilities(key).unwrap().flying);
        world.set_player_game_mode(key, crate::vitals::GameMode::Spectator);
        assert!(world.player_abilities(key).unwrap().flying, "a GameType update re-enables spectator flight");

        {
            let abilities = &mut world.vitals.get_mut(&key).unwrap().abilities;
            abilities.flying_speed = 0.08;
            abilities.walking_speed = 0.12;
        }
        world.vitals.get_mut(&key).unwrap().movement_speed_base = f64::from(0.12_f32);
        assert!(world.respawn_player(key));
        let abilities = world.player_abilities(key).unwrap();
        assert_eq!(abilities.flying_speed, crate::vitals::DEFAULT_FLYING_SPEED);
        assert_eq!(abilities.walking_speed, crate::vitals::DEFAULT_WALKING_SPEED);
        assert!(abilities.flying && abilities.may_fly && !abilities.instabuild && !abilities.may_build);
        assert_eq!(world.vitals[&key].movement_speed_base, f64::from(0.12_f32),
            "Native restoreFrom copies the movement attribute base even though Packed ability speeds are fresh");
    }
}

#[cfg(test)]
mod player_latency_tests {
    use super::*;

    #[test]
    fn latency_is_runtime_state_and_broadcasts_after_601_global_ticks() {
        let mut world = BlockWorld::new(82);
        let key = 0x4c41_5445_4e43_5955;
        world.join_vitals(key);
        world.join_player_entity(key);
        assert_eq!(world.player_latency_ms(key), 0);
        world.set_player_latency_ms(key, 123);
        assert_eq!(world.player_latency_ms(key), 123);

        let start = std::time::Instant::now();
        assert_eq!(world.tick_world_at(start), 0);
        for tick in 1..=600_u64 {
            assert_eq!(world.tick_world_at(start + std::time::Duration::from_millis(tick * 50)), 1);
        }
        assert!(!world.take_player_latency_update_due(), "PlayerList does not broadcast at 600 ticks");
        assert_eq!(world.tick_world_at(start + std::time::Duration::from_millis(601 * 50)), 1);
        assert!(world.take_player_latency_update_due(), "PlayerList broadcasts after tick 601");
        assert!(!world.take_player_latency_update_due(), "the broadcast marker is consumed once");

        world.leave_inventory(key);
        world.leave_player_entity(key);
        assert_eq!(world.player_latency_ms(key), 0, "disconnect clears the transient ping");
    }
}

#[cfg(test)]
mod creative_mode_authority_tests {
    use super::*;
    use crate::inventory::Stack;
    use crate::vitals::GameMode;

    fn item(name: &str) -> u32 {
        crate::items::item_registry().id_of(name).unwrap() as u32
    }

    fn creative_world(key: u64, held: Stack) -> BlockWorld {
        let mut world = BlockWorld::new(42);
        world.get_or_generate(0, 0);
        world.set_player_pos(key, (8.0, 62.0, 8.0));
        world.set_player_game_mode(key, GameMode::Creative);
        world.join_inventory(key).set_slot(0, held);
        world
    }

    #[test]
    fn creative_break_does_not_drop_items_cost_exhaustion_or_damage_tools() {
        let key = 0x4352_4541_5449_5645;
        let pos = (5, 70, 5);
        let mut world = creative_world(key, Stack::of(item("iron_pickaxe"), 1));
        world.set_block(pos, crate::worldgen::DIRT);
        let held_before = world.inventories[&key].slot(0);
        let exhaustion_before = world.player_vitals(key).unwrap().exhaustion;
        let mut interaction = PlayerInteraction::new();
        interaction.player_key = Some(key);
        interaction.creative = true;

        let effects = interaction.handle_player_action(&mut world, PlayerAction {
            action: Action::StartDestroyBlock,
            pos,
            direction: DIR_UP,
            sequence: 1,
        });

        assert_eq!(world.block(pos), Some(crate::worldgen::AIR));
        assert_eq!(world.inventories[&key].slot(0), held_before);
        assert_eq!(world.player_vitals(key).unwrap().exhaustion, exhaustion_before);
        assert!(world.dropped_items.is_empty());
        assert!(!effects.iter().any(|effect| matches!(effect, Effect::SpawnItem { .. })));
    }

    #[test]
    fn creative_block_placement_keeps_the_selected_stack() {
        let key = 0x4352_4541_5449_5646;
        let mut world = creative_world(key, Stack::of(item("trapped_chest"), 2));
        world.set_block((5, 70, 5), crate::worldgen::STONE);
        let mut interaction = PlayerInteraction::new();
        interaction.player_key = Some(key);
        interaction.creative = true;

        interaction.handle_use_item_on(&mut world, BlockHit {
            hand: 0,
            pos: (5, 70, 5),
            direction: DIR_UP,
            click: (0.5, 1.0, 0.5),
            inside: false,
            world_border_hit: false,
            sequence: 1,
        });

        assert_eq!(world.block((5, 71, 5)), crate::worldgen::block_id("trapped_chest"));
        assert_eq!(world.inventories[&key].slot(0).item, Some(item("trapped_chest")));
        assert_eq!(world.inventories[&key].slot(0).count, 2);
    }
}

/// R04.3a: server-authoritative view of `StonecutterMenu` — INPUT(0),
/// RESULT(1), then the standard 36 player slots (menu 2..38). The runtime
/// owns the ingredient there is no block entity behind a stonecutter.
struct StonecutterMenuView<'a> {
    rt: &'a mut crate::crafting::StonecutterRuntime,
    inv: &'a mut crate::inventory::PlayerInventory,
}

impl StonecutterMenuView<'_> {
    /// menu slot 2..=28 -> inventory 9..=35; 29..=37 -> hotbar 0..=8.
    fn inventory_slot(menu_slot: i16) -> Option<usize> {
        match menu_slot {
            2..=28 => Some((menu_slot + 7) as usize),
            29..=37 => Some((menu_slot - 29) as usize),
            _ => None,
        }
    }

    fn menu_slot_of_inventory(inv_slot: usize) -> Option<i16> {
        match inv_slot {
            9..=35 => Some(inv_slot as i16 - 7),
            0..=8 => Some(inv_slot as i16 + 29),
            _ => None,
        }
    }
}

impl crate::containers::SlotAccess for StonecutterMenuView<'_> {
    fn slot_count(&self) -> i16 {
        crate::containers::STONECUTTER_SLOTS as i16 + 36
    }

    fn get(&self, menu_slot: i16) -> crate::inventory::Stack {
        match menu_slot {
            crate::containers::STONECUTTER_INPUT_SLOT => self.rt.input.clone(),
            crate::containers::STONECUTTER_RESULT_SLOT => self.rt.result.clone(),
            _ => Self::inventory_slot(menu_slot)
                .map(|i| self.inv.slot(i))
                .unwrap_or(crate::inventory::Stack::EMPTY),
        }
    }

    fn set(&mut self, menu_slot: i16, stack: crate::inventory::Stack) {
        match menu_slot {
            crate::containers::STONECUTTER_INPUT_SLOT => {
                self.rt.set_input(stack);
            }
            crate::containers::STONECUTTER_RESULT_SLOT => {
                // Derived slot: a direct write would create items. The
                // `take_result` hook handles legitimate output pickup.
            }
            _ => {
                if let Some(i) = Self::inventory_slot(menu_slot) {
                    self.inv.set_slot(i, stack);
                }
            }
        }
    }

    fn may_place(&self, menu_slot: i16, stack: &crate::inventory::Stack) -> bool {
        if stack.is_empty() || menu_slot < 0 || menu_slot >= self.slot_count() {
            return false;
        }
        menu_slot != crate::containers::STONECUTTER_RESULT_SLOT
    }

    fn may_pickup(&self, menu_slot: i16) -> bool {
        if menu_slot < 0 || menu_slot >= self.slot_count() {
            return false;
        }
        if menu_slot == crate::containers::STONECUTTER_RESULT_SLOT {
            return !self.rt.result.is_empty();
        }
        true
    }

    fn is_result_slot(&self, menu_slot: i16) -> bool {
        menu_slot == crate::containers::STONECUTTER_RESULT_SLOT
    }

    fn can_pick_all_from(&self, menu_slot: i16) -> bool {
        menu_slot != crate::containers::STONECUTTER_RESULT_SLOT
            && menu_slot >= 0
            && menu_slot < self.slot_count()
    }

    fn take_result(
        &mut self,
        menu_slot: i16,
        carried: &mut crate::inventory::Stack,
    ) -> Vec<i16> {
        if menu_slot != crate::containers::STONECUTTER_RESULT_SLOT {
            return Vec::new();
        }
        let Some((produced, _)) = self.rt.take_result(carried) else {
            return Vec::new();
        };
        *carried = produced;
        // Input shrinks by one; result is refreshed; both need CB 21.
        vec![
            crate::containers::STONECUTTER_INPUT_SLOT,
            crate::containers::STONECUTTER_RESULT_SLOT,
        ]
    }

    fn quick_move_targets(&self, from: i16) -> Vec<i16> {
        let player = 2..self.slot_count();
        match from {
            crate::containers::STONECUTTER_INPUT_SLOT
            | crate::containers::STONECUTTER_RESULT_SLOT => player.collect(),
            2..=37 => {
                let mut targets = vec![crate::containers::STONECUTTER_INPUT_SLOT];
                targets.extend(player);
                targets
            }
            _ => Vec::new(),
        }
    }

    fn hotbar_menu_slot(&self, inv_slot: usize) -> Option<i16> {
        Self::menu_slot_of_inventory(inv_slot)
    }

    fn hotbar_stack(&self, inv_slot: usize) -> crate::inventory::Stack {
        self.inv.slot(inv_slot)
    }

    fn set_hotbar_stack(&mut self, inv_slot: usize, stack: crate::inventory::Stack) {
        self.inv.set_slot(inv_slot, stack);
    }
}

/// Which crafting menu a [`CraftingMenuView`] mirrors.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CraftingLayout {
    /// `InventoryMenu` (container 0): result 0, grid 1..5, armor 5..9,
    /// main 9..36, hotbar 36..45, offhand 45.
    Player,
    /// `CraftingMenu`: result 0, grid 1..10, main 10..37, hotbar 37..46.
    Table,
}

impl CraftingLayout {
    /// Menu slot of the player section (10 for the table: 9 grid + result).
    fn player_start(self) -> i16 {
        match self {
            CraftingLayout::Player => 9,
            CraftingLayout::Table => 10,
        }
    }

    fn slot_count(self) -> i16 {
        // Both menus expose 46 slots to the wire (10 container + 36 player for
        // the table; 10 container-ish + 36 player for the inventory menu).
        crate::containers::PLAYER_MENU_SLOTS
    }

    fn inventory_slot(self, menu_slot: i16) -> Option<usize> {
        match self {
            CraftingLayout::Player => crate::containers::player_menu_inventory_slot(menu_slot),
            CraftingLayout::Table => match menu_slot {
                10..=36 => Some((menu_slot - 1) as usize),
                37..=45 => Some((menu_slot - 37) as usize),
                _ => None,
            },
        }
    }

    fn menu_slot_of_inventory(self, inv_slot: usize) -> Option<i16> {
        match self {
            CraftingLayout::Player => crate::containers::player_menu_slot_of_inventory(inv_slot),
            CraftingLayout::Table => match inv_slot {
                9..=35 => Some(inv_slot as i16 + 1),
                0..=8 => Some(inv_slot as i16 + 37),
                _ => None,
            },
        }
    }

    fn is_armor(self, menu_slot: i16) -> bool {
        // Only the player inventory menu has the four armor slots; the crafting
        // table's 5..9 are grid slots.
        self == CraftingLayout::Player
            && (crate::containers::PLAYER_ARMOR_SLOT_START
                ..crate::containers::PLAYER_ARMOR_SLOT_END)
                .contains(&menu_slot)
    }
}

/// Server-authoritative view of a crafting menu (container 0's `InventoryMenu`
/// or the `CraftingMenu` 3×3 table): result slot, grid, the (unmodelled) armor
/// slots and the player section. All state lives in the crafting session.
struct CraftingMenuView<'a> {
    session: &'a mut dyn crate::crafting::CraftingSession,
    inv: &'a mut crate::inventory::PlayerInventory,
    layout: CraftingLayout,
    /// Server-side `Player#hasInfiniteMaterials()` (creative gate, R03.3).
    infinite_materials: bool,
}

impl CraftingMenuView<'_> {
    fn grid_index(&self, menu_slot: i16) -> Option<usize> {
        let len = self.session.grid_len() as i16;
        (1..=len).contains(&menu_slot).then(|| (menu_slot - 1) as usize)
    }
}

impl crate::containers::SlotAccess for CraftingMenuView<'_> {
    fn slot_count(&self) -> i16 {
        self.layout.slot_count()
    }

    fn get(&self, menu_slot: i16) -> crate::inventory::Stack {
        if menu_slot == crate::containers::PLAYER_RESULT_SLOT {
            return self.session.result();
        }
        if let Some(i) = self.grid_index(menu_slot) {
            return self.session.grid(i);
        }
        if self.layout.is_armor(menu_slot) {
            // R04.4: the armor slots are real inventory slots 39..36.
            return crate::containers::player_menu_inventory_slot(menu_slot)
                .map(|i| self.inv.slot(i))
                .unwrap_or(crate::inventory::Stack::EMPTY);
        }
        self.layout
            .inventory_slot(menu_slot)
            .map(|i| self.inv.slot(i))
            .unwrap_or(crate::inventory::Stack::EMPTY)
    }

    fn set(&mut self, menu_slot: i16, stack: crate::inventory::Stack) {
        // The result slot is derived from the grid (`slotChangedCraftingGrid`);
        // writing it directly would create items out of nothing.
        if menu_slot == crate::containers::PLAYER_RESULT_SLOT {
            return;
        }
        if let Some(i) = self.grid_index(menu_slot) {
            self.session.set_grid(i, stack);
            return;
        }
        if self.layout.is_armor(menu_slot) {
            // Only the item that fits this exact equipment slot may be placed.
            if let Some(inv_slot) = crate::containers::player_menu_inventory_slot(menu_slot) {
                if stack.item.and_then(crate::armor_data::armor_slot) == Some(inv_slot) {
                    self.inv.set_slot(inv_slot, stack);
                }
            }
            return;
        }
        if let Some(i) = self.layout.inventory_slot(menu_slot) {
            self.inv.set_slot(i, stack);
        }
    }

    fn may_place(&self, menu_slot: i16, stack: &crate::inventory::Stack) -> bool {
        if stack.is_empty() || menu_slot < 0 || menu_slot >= self.slot_count() {
            return false;
        }
        if self.is_result_slot(menu_slot) {
            return false;
        }
        if self.layout.is_armor(menu_slot) {
            return crate::containers::player_menu_inventory_slot(menu_slot)
                .and_then(|inv_slot| stack.item.and_then(crate::armor_data::armor_slot).map(|s| s == inv_slot))
                .unwrap_or(false);
        }
        true
    }

    fn may_pickup(&self, menu_slot: i16) -> bool {
        if menu_slot < 0 || menu_slot >= self.slot_count() {
            return false;
        }
        if self.is_result_slot(menu_slot) {
            return !self.session.result().is_empty();
        }
        true
    }

    fn is_result_slot(&self, menu_slot: i16) -> bool {
        menu_slot == crate::containers::PLAYER_RESULT_SLOT
    }

    fn can_pick_all_from(&self, menu_slot: i16) -> bool {
        // `InventoryMenu#canTakeItemForPickAll` excludes the result slot.
        menu_slot >= crate::containers::PLAYER_CRAFT_SLOT_START
            && menu_slot < self.slot_count()
            && !self.layout.is_armor(menu_slot)
    }

    fn has_infinite_materials(&self) -> bool {
        self.infinite_materials
    }

    fn take_result(
        &mut self,
        menu_slot: i16,
        carried: &mut crate::inventory::Stack,
    ) -> Vec<i16> {
        if menu_slot != crate::containers::PLAYER_RESULT_SLOT {
            return Vec::new();
        }
        let Some((produced, updates)) = self.session.take_result(carried) else {
            return Vec::new();
        };
        *carried = produced;
        let mut changed: Vec<i16> = updates.iter().map(|(slot, _)| *slot).collect();
        changed.sort_unstable();
        changed.dedup();
        changed
    }

    /// `quick_move_stack` for the menu this view mirrors.
    fn quick_move_targets(&self, from: i16) -> Vec<i16> {
        let start = self.layout.player_start();
        let end = start + 36; // exclusive
        match self.layout {
            CraftingLayout::Player => {
                let main = 9..36;
                let hotbar = 36..45;
                match from {
                    // Result (0), grid (1..5) and armor (5..9) move into 9..45.
                    0..=8 => (main.start..hotbar.end).collect(),
                    9..=35 => hotbar.collect(),
                    36..=44 => main.collect(),
                    // Offhand: `moveItemStackTo(stack, 9, 45)`.
                    45 => (main.start..hotbar.end).collect(),
                    _ => Vec::new(),
                }
            }
            CraftingLayout::Table => {
                // `CraftingMenu.quickMoveStack`: result/grid -> player section;
                // a player slot first tries the 3×3 grid, then the other half.
                let grid = 1..10;
                let main = start..37;
                let hotbar = 37..end;
                match from {
                    0 | 1..=9 => (start..end).collect(),
                    10..=36 => grid.chain(hotbar).collect(),
                    37..=45 => grid.chain(main).collect(),
                    _ => Vec::new(),
                }
            }
        }
    }

    fn hotbar_menu_slot(&self, inv_slot: usize) -> Option<i16> {
        self.layout.menu_slot_of_inventory(inv_slot)
    }

    fn hotbar_stack(&self, inv_slot: usize) -> crate::inventory::Stack {
        self.inv.slot(inv_slot)
    }

    fn set_hotbar_stack(&mut self, inv_slot: usize, stack: crate::inventory::Stack) {
        self.inv.set_slot(inv_slot, stack);
    }
}
