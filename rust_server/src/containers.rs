//! Container windows: right-click to open a chest/hopper menu, click to move
//! stacks (E67).
//!
//! Evidence (`work/jadx-out/sources`, 26.3, verified):
//!  - `MenuType.java:14-42` registration order → **menu registry ids**
//!    `generic_9x1=0 … generic_9x6=5`, `generic_3x3=6`, `crafter_3x3=7`,
//!    `anvil=8`, `beacon=9`, `blast_furnace=10`, `brewing_stand=11`,
//!    `crafting=12`, `enchantment=13`, `furnace=14`, `grindstone=15`,
//!    **`hopper=16`**, `lectern=17`, `loom=18`, `merchant=19`,
//!    `shulker_box=20`, `smithing=21`, `smoker=22`, `cartography_table=23`,
//!    `stonecutter=24`. A chest is `generic_9x3` = **2**.
//!  - `ClientboundOpenScreenPacket` (CB 56) = `[CONTAINER_ID VarInt][menu type
//!    registry VarInt][Component title]`; the component codec is the trusted NBT
//!    one, and a bare `Tag::String` is a valid literal-text component.
//!  - `ClientboundContainerSetContentPacket` (CB 19) already encodes the
//!    carried item; `container_close` (CB 18 / SB 18) is
//!    `[CONTAINER_ID VarInt]`.
//!  - `ServerboundContainerClickPacket` (SB 17) =
//!    `[CONTAINER_ID][VarInt stateId][short slot][byte button]
//!     [ContainerInput VarInt][map<short,HashedStack> changed][HashedStack carried]`;
//!    `ServerboundContainerClickPacket.java:23` `MAX_SLOT_COUNT = 128`.
//!  - `ContainerInput.java` ids: `PICKUP=0, QUICK_MOVE=1, SWAP=2, CLONE=3,
//!    THROW=4, QUICK_CRAFT=5, PICKUP_ALL=6`.
//!  - `HashedStack.STREAM_CODEC` = `optional(ActualItem)`; `ActualItem` =
//!    `[holder VarInt][VarInt count][HashedPatchMap]`; `HashedPatchMap` =
//!    `[VarInt added map size][(type VarInt, INT hash)…][VarInt removed size]
//!     [(type VarInt)…]` (`HashedPatchMap.java:23-27`).
//!  - `ChestMenu` = `container slots 0..26` then the player section;
//!    `HopperMenu` = `0..4` then the player section; both use
//!    `addStandardInventorySlots` (main 9..35 first, then hotbar 0..8), so
//!    player menu slot `container_size + k` is inventory `9+k` for `k<27` and
//!    `k-27` for `27<=k<36`.
//!
//! Scope (ledger E67, R01): PICKUP (left/right), QUICK_MOVE, SWAP and
//! PICKUP_ALL are applied; CLONE / THROW / QUICK_CRAFT still need creative
//! mode, item drops and drag state (R03). SB 17 is parsed by a **bounded,
//! panic-free** cursor (R01): `changedSlots <= 128`, `HashedPatchMap.added <=
//! 256`, `.removed <= 256`, trailing data rejected. The full `HashedStack`
//! model (holder/count/component-hash map + removed set) is retained so the
//! server can compare client prediction; R02 wires that comparison into the
//! authoritative mutation path.

use crate::block_entities::{ContainerKind, ItemStack};
use crate::inventory::{Stack, DEFAULT_MAX_STACK_SIZE};
use crate::protocol as p;

/// `MenuType.GENERIC_9X3` (chest) registry id.
pub const MENU_GENERIC_9X3: u32 = 2;
/// `MenuType.HOPPER` registry id.
pub const MENU_HOPPER: u32 = 16;
/// `ChestMenu` container slots (3 rows).
pub const CHEST_SLOTS: usize = 27;
/// `HopperMenu` container slots.
pub const HOPPER_SLOTS: usize = 5;
/// `MenuType.MERCHANT` registry id. `MenuType` registers in declaration order
/// (`generic_9x1` = 0 … `loom` = 18), so `merchant` = 19. Cross-checked
/// against the already-pinned `hopper` = 16.
pub const MENU_MERCHANT: u32 = 19;
/// `MerchantMenu`: PAYMENT1(0) + PAYMENT2(1) + RESULT(2).
pub const MERCHANT_SLOTS: usize = 3;
/// `MerchantMenu.PAYMENT1_SLOT` / `PAYMENT2_SLOT` / `RESULT_SLOT`.
pub const MERCHANT_PAYMENT1_SLOT: i16 = 0;
pub const MERCHANT_PAYMENT2_SLOT: i16 = 1;
pub const MERCHANT_RESULT_SLOT: i16 = 2;
/// `AbstractContainerMenu.SLOT_CLICKED_OUTSIDE`.
pub const SLOT_OUTSIDE: i16 = -999;

/// `ContainerInput` ids.
pub const INPUT_PICKUP: u32 = 0;
pub const INPUT_QUICK_MOVE: u32 = 1;
pub const INPUT_SWAP: u32 = 2;
pub const INPUT_CLONE: u32 = 3;
pub const INPUT_THROW: u32 = 4;
pub const INPUT_QUICK_CRAFT: u32 = 5;
pub const INPUT_PICKUP_ALL: u32 = 6;

/// Which menu a container opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    Chest,
    Hopper,
    /// E129: `MerchantMenu` — 3 trade slots (pay A, pay B, result) + 36 player.
    Merchant,
}

impl MenuKind {
    pub fn container_slots(self) -> usize {
        match self {
            MenuKind::Chest => CHEST_SLOTS,
            MenuKind::Hopper => HOPPER_SLOTS,
            // `MerchantMenu`: PAYMENT1(0) + PAYMENT2(1) + RESULT(2).
            MenuKind::Merchant => MERCHANT_SLOTS,
        }
    }

    pub fn menu_type(self) -> u32 {
        match self {
            MenuKind::Chest => MENU_GENERIC_9X3,
            MenuKind::Hopper => MENU_HOPPER,
            // `MenuType.MERCHANT` is the 20th registration (`generic_9x1` = 0).
            MenuKind::Merchant => MENU_MERCHANT,
        }
    }

    /// Title shown by the client (`Component` literal).
    pub fn title(self) -> &'static str {
        match self {
            MenuKind::Chest => "Chest",
            MenuKind::Hopper => "Item Hopper",
            MenuKind::Merchant => "Merchant",
        }
    }

    /// The block entity kind this menu reads/writes. The merchant menu is not
    /// backed by a block entity; it uses the in-memory trade slots.
    pub fn container_kind(self) -> ContainerKind {
        match self {
            MenuKind::Chest => ContainerKind::Chest,
            MenuKind::Hopper => ContainerKind::Hopper,
            // Not a block entity: callers must special-case `Merchant`.
            MenuKind::Merchant => ContainerKind::Chest,
        }
    }

    /// `BlockBehaviour#useWithoutItem` target: which blocks open a menu.
    pub fn of_block(name: &str) -> Option<MenuKind> {
        match name.split('[').next().unwrap_or(name) {
            "chest" | "trapped_chest" | "barrel" => Some(MenuKind::Chest),
            "hopper" => Some(MenuKind::Hopper),
            _ => None,
        }
    }

    /// Total menu slots = container part + 36 player slots.
    pub fn total_slots(self) -> usize {
        self.container_slots() + 36
    }

    /// `AbstractContainerMenu` slot → inventory slot (player section only).
    pub fn player_inventory_slot(self, menu_slot: i16) -> Option<usize> {
        let m = menu_slot as usize;
        let size = self.container_slots();
        if m < size {
            return None;
        }
        let k = m - size;
        match k {
            0..=26 => Some(9 + k),
            27..=35 => Some(k - 27),
            _ => None,
        }
    }

    /// Inventory slot → menu slot (the player section).
    pub fn menu_slot_of_inventory(self, inv_slot: usize) -> Option<i16> {
        let size = self.container_slots() as i16;
        match inv_slot {
            9..=35 => Some(size + (inv_slot - 9) as i16),
            0..=8 => Some(size + 27 + inv_slot as i16),
            _ => None,
        }
    }
}

/// CB 56 `open_screen` body.
pub fn encode_open_screen(container_id: u32, kind: MenuKind) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, kind.menu_type());
    // ComponentSerialization.TRUSTED_STREAM_CODEC — a bare string is a valid
    // literal text component.
    out.push(8); // TAG_String
    let bytes = kind.title().as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

/// `ServerboundContainerClickPacket.MAX_SLOT_COUNT = 128`
/// (ServerboundContainerClickPacket.java:26, `SLOTS_STREAM_CODEC` map limit at :31).
pub const MAX_CHANGED_SLOTS: u32 = 128;
/// `HashedPatchMap` `added` map and `removed` collection codec limit = 256
/// (HashedPatchMap.java:23-26, both `ByteBufCodecs.*(..., 256)`).
pub const MAX_HASHED_COMPONENTS: u32 = 256;

/// Full decoded `HashedStack` model — vanilla `HashedStack.ActualItem`
/// (HashedStack.java:40-52) plus `HashedPatchMap` (HashedPatchMap.java:20-27).
/// Component hashes are kept (R01.3 DECODE_ONLY model): R02 compares these
/// against the server's authoritative component-hash pipeline before applying
/// a click. Nothing here is trusted to mutate inventory directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashedStack {
    /// `Holder<Item>` wire id (`ByteBufCodecs.holderRegistry`, 0 = empty/direct).
    pub holder: Option<u32>,
    pub count: u32,
    /// `HashedPatchMap.added`: component-type registry id -> i32 hash.
    pub added: Vec<(u32, i32)>,
    /// `HashedPatchMap.removed`: component-type registry ids.
    pub removed: Vec<u32>,
}

impl HashedStack {
    pub const EMPTY: HashedStack = HashedStack { holder: None, count: 0, added: Vec::new(), removed: Vec::new() };

    pub fn is_empty(&self) -> bool {
        self.holder.is_none()
    }

    /// Project onto the reduced `Stack` used by the mutation logic. `holder`
    /// is the registry id + 1 (holder-registry convention); 0 means absent.
    pub fn as_stack(&self) -> Stack {
        match self.holder {
            Some(h) if h != 0 && self.count != 0 => Stack {
                item: Some(h - 1),
                count: self.count,
                damage: 0,
            },
            _ => Stack::EMPTY,
        }
    }

    /// Build a hashless model from a locally-known `Stack` (tests / locally
    /// generated clicks, where no client component-hash patch exists).
    pub fn from_stack(stack: &Stack) -> HashedStack {
        if stack.is_empty() {
            HashedStack::EMPTY
        } else {
            HashedStack {
                holder: Some(stack.item.unwrap_or(0).wrapping_add(1)),
                count: stack.count,
                added: Vec::new(),
                removed: Vec::new(),
            }
        }
    }
}

/// One decoded `ServerboundContainerClickPacket`.
#[derive(Debug, Clone, PartialEq)]
pub struct Click {
    pub container_id: u32,
    pub state_id: u32,
    pub slot: i16,
    pub button: i8,
    pub input: u32,
    /// `changedSlots` projected onto the reduced stack (mutation view).
    pub changed_slots: Vec<(i16, Stack)>,
    /// `carriedItem` projected onto the reduced stack (mutation view).
    pub carried: Stack,
    /// R01: full hashed prediction payload, retained for R02 comparison.
    pub changed_hashed: Vec<(i16, HashedStack)>,
    pub carried_hashed: HashedStack,
}

impl Click {
    /// Rebuild the hashed prediction fields from the reduced stacks (used by
    /// locally generated clicks/tests that carry no component-hash patch).
    pub fn sync_hashed_from_stacks(&mut self) {
        self.changed_hashed = self.changed_slots
            .iter()
            .map(|(s, st)| (*s, HashedStack::from_stack(st)))
            .collect();
        self.carried_hashed = HashedStack::from_stack(&self.carried);
    }
}

/// Bounded, panic-free byte cursor for untrusted SB 17 payloads. Every read is
/// bounds-checked; `varint` enforces the 5-byte / u32 constraint. This replaces
/// the old use of `protocol::read_varint`, which `panic!`s on truncated input
/// and on >5-byte varints — an unauthenticated remote DoS.
struct Cursor<'a> {
    buf: &'a [u8],
    off: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Cursor { buf, off: 0 }
    }
    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.off)
    }
    fn u8(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.off)?;
        self.off += 1;
        Some(b)
    }
    fn i16(&mut self) -> Option<i16> {
        let bytes: [u8; 2] = self.buf.get(self.off..self.off + 2)?.try_into().ok()?;
        self.off += 2;
        Some(i16::from_be_bytes(bytes))
    }
    fn i32(&mut self) -> Option<i32> {
        let bytes: [u8; 4] = self.buf.get(self.off..self.off + 4)?.try_into().ok()?;
        self.off += 4;
        Some(i32::from_be_bytes(bytes))
    }
    fn varint(&mut self) -> Option<u32> {
        let mut result = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            // 5th byte may only contribute the low 4 bits (u32 = 4*7 + 4).
            if i == 4 && (b & 0x7f) > 0x0f {
                return None;
            }
            result |= ((b & 0x7f) as u32) << (7 * i);
            if b & 0x80 == 0 {
                return Some(result);
            }
        }
        None
    }
    fn boolean(&mut self) -> Option<bool> {
        self.u8().map(|b| b != 0)
    }
}

/// Read one `HashedStack.STREAM_CODEC` value with all codec limits enforced.
fn read_hashed_stack(cursor: &mut Cursor<'_>) -> Option<HashedStack> {
    if !cursor.boolean()? {
        return Some(HashedStack::EMPTY);
    }
    let holder = cursor.varint()?;
    let count = cursor.varint()?;
    // Vanilla `ActualItem.count` is a Java `int` via `ByteBufCodecs.VAR_INT`.
    // Reject values that would overflow a signed int (e.g. u32::MAX) so an
    // untrusted prediction count can never reach the crafting/inventory path.
    if count > i32::MAX as u32 {
        return None;
    }
    let added_len = cursor.varint()?;
    if added_len > MAX_HASHED_COMPONENTS {
        return None;
    }
    // Every added entry is >= 5 bytes (varint id + 4-byte hash); reject early
    // so no loop can iterate over a count that the payload cannot support.
    if (added_len as usize).saturating_mul(5) > cursor.remaining() {
        return None;
    }
    let mut added = Vec::with_capacity(added_len as usize);
    for _ in 0..added_len {
        let ty = cursor.varint()?;
        let hash = cursor.i32()?;
        added.push((ty, hash));
    }
    let removed_len = cursor.varint()?;
    if removed_len > MAX_HASHED_COMPONENTS {
        return None;
    }
    // Every removed entry is >= 1 byte (varint id).
    if removed_len as usize > cursor.remaining() {
        return None;
    }
    let mut removed = Vec::with_capacity(removed_len as usize);
    for _ in 0..removed_len {
        removed.push(cursor.varint()?);
    }
    Some(HashedStack { holder: Some(holder), count, added, removed })
}

/// Bounded decode of untrusted SB 17. Returns `None` (caller ignores the
/// packet / resyncs) on any malformed, oversized, truncated or trailing data —
/// never panics and never allocates from an untrusted length.
pub fn decode_click(payload: &[u8]) -> Option<Click> {
    let mut c = Cursor::new(payload);
    let container_id = c.varint()?;
    let state_id = c.varint()?;
    let slot = c.i16()?;
    let button = c.u8()? as i8;
    let input = c.varint()?;
    let changed_len = c.varint()?;
    if changed_len > MAX_CHANGED_SLOTS {
        return None;
    }
    // Each changed entry is >= 3 bytes (slot i16 + presence byte).
    if (changed_len as usize).saturating_mul(3) > c.remaining() {
        return None;
    }
    let mut changed_slots = Vec::with_capacity(changed_len as usize);
    let mut changed_hashed = Vec::with_capacity(changed_len as usize);
    for _ in 0..changed_len {
        let s = c.i16()?;
        let hs = read_hashed_stack(&mut c)?;
        changed_slots.push((s, hs.as_stack()));
        changed_hashed.push((s, hs));
    }
    let carried_hashed = read_hashed_stack(&mut c)?;
    let carried = carried_hashed.as_stack();
    // Reject trailing bytes (vanilla FriendlyByteBuf requires full consumption).
    if c.remaining() != 0 {
        return None;
    }
    Some(Click {
        container_id, state_id, slot, button, input,
        changed_slots, carried, changed_hashed, carried_hashed,
    })
}

/// Encode a click (used by the probe and by round-trip tests).
///
/// Prefers the full `HashedStack` model when present so component-hash fields
/// survive a wire round trip; falls back to the reduced `Stack` projection for
/// locally-generated clicks built without hashes.
pub fn encode_click(click: &Click) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, click.container_id);
    p::write_varint(&mut out, click.state_id);
    out.extend_from_slice(&click.slot.to_be_bytes());
    out.push(click.button as u8);
    p::write_varint(&mut out, click.input);
    let use_hashed = click.changed_hashed.len() == click.changed_slots.len();
    p::write_varint(&mut out, click.changed_slots.len() as u32);
    for (i, (slot, stack)) in click.changed_slots.iter().enumerate() {
        out.extend_from_slice(&slot.to_be_bytes());
        if use_hashed {
            write_hashed_stack(&mut out, &click.changed_hashed[i].1);
        } else {
            write_hashed_stack(&mut out, &HashedStack::from_stack(stack));
        }
    }
    if click.carried_hashed.holder.is_some() || click.carried.is_empty() {
        write_hashed_stack(&mut out, &click.carried_hashed);
    } else {
        write_hashed_stack(&mut out, &HashedStack::from_stack(&click.carried));
    }
    out
}

fn write_hashed_stack(out: &mut Vec<u8>, hs: &HashedStack) {
    if hs.holder.is_none() {
        out.push(0);
        return;
    }
    out.push(1);
    p::write_varint(out, hs.holder.unwrap());
    p::write_varint(out, hs.count);
    p::write_varint(out, hs.added.len() as u32);
    for (ty, hash) in &hs.added {
        p::write_varint(out, *ty);
        out.extend_from_slice(&hash.to_be_bytes());
    }
    p::write_varint(out, hs.removed.len() as u32);
    for ty in &hs.removed {
        p::write_varint(out, *ty);
    }
}

// ---------------------------------------------------------------------------
// Slot access
// ---------------------------------------------------------------------------

/// Unified view over the two halves of a menu. Indexes are **menu slots**.
pub struct MenuView<'a> {
    pub kind: MenuKind,
    pub container: &'a mut Vec<ItemStack>,
    pub inventory: &'a mut crate::inventory::PlayerInventory,
    /// E136: slots that refuse placement (`MerchantResultSlot#mayPlace` = false).
    pub no_place_slots: &'a [i16],
}

impl MenuView<'_> {
    fn get(&self, menu_slot: i16) -> Stack {
        if menu_slot < 0 {
            return Stack::EMPTY;
        }
        let m = menu_slot as usize;
        if m < self.kind.container_slots() {
            let s = self.container.get(m).copied().unwrap_or(ItemStack { item: 0, count: 0 });
            if s.count == 0 {
                Stack::EMPTY
            } else {
                Stack::of(s.item, s.count)
            }
        } else if let Some(inv) = self.kind.player_inventory_slot(menu_slot) {
            self.inventory.slot(inv)
        } else {
            Stack::EMPTY
        }
    }

    fn set(&mut self, menu_slot: i16, stack: Stack) {
        // `no_place_slots` only blocks *placement* (`Slot#mayPlace`); picking a
        // result stack up must still clear it.
        if menu_slot < 0 {
            return;
        }
        let m = menu_slot as usize;
        if m < self.kind.container_slots() {
            if let Some(slot) = self.container.get_mut(m) {
                *slot = if stack.is_empty() {
                    ItemStack { item: 0, count: 0 }
                } else {
                    ItemStack { item: stack.item.unwrap_or(0), count: stack.count }
                };
            }
        } else if let Some(inv) = self.kind.player_inventory_slot(menu_slot) {
            self.inventory.set_slot(inv, stack);
        }
    }

    /// Slot range of the "other" section for `QUICK_MOVE`.
    fn opposite_slots(&self, from: i16) -> Vec<i16> {
        let size = self.kind.container_slots() as i16;
        if from < size {
            (size..size + 36).collect()
        } else {
            (0..size).collect()
        }
    }
}

/// An open container window for one connection (`AbstractContainerMenu` +
/// the server-side carried stack).
#[derive(Debug, Clone)]
pub struct OpenMenu {
    pub container_id: u32,
    pub kind: MenuKind,
    pub pos: (i32, i32, i32),
    /// `AbstractContainerMenu.incrementStateId()` — the client echoes it.
    pub state_id: i32,
    /// `AbstractContainerMenu.getCarried()`.
    pub carried: Stack,
    /// Last menu-slot snapshot sent to this connection. Used by the per-tick
    /// broadcastChanges path when another player mutates a shared container.
    pub last_synced_slots: Option<Vec<Stack>>,
    /// Cursor stack in the most recent authoritative menu snapshot.
    pub last_synced_carried: Option<Stack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuClickResult {
    Applied { state_id: i32, updates: Vec<(i16, Stack)> },
    ResyncRequired,
}

impl OpenMenu {
    /// `AbstractContainerMenu.incrementStateId()` keeps the wire id to 15 bits.
    pub fn increment_state_id(&mut self) -> i32 {
        self.state_id = (self.state_id + 1) & 0x7fff;
        self.state_id
    }
}

/// The full menu content in wire order (`container slots` then 36 player slots).
pub fn menu_content(kind: MenuKind, container: &[ItemStack], inv: &crate::inventory::PlayerInventory) -> Vec<Stack> {
    let mut out = Vec::with_capacity(kind.total_slots());
    for slot in container.iter().take(kind.container_slots()) {
        out.push(if slot.count == 0 {
            Stack::EMPTY
        } else {
            Stack::of(slot.item, slot.count)
        });
    }
    for k in 0..36 {
        let inv_slot = if k < 27 { 9 + k } else { k - 27 };
        out.push(inv.slot(inv_slot));
    }
    out
}

/// Read one menu slot out of the two halves (post-click value).
pub fn read_menu_slot(
    kind: MenuKind,
    container: &[ItemStack],
    inv: &crate::inventory::PlayerInventory,
    menu_slot: i16,
) -> Stack {
    if menu_slot < 0 {
        return Stack::EMPTY;
    }
    let m = menu_slot as usize;
    if m < kind.container_slots() {
        let s = container.get(m).copied().unwrap_or(ItemStack { item: 0, count: 0 });
        if s.count == 0 {
            Stack::EMPTY
        } else {
            Stack::of(s.item, s.count)
        }
    } else {
        kind.player_inventory_slot(menu_slot)
            .map(|i| inv.slot(i))
            .unwrap_or(Stack::EMPTY)
    }
}

/// Apply one click. Returns the menu slots whose contents changed.
///
/// `carried` is the server-side cursor stack (`AbstractContainerMenu
/// .getCarried`); it is mutated and re-synced by the caller.
pub fn apply_click(view: &mut MenuView<'_>, carried: &mut Stack, click: &Click) -> Vec<i16> {
    let mut changed: Vec<i16> = Vec::new();
    let mut touch = |slot: i16, changed: &mut Vec<i16>| {
        if !changed.contains(&slot) {
            changed.push(slot);
        }
    };
    match click.input {
        INPUT_PICKUP => {
            let slot = click.slot;
            let current = view.get(slot);
            // E136: `Slot#mayPlace` = false -> never accept items (the carried
            // stack stays untouched).
            let place_forbidden = view.no_place_slots.contains(&slot);
            if click.button == 0 {
                // Left click: whole stack.
                if current.is_empty() {
                    if !carried.is_empty() && !place_forbidden {
                        view.set(slot, *carried);
                        touch(slot, &mut changed);
                        *carried = Stack::EMPTY;
                    }
                } else if carried.is_empty() {
                    *carried = current;
                    view.set(slot, Stack::EMPTY);
                    touch(slot, &mut changed);
                } else if current.item == carried.item && !place_forbidden {
                    let space = DEFAULT_MAX_STACK_SIZE.saturating_sub(current.count);
                    let moved = space.min(carried.count);
                    if moved > 0 {
                        view.set(slot, Stack::of(current.item.unwrap_or(0), current.count + moved));
                        touch(slot, &mut changed);
                        carried.count -= moved;
                        if carried.count == 0 {
                            *carried = Stack::EMPTY;
                        }
                    }
                } else if !place_forbidden {
                    view.set(slot, *carried);
                    touch(slot, &mut changed);
                    *carried = current;
                }
            } else {
                // Right click: one item / half a stack.
                if current.is_empty() {
                    if !carried.is_empty() && !place_forbidden {
                        let one = Stack::of(carried.item.unwrap_or(0), 1);
                        view.set(slot, one);
                        touch(slot, &mut changed);
                        carried.count -= 1;
                        if carried.count == 0 {
                            *carried = Stack::EMPTY;
                        }
                    }
                } else if carried.is_empty() {
                    let half = current.count.div_ceil(2);
                    *carried = Stack::of(current.item.unwrap_or(0), half);
                    let rest = current.count - half;
                    view.set(slot, if rest == 0 { Stack::EMPTY } else { Stack::of(current.item.unwrap_or(0), rest) });
                    touch(slot, &mut changed);
                } else if current.item == carried.item
                    && current.count < DEFAULT_MAX_STACK_SIZE
                    && !place_forbidden
                {
                    view.set(slot, Stack::of(current.item.unwrap_or(0), current.count + 1));
                    touch(slot, &mut changed);
                    carried.count -= 1;
                    if carried.count == 0 {
                        *carried = Stack::EMPTY;
                    }
                }
            }
        }
        INPUT_QUICK_MOVE => {
            let from = click.slot;
            if from < 0 {
                return changed;
            }
            let stack = view.get(from);
            if stack.is_empty() {
                return changed;
            }
            let targets: Vec<i16> = view
                .opposite_slots(from)
                .into_iter()
                .filter(|s| !view.no_place_slots.contains(s))
                .collect();
            let mut remaining = stack.count;
            let item = stack.item.unwrap_or(0);
            // Merge into matching stacks first (`moveItemStackTo`).
            for target in &targets {
                if remaining == 0 {
                    break;
                }
                let t = view.get(*target);
                if t.is_empty() || t.item != Some(item) {
                    continue;
                }
                let space = DEFAULT_MAX_STACK_SIZE.saturating_sub(t.count);
                if space == 0 {
                    continue;
                }
                let moved = space.min(remaining);
                view.set(*target, Stack::of(item, t.count + moved));
                touch(*target, &mut changed);
                remaining -= moved;
            }
            // Then empty slots.
            for target in &targets {
                if remaining == 0 {
                    break;
                }
                let t = view.get(*target);
                if !t.is_empty() {
                    continue;
                }
                let moved = DEFAULT_MAX_STACK_SIZE.min(remaining);
                view.set(*target, Stack::of(item, moved));
                touch(*target, &mut changed);
                remaining -= moved;
            }
            if remaining != stack.count {
                view.set(from, if remaining == 0 { Stack::EMPTY } else { Stack::of(item, remaining) });
                touch(from, &mut changed);
            }
        }
        INPUT_SWAP => {
            // Number key: swap with hotbar slot `button` (0..8).
            let hotbar = click.button as i32;
            if !(0..9).contains(&hotbar) {
                return changed;
            }
            let from = click.slot;
            if from < 0 || view.no_place_slots.contains(&from) {
                return changed;
            }
            let a = view.get(from);
            let hotbar_slot = view.inventory.slot(hotbar as usize);
            view.set(from, hotbar_slot);
            view.inventory.set_slot(hotbar as usize, a);
            touch(from, &mut changed);
            if let Some(menu_slot) = view.kind.menu_slot_of_inventory(hotbar as usize) {
                touch(menu_slot, &mut changed);
            }
        }
        INPUT_PICKUP_ALL => {
            // `AbstractContainerMenu.canTakeItemForPickAll` is false for the
            // merchant screen. Vanilla only starts collection when the clicked
            // slot is empty (the second click of a double-click sequence).
            if view.kind == MenuKind::Merchant
                || !(0..view.kind.total_slots() as i16).contains(&click.slot)
                || !view.get(click.slot).is_empty()
                || carried.is_empty()
                || !(0..=1).contains(&click.button)
            {
                return changed;
            }
            let total = view.kind.total_slots() as i16;
            let mut candidates: Vec<i16> = (0..total).collect();
            if click.button == 1 {
                candidates.reverse();
            }
            for full_stack_pass in [false, true] {
                for slot in &candidates {
                    if carried.count >= DEFAULT_MAX_STACK_SIZE {
                        break;
                    }
                    let stack = view.get(*slot);
                    if stack.is_empty() || stack.item != carried.item {
                        continue;
                    }
                    if !full_stack_pass && stack.count == DEFAULT_MAX_STACK_SIZE {
                        continue;
                    }
                    let amount = stack.count.min(DEFAULT_MAX_STACK_SIZE - carried.count);
                    if amount == 0 {
                        continue;
                    }
                    let remaining = stack.count - amount;
                    view.set(
                        *slot,
                        if remaining == 0 {
                            Stack::EMPTY
                        } else {
                            Stack::of(stack.item.unwrap_or(0), remaining)
                        },
                    );
                    touch(*slot, &mut changed);
                    carried.count += amount;
                }
            }
        }
        // CLONE / THROW / QUICK_CRAFT are parsed but not applied yet.
        _ => {}
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::PlayerInventory;

    /// One click through a short-lived `MenuView`, so the borrows end before the
    /// assertions (what `BlockWorld::click_menu` does).
    fn click(
        kind: MenuKind,
        container: &mut Vec<ItemStack>,
        inv: &mut PlayerInventory,
        carried: &mut Stack,
        c: &Click,
    ) -> Vec<i16> {
        let mut view = MenuView {
            kind,
            container,
            inventory: inv,
            no_place_slots: &[],
        };
        apply_click(&mut view, carried, c)
    }

    fn chest_view(kind: MenuKind) -> (Vec<ItemStack>, PlayerInventory) {
        (
            vec![ItemStack { item: 0, count: 0 }; kind.container_slots()],
            PlayerInventory::new(),
        )
    }

    fn pickup(slot: i16, button: i8, input: u32) -> Click {
        Click {
            container_id: 1,
            state_id: 0,
            slot,
            button,
            input,
            changed_slots: vec![],
            carried: Stack::EMPTY,
            changed_hashed: vec![],
            carried_hashed: HashedStack::EMPTY,
        }
    }

    #[test]
    fn menu_ids_and_slot_mapping_match_vanilla() {
        // MenuType.java registration order — see the module docs.
        assert_eq!(MENU_GENERIC_9X3, 2);
        assert_eq!(MENU_HOPPER, 16);
        assert_eq!(MenuKind::Chest.total_slots(), 63);
        assert_eq!(MenuKind::Hopper.total_slots(), 41);
        // Chest: menu 27..53 = inventory 9..35, 54..62 = hotbar 0..8.
        assert_eq!(MenuKind::Chest.player_inventory_slot(27), Some(9));
        assert_eq!(MenuKind::Chest.player_inventory_slot(53), Some(35));
        assert_eq!(MenuKind::Chest.player_inventory_slot(54), Some(0));
        assert_eq!(MenuKind::Chest.player_inventory_slot(62), Some(8));
        assert_eq!(MenuKind::Chest.player_inventory_slot(26), None, "chest slot");
        assert_eq!(MenuKind::Chest.menu_slot_of_inventory(0), Some(54));
        assert_eq!(MenuKind::Chest.menu_slot_of_inventory(9), Some(27));
        assert_eq!(MenuKind::Chest.menu_slot_of_inventory(40), None, "offhand");
        // Hopper: 5 container slots then the same player section.
        assert_eq!(MenuKind::Hopper.player_inventory_slot(5), Some(9));
        assert_eq!(MenuKind::Hopper.player_inventory_slot(32), Some(0));
        assert_eq!(MenuKind::Hopper.menu_slot_of_inventory(0), Some(32));
    }

    /// E136: `MerchantResultSlot#mayPlace` = false — a forbidden slot never
    /// accepts items (and the carried stack is not lost), but picking up still
    /// works.
    #[test]
    fn no_place_slots_refuse_items_without_eating_the_carried_stack() {
        let (mut container, mut inv) = chest_view(MenuKind::Merchant);
        container[2] = ItemStack { item: 7, count: 4 };
        let mut carried = Stack::of(3, 5);
        let changed = {
            let mut view = MenuView {
                kind: MenuKind::Merchant,
                container: &mut container,
                inventory: &mut inv,
                no_place_slots: &[2],
            };
            apply_click(&mut view, &mut carried, &pickup(2, 0, INPUT_PICKUP))
        };
        assert!(changed.is_empty(), "nothing changed");
        assert_eq!(container[2], ItemStack { item: 7, count: 4 });
        assert_eq!((carried.item, carried.count), (Some(3), 5), "carried kept");
        // Picking the slot up is allowed (`mayPickup` is a trade-time check).
        let mut empty_carried = Stack::EMPTY;
        {
            let mut view = MenuView {
                kind: MenuKind::Merchant,
                container: &mut container,
                inventory: &mut inv,
                no_place_slots: &[2],
            };
            apply_click(&mut view, &mut empty_carried, &pickup(2, 0, INPUT_PICKUP));
        }
        assert_eq!((empty_carried.item, empty_carried.count), (Some(7), 4));
        assert_eq!(container[2].count, 0);
    }

    #[test]
    fn block_names_map_to_menus() {
        assert_eq!(MenuKind::of_block("chest"), Some(MenuKind::Chest));
        assert_eq!(MenuKind::of_block("trapped_chest"), Some(MenuKind::Chest));
        assert_eq!(MenuKind::of_block("hopper"), Some(MenuKind::Hopper));
        assert_eq!(MenuKind::of_block("stone"), None);
    }

    #[test]
    fn open_screen_payload_shape() {
        let b = encode_open_screen(1, MenuKind::Chest);
        // [container 1][menu type 2][TAG_String][len 5]["Chest"]
        assert_eq!(&b[..2], &[1, 2]);
        assert_eq!(b[2], 8);
        assert_eq!(&b[3..5], &[0, 5]);
        assert_eq!(&b[5..], b"Chest");
        let h = encode_open_screen(2, MenuKind::Hopper);
        assert_eq!(h[1], 16, "hopper menu id");
    }

    #[test]
    fn click_round_trip_through_the_wire_codec() {
        let mut c = pickup(0, 0, INPUT_PICKUP);
        c.state_id = 7;
        c.changed_slots = vec![(0, Stack::of(3, 16))];
        c.carried = Stack::of(9, 1);
        c.sync_hashed_from_stacks();
        let bytes = encode_click(&c);
        let decoded = decode_click(&bytes).expect("decode");
        assert_eq!(decoded, c);
    }

    // ---- R01: bounded / panic-free SB 17 parsing ----------------------------

    /// Build a minimal valid click payload with a caller-chosen number of
    /// changed slots, each an empty HashedStack. Used as a mutation base for
    /// malformed-input cases.
    fn raw_click(changed_len: u32) -> Vec<u8> {
        let mut b = Vec::new();
        p::write_varint(&mut b, 1); // container_id
        p::write_varint(&mut b, 0); // state_id
        b.extend_from_slice(&0i16.to_be_bytes()); // slot
        b.push(0); // button
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, changed_len);
        for _ in 0..changed_len {
            b.extend_from_slice(&0i16.to_be_bytes());
            b.push(0); // HashedStack EMPTY (optional absent)
        }
        b.push(0); // carried EMPTY
        b
    }

    #[test]
    fn r01_decode_empty_changed_map_and_boundaries() {
        // 0 changed slots decodes cleanly.
        assert!(decode_click(&raw_click(0)).is_some());
        // Exactly 128 is the vanilla map limit and must be accepted.
        assert!(decode_click(&raw_click(MAX_CHANGED_SLOTS)).is_some());
        // 129 exceeds MAX_SLOT_COUNT and must be rejected before allocation.
        assert!(decode_click(&raw_click(MAX_CHANGED_SLOTS + 1)).is_none());
    }

    #[test]
    fn r01_decode_truncated_varint_never_panics() {
        // A varint header cut mid-stream (continuation bit set, no further byte)
        // used to reach protocol::read_varint's expect()/panic!.
        let cases: [&[u8]; 6] = [
            &[],                       // empty
            &[0x80],                   // truncated container_id varint
            &[0x01, 0x80],             // truncated state_id varint
            &[0x01, 0x00, 0x00],       // slot i16 cut short
            &[0x01, 0x00, 0x00, 0x00], // button missing
            &[0xff, 0xff, 0xff, 0xff, 0xff], // >5-byte / overflow varint
        ];
        for payload in cases {
            assert!(decode_click(payload).is_none(), "truncated payload must be None: {:?}", payload);
        }
    }

    #[test]
    fn r01_decode_trailing_data_rejected() {
        let mut b = raw_click(0);
        b.push(0xde);
        b.push(0xad);
        assert!(decode_click(&b).is_none(), "trailing bytes must be rejected");
    }

    #[test]
    fn r01_decode_huge_changed_len_does_not_allocate() {
        // VarInt MAX (2^31-1) as changed_len: must be rejected by the 128 guard
        // before Vec::with_capacity. u32::MAX encoded as varint is 5 bytes.
        let mut b = Vec::new();
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 0);
        b.extend_from_slice(&0i16.to_be_bytes());
        b.push(0);
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, u32::MAX);
        assert!(decode_click(&b).is_none());
    }

    /// Append a present `HashedStack` with `added`/`removed` component counts.
    fn push_hashed_stack(b: &mut Vec<u8>, added: u32, removed: u32, valid_hash_bytes: bool) {
        b.push(1); // optional present
        p::write_varint(b, 1); // holder
        p::write_varint(b, 1); // count
        p::write_varint(b, added);
        for i in 0..added {
            p::write_varint(b, i);
            if valid_hash_bytes {
                b.extend_from_slice(&1234i32.to_be_bytes());
            }
        }
        p::write_varint(b, removed);
        for i in 0..removed {
            p::write_varint(b, i);
        }
    }

    #[test]
    fn r01_decode_hashed_stack_full_model_round_trips() {
        // A click with one changed slot carrying component hashes must preserve
        // the full HashedStack model (item/count/added hash/removed ids).
        let mut b = Vec::new();
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 3);
        b.extend_from_slice(&5i16.to_be_bytes());
        b.push(1);
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, 1); // one changed slot
        b.extend_from_slice(&5i16.to_be_bytes());
        push_hashed_stack(&mut b, 2, 1, true);
        push_hashed_stack(&mut b, 0, 0, true); // carried
        let click = decode_click(&b).expect("valid hashed stack decode");
        let hs = &click.changed_hashed[0].1;
        assert_eq!(hs.holder, Some(1));
        assert_eq!(hs.count, 1);
        assert_eq!(hs.added, vec![(0, 1234), (1, 1234)]);
        assert_eq!(hs.removed, vec![0]);
        assert_eq!(click.changed_slots[0].1, Stack::of(0, 1), "holder 1 = registry item 0");
        // Wire round trip preserves hashes.
        assert_eq!(decode_click(&encode_click(&click)).expect("re-decode"), click);
    }

    #[test]
    fn r01_decode_component_count_over_limit_rejected() {
        // added map > 256 must be rejected before any per-entry allocation.
        let mut b = Vec::new();
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 0);
        b.extend_from_slice(&0i16.to_be_bytes());
        b.push(0);
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, 0); // no changed slots
        // carried HashedStack with over-limit added count:
        b.push(1);
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, MAX_HASHED_COMPONENTS + 1);
        assert!(decode_click(&b).is_none());

        // removed collection > 256 must likewise be rejected.
        let mut b2 = Vec::new();
        p::write_varint(&mut b2, 1);
        p::write_varint(&mut b2, 0);
        b2.extend_from_slice(&0i16.to_be_bytes());
        b2.push(0);
        p::write_varint(&mut b2, INPUT_PICKUP);
        p::write_varint(&mut b2, 0);
        b2.push(1);
        p::write_varint(&mut b2, 1);
        p::write_varint(&mut b2, 1);
        p::write_varint(&mut b2, 0); // added
        p::write_varint(&mut b2, MAX_HASHED_COMPONENTS + 1); // removed
        assert!(decode_click(&b2).is_none());
    }

    #[test]
    fn r01_decode_exactly_256_components_accepted() {
        let mut b = Vec::new();
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 0);
        b.extend_from_slice(&0i16.to_be_bytes());
        b.push(0);
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, 0);
        push_hashed_stack(&mut b, MAX_HASHED_COMPONENTS, MAX_HASHED_COMPONENTS, true);
        let click = decode_click(&b).expect("256 is the codec limit, must be accepted");
        assert_eq!(click.carried_hashed.added.len(), MAX_HASHED_COMPONENTS as usize);
        assert_eq!(click.carried_hashed.removed.len(), MAX_HASHED_COMPONENTS as usize);
    }

    #[test]
    fn r01_decode_truncated_hash_map_rejected() {
        // added count claims 4 entries but only 1 hash is present.
        let mut b = Vec::new();
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 0);
        b.extend_from_slice(&0i16.to_be_bytes());
        b.push(0);
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, 0);
        b.push(1);
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 4); // added=4
        p::write_varint(&mut b, 0);
        b.extend_from_slice(&7i32.to_be_bytes()); // only one hash
        assert!(decode_click(&b).is_none());
    }

    #[test]
    fn r01_decode_duplicate_changed_slots_are_kept_as_prediction_data() {
        // Duplicate slot keys are legal at the codec layer (it is a map, but
        // the wire carries pairs); the server treats the whole set as
        // untrusted prediction and never writes it into inventory (R02).
        let mut b = Vec::new();
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 0);
        b.extend_from_slice(&2i16.to_be_bytes());
        b.push(0);
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, 2);
        b.extend_from_slice(&3i16.to_be_bytes());
        b.push(0);
        b.extend_from_slice(&3i16.to_be_bytes());
        b.push(0);
        b.push(0); // carried
        let click = decode_click(&b).expect("duplicate slots decode");
        assert_eq!(click.changed_slots.len(), 2);
    }

    #[test]
    fn r01_decode_negative_and_extreme_slot_values_are_bounded() {
        // slot is i16 on the wire; negative values (incl. SLOT_OUTSIDE=-999)
        // and extremes must decode without panic. Mutation code must reject
        // them separately (apply_click already guards slot < 0).
        for slot in [i16::MIN, SLOT_OUTSIDE, -1i16, 0, i16::MAX] {
            let mut b = Vec::new();
            p::write_varint(&mut b, 1);
            p::write_varint(&mut b, 0);
            b.extend_from_slice(&slot.to_be_bytes());
            b.push(0);
            p::write_varint(&mut b, INPUT_PICKUP);
            p::write_varint(&mut b, 0);
            b.push(0);
            assert!(decode_click(&b).is_some(), "slot {} must decode", slot);
        }
    }

    #[test]
    fn r01_decode_fuzz_corpus_never_panics() {
        // Deterministic bounded corpus: truncations of a valid payload and
        // random byte strings. Every input must return (Some valid | None),
        // never panic. No allocation proportional to an untrusted length.
        let base = raw_click(2);
        for cut in 0..=base.len() {
            let _ = decode_click(&base[..cut]);
        }
        let mut seed: u32 = 0x9E37_79B9;
        let mut buf = [0u8; 64];
        for _ in 0..1024 {
            for byte in buf.iter_mut() {
                seed = seed.wrapping_mul(16_607).wrapping_add(12_345);
                *byte = (seed >> 16) as u8;
            }
            let len = (seed as usize) % (buf.len() + 1);
            let _ = decode_click(&buf[..len]);
        }
    }

    #[test]
    fn r01_decode_overflowing_item_count_rejected() {
        // A present HashedStack with count = u32::MAX (invalid Java int) must be
        // rejected rather than projected into the crafting path.
        let mut b = Vec::new();
        p::write_varint(&mut b, 1);
        p::write_varint(&mut b, 0);
        b.extend_from_slice(&0i16.to_be_bytes());
        b.push(0);
        p::write_varint(&mut b, INPUT_PICKUP);
        p::write_varint(&mut b, 0);
        b.push(1); // present
        p::write_varint(&mut b, 1); // holder
        p::write_varint(&mut b, u32::MAX); // count overflow
        p::write_varint(&mut b, 0); // added
        p::write_varint(&mut b, 0); // removed
        assert!(decode_click(&b).is_none());
    }

    #[test]
    fn r01_hashed_stack_projection_matches_holder_convention() {
        // holder is registry id + 1: holder 0 = absent, holder 1 = item 0.
        let empty = HashedStack::EMPTY;
        assert!(empty.is_empty());
        assert_eq!(empty.as_stack(), Stack::EMPTY);
        let h0 = HashedStack { holder: Some(0), count: 5, added: vec![], removed: vec![] };
        assert_eq!(h0.as_stack(), Stack::EMPTY, "holder 0 is direct/absent");
        let h1 = HashedStack { holder: Some(1), count: 5, added: vec![], removed: vec![] };
        assert_eq!(h1.as_stack(), Stack::of(0, 5));
        let round = HashedStack::from_stack(&Stack::of(7, 3));
        assert_eq!(round.holder, Some(8));
        assert_eq!(round.as_stack(), Stack::of(7, 3));
    }

    #[test]
    fn left_click_picks_up_and_places_whole_stacks() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack { item: 3, count: 16 };
        let mut carried = Stack::EMPTY;
        let c = pickup(0, 0, INPUT_PICKUP);
        let changed = click(kind, &mut container, &mut inv, &mut carried, &c);
        assert_eq!(changed, vec![0]);
        assert_eq!(carried, Stack::of(3, 16));
        assert_eq!(container[0].count, 0);
        // Put it back.
        let changed = click(kind, &mut container, &mut inv, &mut carried, &c);
        assert_eq!(changed, vec![0]);
        assert!(carried.is_empty());
        assert_eq!(container[0], ItemStack { item: 3, count: 16 });
    }

    #[test]
    fn right_click_takes_half_and_places_one() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack { item: 3, count: 15 };
        let mut carried = Stack::EMPTY;
        click(kind, &mut container, &mut inv, &mut carried, &pickup(0, 1, INPUT_PICKUP));
        assert_eq!(carried, Stack::of(3, 8), "ceil(15/2)");
        assert_eq!(container[0].count, 7);
        click(kind, &mut container, &mut inv, &mut carried, &pickup(1, 1, INPUT_PICKUP));
        assert_eq!(container[1], ItemStack { item: 3, count: 1 });
        assert_eq!(carried, Stack::of(3, 7));
    }

    #[test]
    fn quick_move_moves_the_whole_stack_to_the_other_section() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[3] = ItemStack { item: 5, count: 40 };
        let mut carried = Stack::EMPTY;
        let changed = click(kind, &mut container, &mut inv, &mut carried, &pickup(3, 0, INPUT_QUICK_MOVE));
        assert_eq!(container[3].count, 0);
        assert_eq!(inv.slot(9).count, 40, "first main inventory slot");
        assert_eq!(changed, vec![27, 3]);
        // Moving it back out of the player section lands in the chest again.
        click(kind, &mut container, &mut inv, &mut carried, &pickup(27, 0, INPUT_QUICK_MOVE));
        assert_eq!(inv.slot(9).count, 0);
        assert_eq!(container[0], ItemStack { item: 5, count: 40 });
    }

    #[test]
    fn swap_exchanges_with_a_hotbar_slot() {
        let kind = MenuKind::Hopper;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack { item: 7, count: 2 };
        inv.add(11, 5); // inventory slot 0 (hotbar 0)
        let mut carried = Stack::EMPTY;
        let changed = click(kind, &mut container, &mut inv, &mut carried, &pickup(0, 0, INPUT_SWAP));
        assert_eq!(container[0], ItemStack { item: 11, count: 5 });
        assert_eq!(inv.slot(0), Stack::of(7, 2));
        assert_eq!(changed, vec![0, 32], "hopper: hotbar 0 is menu slot 32");
    }

    #[test]
    fn pickup_all_collects_partial_then_full_stacks_without_losing_items() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack { item: 5, count: 64 };
        container[1] = ItemStack { item: 5, count: 16 };
        inv.set_slot(9, Stack::of(5, 10));
        let mut carried = Stack::of(5, 10);
        let changed = click(
            kind,
            &mut container,
            &mut inv,
            &mut carried,
            &pickup(2, 0, INPUT_PICKUP_ALL),
        );
        assert_eq!(carried, Stack::of(5, 64));
        assert_eq!(container[0], ItemStack { item: 5, count: 36 });
        assert_eq!(container[1], ItemStack { item: 0, count: 0 });
        assert_eq!(inv.slot(9), Stack::EMPTY);
        assert_eq!(changed, vec![1, 27, 0]);
        let total = carried.count + container.iter().map(|s| s.count).sum::<u32>()
            + (0..36).map(|slot| inv.slot(slot).count).sum::<u32>();
        assert_eq!(total, 100, "item conservation across menu and player inventory");
    }

    #[test]
    fn pickup_all_respects_reverse_direction_and_merchant_gate() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack { item: 5, count: 30 };
        container[26] = ItemStack { item: 5, count: 30 };
        let mut carried = Stack::of(5, 10);
        let changed = click(
            kind,
            &mut container,
            &mut inv,
            &mut carried,
            &pickup(1, 1, INPUT_PICKUP_ALL),
        );
        assert_eq!(carried, Stack::of(5, 64));
        assert_eq!(container[26].count, 0, "reverse scan consumes the last container slot first");
        assert_eq!(container[0].count, 6, "then takes only the remaining capacity");
        assert_eq!(changed, vec![26, 0]);

        let kind = MenuKind::Merchant;
        let (mut merchant, mut inventory) = chest_view(kind);
        merchant[0] = ItemStack { item: 5, count: 4 };
        let mut carried = Stack::of(5, 10);
        assert!(click(
            kind,
            &mut merchant,
            &mut inventory,
            &mut carried,
            &pickup(2, 0, INPUT_PICKUP_ALL),
        ).is_empty());
        assert_eq!(merchant[0].count, 4);
        assert_eq!(carried, Stack::of(5, 10));
    }

    #[test]
    fn unknown_inputs_change_nothing() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack { item: 3, count: 1 };
        let mut carried = Stack::of(1, 1);
        for input in [INPUT_CLONE, INPUT_THROW, INPUT_QUICK_CRAFT, INPUT_PICKUP_ALL, 99] {
            assert!(click(kind, &mut container, &mut inv, &mut carried, &pickup(0, 0, input)).is_empty());
        }
        assert_eq!(container[0], ItemStack { item: 3, count: 1 });
        assert_eq!(carried, Stack::of(1, 1));
    }

    #[test]
    fn menu_state_id_wraps_at_the_vanilla_15_bit_boundary() {
        let mut menu = OpenMenu {
            container_id: 1,
            kind: MenuKind::Chest,
            pos: (0, 64, 0),
            state_id: 0x7fff,
            carried: Stack::EMPTY,
            last_synced_slots: None,
            last_synced_carried: None,
        };
        assert_eq!(menu.increment_state_id(), 0);
        assert_eq!(menu.state_id, 0);
    }
}
