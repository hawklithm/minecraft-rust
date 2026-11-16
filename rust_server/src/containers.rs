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
//! Scope (ledger E67): PICKUP (left/right), QUICK_MOVE and SWAP are implemented;
//! CLONE / THROW / QUICK_CRAFT / PICKUP_ALL are parsed but ignored (they need
//! creative mode, item drops and drag state). The `HashedStack` payload is
//! consumed but **not validated** — vanilla uses it to reject client
//! prediction drift; we accept the click and re-sync, which is safe for a
//! single-player-scale server (documented boundary).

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

/// One decoded `ServerboundContainerClickPacket`.
#[derive(Debug, Clone, PartialEq)]
pub struct Click {
    pub container_id: u32,
    pub state_id: u32,
    pub slot: i16,
    pub button: i8,
    pub input: u32,
    /// `changedSlots` — parsed to consume the bytes, not validated.
    pub changed_slots: Vec<(i16, Stack)>,
    /// `carriedItem` — parsed to consume the bytes, not validated.
    pub carried: Stack,
}

fn read_bool(buf: &[u8], off: &mut usize) -> Option<bool> {
    let b = *buf.get(*off)?;
    *off += 1;
    Some(b != 0)
}

fn read_i32(buf: &[u8], off: &mut usize) -> Option<i32> {
    let bytes: [u8; 4] = buf.get(*off..*off + 4)?.try_into().ok()?;
    *off += 4;
    Some(i32::from_be_bytes(bytes))
}

/// `HashedStack.STREAM_CODEC` (consumed, values discarded).
fn skip_hashed_stack(buf: &[u8], off: &mut usize) -> Option<Stack> {
    if !read_bool(buf, off)? {
        return Some(Stack::EMPTY);
    }
    let holder = p::read_varint(buf, off);
    let count = p::read_varint(buf, off);
    let added = p::read_varint(buf, off);
    for _ in 0..added {
        let _type = p::read_varint(buf, off);
        let _hash = read_i32(buf, off)?;
    }
    let removed = p::read_varint(buf, off);
    for _ in 0..removed {
        let _type = p::read_varint(buf, off);
    }
    // `HashedStack` carries component *hashes*, not values, so the parsed
    // stack never has durability information; the value is discarded anyway.
    Some(Stack { item: Some(holder.wrapping_sub(1)), count, damage: 0 })
}

pub fn decode_click(payload: &[u8]) -> Option<Click> {
    let mut off = 0usize;
    let container_id = p::read_varint(payload, &mut off);
    let state_id = p::read_varint(payload, &mut off);
    let slot = i16::from_be_bytes(payload.get(off..off + 2)?.try_into().ok()?);
    off += 2;
    let button = *payload.get(off)? as i8;
    off += 1;
    let input = p::read_varint(payload, &mut off);
    let changed_len = p::read_varint(payload, &mut off);
    let mut changed_slots = Vec::with_capacity(changed_len as usize);
    for _ in 0..changed_len {
        let s = i16::from_be_bytes(payload.get(off..off + 2)?.try_into().ok()?);
        off += 2;
        let stack = skip_hashed_stack(payload, &mut off)?;
        changed_slots.push((s, stack));
    }
    let carried = skip_hashed_stack(payload, &mut off)?;
    Some(Click { container_id, state_id, slot, button, input, changed_slots, carried })
}

/// Encode a click (used by the probe and by round-trip tests).
pub fn encode_click(click: &Click) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, click.container_id);
    p::write_varint(&mut out, click.state_id);
    out.extend_from_slice(&click.slot.to_be_bytes());
    out.push(click.button as u8);
    p::write_varint(&mut out, click.input);
    p::write_varint(&mut out, click.changed_slots.len() as u32);
    for (slot, stack) in &click.changed_slots {
        out.extend_from_slice(&slot.to_be_bytes());
        write_hashed_stack(&mut out, stack);
    }
    write_hashed_stack(&mut out, &click.carried);
    out
}

fn write_hashed_stack(out: &mut Vec<u8>, stack: &Stack) {
    if stack.is_empty() {
        out.push(0);
        return;
    }
    out.push(1);
    p::write_varint(out, stack.item.unwrap_or(0).wrapping_add(1));
    p::write_varint(out, stack.count);
    p::write_varint(out, 0); // no hashed component patch
    p::write_varint(out, 0);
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
        let bytes = encode_click(&c);
        let decoded = decode_click(&bytes).expect("decode");
        assert_eq!(decoded, c);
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
