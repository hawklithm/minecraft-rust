//! Client-side inventory + container window state (E68).
//!
//! Consumes the packets the server has been sending since E66/E67:
//!  - CB 19 `container_set_content` 閳?the whole menu (container 0 = player
//!    inventory in `InventoryMenu` order, or an open chest window);
//!  - CB 21 `container_set_slot`   閳?one slot;
//!  - CB 96 `set_held_slot`        閳?the selected hotbar slot;
//!  - CB 56 `open_screen` / CB 18 `container_close` 閳?window lifecycle.
//!
//! Wire formats are the ones verified in ledger E66/E67 (`ItemStack
//! OPTIONAL_STREAM_CODEC` = `[count]` or `[count][raw item id][added count][removed count]`).
//!
//! Scope (ledger E68): the client keeps the raw numeric item id 閳?it has no
//! item registry, so the HUD paints a colour derived from the id instead of an
//! item icon (documented boundary). Slot *clicking* is supported for the chest
//! window only (left/right/shift/number keys), which is what a mouse can do
//! without a full drag state machine.

use crate::protocol as p;

/// `InventoryMenu` slot count for container 0.
pub const PLAYER_MENU_SLOTS: usize = 46;
/// Hotbar menu slots inside container 0 (`InventoryMenu` puts the hotbar last).
pub const PLAYER_HOTBAR_FIRST: usize = 36;
/// HUD-only menu type for the local player inventory projection; never encoded on the wire.
pub const LOCAL_PLAYER_MENU_TYPE: u32 = u32::MAX;
/// Native 26.3 `MenuType` registry ids for AbstractFurnaceMenu implementations.
pub const FURNACE_MENU_TYPES: [u32; 3] = [10, 14, 22]; // blast furnace, furnace, smoker
pub const BREWING_MENU_TYPE: u32 = 11;
/// `MenuType.ENCHANTMENT` registry id (14th registration).
pub const ENCHANTMENT_MENU_TYPE: u32 = 13;
/// `MenuType.GRINDSTONE` registry id (`anvil` = 8).
pub const GRINDSTONE_MENU_TYPE: u32 = 15;
/// `MenuType.SMITHING` registry id (`shulker_box` = 20).
pub const SMITHING_MENU_TYPE: u32 = 21;
/// `MenuType.LOOM` registry id (`lectern` = 17).
pub const LOOM_MENU_TYPE: u32 = 18;
/// `MenuType.BEACON` registry id (`anvil` = 8).
pub const BEACON_MENU_TYPE: u32 = 9;
/// `MenuType.CARTOGRAPHY_TABLE` registry id (`smoker` = 22).
pub const CARTOGRAPHY_MENU_TYPE: u32 = 23;
/// `MenuType.CRAFTER_3X3` registry id (`generic_3x3` = 6).
pub const CRAFTER_MENU_TYPE: u32 = 7;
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

/// A vanilla container interaction before it is encoded as `SB 18`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAction {
    Pickup { right_button: bool },
    QuickMove,
    PickupAll { reverse: bool },
    Throw { all: bool },
    Clone,
    QuickCraft { header: u8, distribution: u8 },
    Swap { hotbar_slot: usize },
}

/// Convert an interaction to `(ContainerInput, button)` using the 26.3 menu
/// packet values. Creative-only actions are gated at the caller and again by
/// the authoritative server.
pub fn container_action_packet(action: ContainerAction, creative_mode: bool) -> Option<(u32, i8)> {
    Some(match action {
        ContainerAction::Pickup { right_button } => (INPUT_PICKUP, right_button as i8),
        ContainerAction::QuickMove => (INPUT_QUICK_MOVE, 0),
        ContainerAction::PickupAll { reverse } => (INPUT_PICKUP_ALL, reverse as i8),
        ContainerAction::Throw { all } => (INPUT_THROW, all as i8),
        ContainerAction::Clone if creative_mode => (INPUT_CLONE, 2),
        ContainerAction::Clone => return None,
        ContainerAction::QuickCraft { header, distribution } => {
            if header > 2 || distribution > 2 || (distribution == 2 && !creative_mode) {
                return None;
            }
            (INPUT_QUICK_CRAFT, ((distribution << 2) | header) as i8)
        }
        ContainerAction::Swap { hotbar_slot } => {
            (INPUT_SWAP, container_hotbar_swap_button(hotbar_slot)?)
        }
    })
}

/// `PICKUP_ALL` is only selected for a double-click while carrying an item and
/// when the clicked slot is empty, matching `AbstractContainerMenu.doClick`.
pub fn is_pickup_all_candidate(double_click: bool, carried_nonempty: bool, clicked_empty: bool) -> bool {
    double_click && carried_nonempty && clicked_empty
}

/// Map a hovered-slot number-key action to the `SWAP` packet button. Number
/// keys 1..9 address player hotbar slots 0..8 in `AbstractContainerMenu`.
pub fn container_hotbar_swap_button(hotbar_slot: usize) -> Option<i8> {
    (hotbar_slot < 9).then_some(hotbar_slot as i8)
}

/// `DataComponents.DAMAGE` component id (`data_components.rs`).
pub const COMPONENT_DAMAGE: u32 = component_core::component_ids::DAMAGE;
/// `DataComponents.CUSTOM_NAME` component id (`data_components.rs`). The client
/// presently consumes the NBT string while keeping its compact render stack.
pub const COMPONENT_CUSTOM_NAME: u32 = component_core::component_ids::CUSTOM_NAME;
/// `DataComponents.REPAIR_COST` component id (`data_components.rs`).
pub const COMPONENT_REPAIR_COST: u32 = component_core::component_ids::REPAIR_COST;

/// One `ItemStack` as far as the client cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stack {
    /// Owned typed patch shared cheaply with UI snapshots; never interned globally.
    pub patch: std::sync::Arc<component_core::Patch>,
    pub item: u32,
    pub count: u32,
    /// `ItemStack.getDamageValue()` (E71); 0 for a fresh stack.
    pub damage: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurabilityBar {
    pub width: u32,
    pub color_rgb: u32,
}

fn durability_rgb(remaining: f32) -> u32 {
    let hue = remaining / 3.0;
    let sector = (hue * 6.0) as i32 % 6;
    let fraction = hue * 6.0 - sector as f32;
    let saturation = 1.0_f32;
    let value = 1.0_f32;
    let p = value * (1.0 - saturation);
    let q = value * (1.0 - fraction * saturation);
    let t = value * (1.0 - (1.0 - fraction) * saturation);
    let (red, green, blue) = match sector {
        0 => (value, t, p), 1 => (q, value, p), 2 => (p, value, t),
        3 => (p, q, value), 4 => (t, p, value), _ => (value, p, q),
    };
    let byte = |channel: f32| ((channel * 255.0) as i32).clamp(0, 255) as u32;
    (byte(red) << 16) | (byte(green) << 8) | byte(blue)
}

impl Stack {
    pub fn of(item: u32, count: u32) -> Stack {
        Stack { item, count: if item==0 {0} else {count}, damage: 0, patch: Default::default() }
    }

    pub(crate) fn effective_component(&self, id: u32) -> Option<&component_core::Value> {
        if self.item == 0 || self.count == 0 || self.patch.removed.contains(&id) { return None; }
        self.patch.added_value(id).or_else(|| component_core::prototypes::item(self.item)?.added_value(id))
    }

    /// Shared immutable native defaults plus this stack's actual patch.
    pub fn max_damage(&self) -> u32 {
        match self.effective_component(2) { Some(component_core::Value::Int(value)) => (*value).max(0) as u32, _ => 0 }
    }

    fn raw_damage_value(&self) -> u32 {
        if self.item == 0 || self.count == 0 || self.patch.removed.contains(&3) { return 0; }
        if let Some(component_core::Value::Int(value)) = self.patch.added_value(3) { return (*value).max(0) as u32; }
        if self.damage != 0 { return self.damage; } // Legacy in-process constructors.
        match self.effective_component(3) { Some(component_core::Value::Int(value)) => (*value).max(0) as u32, _ => 0 }
    }

    pub fn damage_value(&self) -> u32 { self.raw_damage_value().min(self.max_damage()) }

    pub fn is_damageable(&self) -> bool {
        self.effective_component(2).is_some()
            && !self.patch.removed.contains(&3)
            && (self.effective_component(3).is_some() || self.damage != 0)
            && self.effective_component(4).is_none()
    }
    /// Native `ItemStack.nextDamageWillBreak`: a damageable stack at max-1.
    pub fn next_damage_will_break(&self) -> bool {
        self.is_damageable() && self.damage_value() >= self.max_damage().saturating_sub(1)
    }

    /// Remaining durability in `0.0..=1.0`, or `None` when the stack is not
    /// damageable / not damaged (`ItemStack.isDamaged`).
    pub fn durability(&self) -> Option<f32> {
        let max = self.max_damage();
        let damage = self.damage_value();
        if !self.is_damageable() || max == 0 || damage == 0 {
            return None;
        }
        Some((max as f32 - damage as f32) / max as f32)
    }

    pub fn durability_bar(&self) -> Option<DurabilityBar> {
        let remaining = self.durability()?;
        let max = self.max_damage() as f32;
        let width = (13.0_f32 - self.damage_value() as f32 * 13.0 / max).round().clamp(0.0, 13.0) as u32;
        Some(DurabilityBar { width, color_rgb: durability_rgb(remaining.max(0.0)) })
    }
    /// A colour for the item swatch. The client has no item textures (or even
    /// an item registry), so the icon is a deterministic hue per item id.
    pub fn color(&self) -> [f32; 4] {
        let h = (self.item.wrapping_mul(2_654_435_761) >> 8) & 0xFF;
        let hue = (h as f32 / 255.0) * 6.0;
        let (s, v) = (0.55, 0.95);
        let c = v * s;
        let x = c * (1.0 - ((hue % 2.0) - 1.0).abs());
        let (r, g, b) = match hue as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = v - c;
        [r + m, g + m, b + m, 0.95]
    }
}

/// An open container window.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub container_id: u32,
    pub menu_type: u32,
    pub title: String,
    /// Menu slots in wire order (`container閳ヮ泦 then the 36 player slots).
    pub slots: Vec<Option<Stack>>,
    /// `AbstractContainerMenu.getCarried()` (the stack on the cursor).
    pub carried: Option<Stack>,
    pub state_id: i32,
    /// StonecutterMenu.DataSlot(0), received in CB 20. `None` means no update
    /// has arrived for this menu yet; -1 is the server's explicit no-recipe state.
    pub selected_recipe: Option<i16>,
    /// AbstractFurnaceMenu data slots: lit time, lit duration, cooking
    /// progress, and total cooking time. Updates arrive independently.
    pub furnace_data: [Option<i16>; 4],
    pub brewing_data: [Option<i16>; 4],
    /// EnchantmentMenu.AddDataSlot order: costs 0..2, enchantment seed,
    /// enchant clues 0..2, level clues 0..2.
    pub enchanting_data: [Option<i16>; 10],
}

impl Window {
    /// `container slots` at the front of the menu (27 for a chest, 5 hopper).
    pub fn container_slots(&self) -> usize {
        // Registry ids from 26.3 MenuType. Menus that append the standard
        // player inventory have a fixed container section; preserve the
        // payload-derived fallback for other menus.
        match self.menu_type {
            0..=5 => 9 * (self.menu_type as usize + 1),
            6 | 7 => 9,
            12 => 10, // Crafting: result + 3x3 grid
            10 | 14 | 22 => 3, // Blast furnace / furnace / smoker
            BREWING_MENU_TYPE => 5,
            ENCHANTMENT_MENU_TYPE => 2, // Enchantment: item + lapis
            GRINDSTONE_MENU_TYPE => 3, // Grindstone: two inputs + result
            SMITHING_MENU_TYPE => 4, // Smithing: template/base/addition/result
            LOOM_MENU_TYPE => 4, // Loom: banner/dye/pattern/result
            BEACON_MENU_TYPE => 1, // Beacon: one payment slot
            CARTOGRAPHY_MENU_TYPE => 3, // Cartography: map/additional/result
            // Crafter: 9 grid slots plus the non-interactive result.
            CRAFTER_MENU_TYPE => 10,
            16 => 5,
            19 => 3,  // Merchant: two inputs + result
            24 => 2,  // Stonecutter: input + selected result
            _ => self.slots.len().saturating_sub(36),
        }
    }

    pub fn rows(&self) -> usize {
        self.container_slots().div_ceil(9)
    }

    pub fn is_furnace_menu(&self) -> bool {
        FURNACE_MENU_TYPES.contains(&self.menu_type)
    }

    pub fn is_brewing_menu(&self) -> bool {
        self.menu_type == BREWING_MENU_TYPE
    }
}

/// Everything the HUD needs: the 46-slot player menu, the held slot and the
/// optional open window.
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryState {
    pub registry_context: std::sync::Arc<component_core::registry_context::RegistryContext>,
    pub player: Vec<Option<Stack>>,
    pub selected: usize,
    pub window: Option<Window>,
    /// InventoryMenu retains its own state/cursor even while another menu is open.
    pub player_state_id: i32,
    pub player_carried: Option<Stack>,
    /// Raw inventory slots 41/42 (BODY/SADDLE) have no player-menu slot.
    pub extra_equipment: [Option<Stack>; 2],
    pub cursor_packets: u32,
    pub player_inventory_packets: u32,
    /// Diagnostics for F3 / tests.
    pub content_packets: u32,
    pub slot_packets: u32,
}

impl Default for InventoryState {
    fn default() -> Self {
        InventoryState {
            registry_context: std::sync::Arc::default(),
            player: vec![None; PLAYER_MENU_SLOTS],
            selected: 0,
            window: None,
            player_state_id: 0,
            player_carried: None,
            extra_equipment: [None, None],
            cursor_packets: 0,
            player_inventory_packets: 0,
            content_packets: 0,
            slot_packets: 0,
        }
    }
}

impl InventoryState {
    /// Hotbar slot `i` (0..8) as shown in the HUD.
    pub fn hotbar(&self, i: usize) -> Option<Stack> {
        self.player.get(PLAYER_HOTBAR_FIRST + i).cloned().flatten()
    }

    /// The stack in the player's hand.
    pub fn held(&self) -> Option<Stack> {
        self.hotbar(self.selected)
    }

    /// The production network worker and integration tests use this same dispatcher.
    /// A malformed packet is fully decoded before any state is changed.
    pub fn apply_packet(&mut self, packet_id: u32, payload: &[u8]) -> Result<bool, component_core::Error> {
        use crate::packet_ids::*;
        match packet_id {
            CB_CONTAINER_SET_CONTENT => {
                let (id, state, slots, carried) = decode_set_content_checked(payload)?;
                self.apply_content(id, state, slots, carried);
            }
            CB_CONTAINER_SET_SLOT => {
                let (id, state, slot, stack) = decode_set_slot_checked(payload)?;
                self.apply_slot(id, state, slot, stack);
            }
            CB_SET_CURSOR_ITEM => self.apply_cursor(decode_set_cursor_checked(payload)?),
            CB_SET_PLAYER_INVENTORY => {
                let (slot, stack) = decode_set_player_inventory_checked(payload)?;
                self.apply_player_inventory(slot, stack);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn write_player_slot(&mut self, slot: usize, stack: Option<Stack>) {
        if let Some(target) = self.player.get_mut(slot) {
            *target = stack.clone();
            if let Some(w) = self.window.as_mut() {
                if let Some(target) = window_player_slot(slot, w).and_then(|index| w.slots.get_mut(index)) {
                    *target = stack;
                }
            }
        }
    }

    pub fn apply_content(&mut self, container_id: u32, state_id: i32,
                         stacks: Vec<Option<Stack>>, carried: Option<Stack>) {
        self.content_packets += 1;
        if container_id == 0 {
            self.player = stacks;
            self.player.resize(PLAYER_MENU_SLOTS, None);
            self.player_state_id = state_id;
            self.player_carried = carried.clone();
            if let Some(w) = self.window.as_mut() {
                for (i, slot) in self.player.iter().enumerate() {
                    if let Some(target) = window_player_slot(i, w).and_then(|index| w.slots.get_mut(index)) {
                        *target = slot.clone();
                    }
                }
                if w.container_id == 0 { w.carried = carried; w.state_id = state_id; }
            }
        } else if let Some(w) = self.window.as_mut().filter(|w| w.container_id == container_id) {
            w.slots = stacks;
            w.carried = carried;
            w.state_id = state_id;
            for (slot, target) in self.player.iter_mut().enumerate() {
                if let Some(source) = window_player_slot(slot, w).and_then(|index| w.slots.get(index)) {
                    *target = source.clone();
                }
            }
        }
    }

    pub fn apply_slot(&mut self, container_id: u32, state_id: i32, slot: i16, stack: Option<Stack>) {
        let Ok(slot) = usize::try_from(slot) else { return };
        if container_id == 0 {
            if slot >= self.player.len() { return; }
            self.slot_packets += 1;
            self.player_state_id = state_id;
            self.write_player_slot(slot, stack);
            if let Some(w) = self.window.as_mut().filter(|w| w.container_id == 0) { w.state_id = state_id; }
        } else if let Some(w) = self.window.as_mut().filter(|w| w.container_id == container_id) {
            let Some(target) = w.slots.get_mut(slot) else { return };
            *target = stack.clone();
            w.state_id = state_id;
            self.slot_packets += 1;
            for (player_slot, target) in self.player.iter_mut().enumerate() {
                if window_player_slot(player_slot, w) == Some(slot) { *target = stack.clone(); break; }
            }
        }
    }

    pub fn apply_cursor(&mut self, stack: Option<Stack>) {
        self.cursor_packets += 1;
        if let Some(w) = self.window.as_mut() {
            w.carried = stack.clone();
            if w.container_id == 0 { self.player_carried = stack; }
        } else { self.player_carried = stack; }
    }

    pub fn apply_player_inventory(&mut self, slot: usize, stack: Option<Stack>) {
        let menu_slot = match slot {
            0..=8 => 36 + slot,
            9..=35 => slot,
            36..=39 => 44 - slot,
            40 => 45,
            41..=42 => {
                self.extra_equipment[slot - 41] = stack;
                self.player_inventory_packets += 1;
                return;
            }
            _ => return,
        };
        self.player_inventory_packets += 1;
        self.write_player_slot(menu_slot, stack);
    }

    /// Apply a valid creative-mode placement locally before its serverbound
    /// packet. Vanilla does not promise a same-slot echo for accepted writes.
    /// This changes only the canonical player slot and its local menu mirror;
    /// it does not fabricate packet counters or state ids.
    pub fn predict_creative_slot(&mut self, slot: i16, stack: Stack) -> bool {
        let Ok(slot) = usize::try_from(slot) else { return false };
        if !(9..=44).contains(&slot)
            || stack.item == 0
            || stack.count == 0
            || self.player.get(slot).is_none()
        {
            return false;
        }
        if let Some(window) = self.window.as_ref() {
            if window.container_id != 0
                || window.carried.is_some()
                || window.slots.get(slot).is_none()
            {
                return false;
            }
        }
        self.write_player_slot(slot, Some(stack));
        true
    }

    /// Apply `CB_CONTAINER_SET_DATA` to the currently open menu.
    pub fn apply_data(&mut self, container_id: u32, property: i16, value: i16) {
        if let Some(window) = self.window.as_mut() {
            if window.container_id != container_id {
                return;
            }
            if window.menu_type == 24 && property == 0 {
                window.selected_recipe = Some(value);
            } else if window.menu_type == ENCHANTMENT_MENU_TYPE {
                if let Ok(index) = usize::try_from(property) {
                    if let Some(slot) = window.enchanting_data.get_mut(index) {
                        *slot = Some(value);
                    }
                }
            } else if window.is_furnace_menu() {
                if let Ok(index) = usize::try_from(property) {
                    if let Some(slot) = window.furnace_data.get_mut(index) {
                        *slot = Some(value);
                    }
                }
            } else if window.is_brewing_menu() {
                if let Ok(index) = usize::try_from(property) {
                    if let Some(slot) = window.brewing_data.get_mut(index) {
                        *slot = Some(value);
                    }
                }
            }
        }
    }

    pub fn set_held_slot(&mut self, slot: usize) {
        if slot < 9 {
            self.selected = slot;
        }
    }

    pub fn open_window(&mut self, container_id: u32, menu_type: u32, title: String) {
        let slots = match menu_type {
            0..=5 => 9 * (menu_type as usize + 1) + 36,
            6 | 7 => 9 + 36,
            12 => 10 + 36,
            10 | 14 | 19 | 22 => 3 + 36,
            BREWING_MENU_TYPE | 16 => 5 + 36,
            24 => 2 + 36,
            ENCHANTMENT_MENU_TYPE => 2 + 36,
            GRINDSTONE_MENU_TYPE => 3 + 36,
            SMITHING_MENU_TYPE => 4 + 36,
            LOOM_MENU_TYPE => 4 + 36,
            BEACON_MENU_TYPE => 1 + 36,
            CARTOGRAPHY_MENU_TYPE => 3 + 36,
            CRAFTER_MENU_TYPE => 10 + 36,
            _ => 36,
        };
        self.window = Some(Window {
            container_id,
            menu_type,
            title,
            slots: vec![None; slots],
            carried: None,
            state_id: 0,
            selected_recipe: None,
            furnace_data: [None; 4],
            brewing_data: [None; 4],
            enchanting_data: [None; 10],
        });
    }

    /// Open the local InventoryMenu view (container id 0) from the latest
    /// authoritative player inventory state. This does not send a server
    /// open-screen request; the server already owns this menu for the player.
    pub fn open_player_inventory(&mut self) {
        self.window = Some(Window {
            container_id: 0,
            menu_type: LOCAL_PLAYER_MENU_TYPE,
            title: "Inventory".into(),
            slots: {
                let mut slots = self.player.clone();
                slots.resize(PLAYER_MENU_SLOTS, None);
                slots
            },
            carried: self.player_carried.clone(),
            state_id: self.player_state_id,
            selected_recipe: None,
            furnace_data: [None; 4],
            brewing_data: [None; 4],
            enchanting_data: [None; 10],
        });
    }

    pub fn close_window(&mut self, container_id: u32) {
        if self.window.as_ref().map(|w| w.container_id) == Some(container_id) {
            self.window = None;
        }
    }
}

/// `InventoryMenu` slot 閳?menu slot inside an open window.
///
/// `InventoryMenu` orders the player half as `9..=35` (main inventory) then
/// `36..=44` (hotbar); a container window orders it as `container + 0..=26`
/// (main) then `container + 27..=35` (hotbar).
fn window_player_slot(player_menu_slot: usize, w: &Window) -> Option<usize> {
    if w.container_id == 0 { return (player_menu_slot < PLAYER_MENU_SLOTS).then_some(player_menu_slot); }
    let base = w.container_slots();
    match player_menu_slot {
        9..=35 => Some(base + (player_menu_slot - 9)),
        36..=44 => Some(base + 27 + (player_menu_slot - 36)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Wire decoders
// ---------------------------------------------------------------------------

fn read_stack(buf: &[u8], off: &mut usize) -> Option<Stack> {
    read_stack_checked(buf,off).ok()
}
fn read_stack_checked(buf: &[u8], off: &mut usize) -> Result<Stack,component_core::Error> {
    let stack = component_core::read_stack(buf,off,1658)?;
    let damage = match stack.patch.added_value(COMPONENT_DAMAGE) {
        Some(component_core::Value::Int(value)) => *value as u32, _ => 0,
    };
    Ok(Stack { item: stack.item.unwrap_or(0), count: stack.count, damage, patch: std::sync::Arc::new(stack.patch) })
}

fn opt(stack: Stack) -> Option<Stack> {
    if stack.count == 0 || stack.item == 0 {
        None
    } else {
        Some(stack)
    }
}

/// CB 19 body 閳?(container_id, state_id, slots, carried).
pub fn decode_set_content(payload: &[u8]) -> Option<(u32, i32, Vec<Option<Stack>>, Option<Stack>)> {
    decode_set_content_checked(payload).ok()
}
pub fn decode_set_content_checked(payload: &[u8]) -> Result<(u32,i32,Vec<Option<Stack>>,Option<Stack>),component_core::Error> {
    use component_core::{Cursor,Error};
    if payload.len() > component_core::MAX_WIRE_BYTES { return Err(Error::Limit); }
    let mut c=Cursor::new(payload,0);
    let container=c.varint()?; let state=c.varint()? as i32; let count=c.varint()? as usize;
    // Protocol list sizes are bounded by remaining bytes before allocation.
    if count > 4096 || count > c.remaining() { return Err(Error::Limit); }
    let mut off=c.pos; let mut slots=Vec::new();
    for _ in 0..count { slots.push(opt(read_stack_checked(payload,&mut off)?)); }
    let carried=opt(read_stack_checked(payload,&mut off)?);
    if off != payload.len() { return Err(Error::Invalid); }
    Ok((container,state,slots,carried))
}

/// CB 21 body, requiring the complete component patch and exact consumption.
pub fn decode_set_slot(payload: &[u8]) -> Option<(u32, i32, i16, Option<Stack>)> {
    decode_set_slot_checked(payload).ok()
}
pub fn decode_set_slot_checked(payload: &[u8]) -> Result<(u32,i32,i16,Option<Stack>),component_core::Error> {
    use component_core::{Cursor,Error};
    if payload.len() > component_core::MAX_WIRE_BYTES { return Err(Error::Limit); }
    let mut c=Cursor::new(payload,0);
    let container=c.varint()?; let state=c.varint()? as i32; let slot=c.i16()?;
    if slot < 0 { return Err(Error::Invalid); }
    let mut off=c.pos; let stack=opt(read_stack_checked(payload,&mut off)?);
    if off != payload.len() { return Err(Error::Invalid); }
    Ok((container,state,slot,stack))
}

/// Standalone cursor packets address the currently active menu.
pub fn decode_set_cursor_checked(payload: &[u8]) -> Result<Option<Stack>, component_core::Error> {
    if payload.len() > component_core::MAX_WIRE_BYTES { return Err(component_core::Error::Limit); }
    let mut off = 0;
    let stack = opt(read_stack_checked(payload, &mut off)?);
    if off != payload.len() { return Err(component_core::Error::Invalid); }
    Ok(stack)
}

/// Player inventory packets use raw Inventory indices, not InventoryMenu indices.
pub fn decode_set_player_inventory_checked(payload: &[u8]) -> Result<(usize, Option<Stack>), component_core::Error> {
    if payload.len() > component_core::MAX_WIRE_BYTES { return Err(component_core::Error::Limit); }
    let mut cursor = component_core::Cursor::new(payload, 0);
    let slot = cursor.varint()? as usize;
    if slot >= 43 { return Err(component_core::Error::Invalid); }
    let mut off = cursor.pos;
    let stack = opt(read_stack_checked(payload, &mut off)?);
    if off != payload.len() { return Err(component_core::Error::Invalid); }
    Ok((slot, stack))
}

/// CB 20 body 閳?(container_id, property, value).
pub fn decode_set_data(payload: &[u8]) -> Option<(u32, i16, i16)> {
    let mut cursor = component_core::Cursor::new(payload, 0);
    let container_id = cursor.varint().ok()?;
    let property = cursor.i16().ok()?;
    let value = cursor.i16().ok()?;
    if cursor.pos != payload.len() {
        return None;
    }
    Some((container_id, property, value))
}

/// CB 96 body 閳?slot.
pub fn decode_held_slot(payload: &[u8]) -> Option<usize> {
    let mut off = 0usize;
    let slot = p::read_varint(payload, &mut off) as usize;
    if slot < 9 { Some(slot) } else { None }
}

/// CB 56 body 閳?(container_id, menu_type, title).
pub fn decode_open_screen(payload: &[u8]) -> Option<(u32, u32, String)> {
    let mut off = 0usize;
    let container_id = p::read_varint(payload, &mut off);
    let menu_type = p::read_varint(payload, &mut off);
    // ComponentSerialization.TRUSTED_STREAM_CODEC carries a full network NBT
    // component: literal TAG_String or structured TAG_Compound/TAG_List.
    let mut cursor = component_core::Cursor::new(payload, off);
    let component = cursor.nbt().ok()?;
    if cursor.remaining() != 0 {
        return None;
    }
    let title = component_plain_text(&component, 0)?;
    Some((container_id, menu_type, title))
}

fn component_field<'a>(
    fields: &'a std::collections::BTreeMap<Vec<u16>, component_core::Tag>,
    name: &str,
) -> Option<&'a component_core::Tag> {
    let key: Vec<u16> = name.encode_utf16().collect();
    fields.get(&key)
}

fn component_string(tag: &component_core::Tag) -> Option<String> {
    match tag {
        component_core::Tag::String(units) => String::from_utf16(units).ok(),
        _ => None,
    }
}

/// Resolve the title subset of Minecraft's network Component NBT using the
/// existing checked NBT reader and bundled language table. Formatting/style
/// metadata is intentionally ignored; visible text, translation arguments,
/// fallbacks, and `extra` siblings are retained.
fn component_plain_text(tag: &component_core::Tag, depth: usize) -> Option<String> {
    if depth > 64 {
        return None;
    }
    match tag {
        component_core::Tag::String(units) => String::from_utf16(units).ok(),
        component_core::Tag::List(_, values) => {
            let mut text = String::new();
            for value in values {
                text.push_str(&component_plain_text(value, depth + 1)?);
            }
            Some(text)
        }
        component_core::Tag::Compound(fields) => {
            let mut text = if let Some(literal) = component_field(fields, "text") {
                component_string(literal)?
            } else if let Some(translate) = component_field(fields, "translate") {
                let key = component_string(translate)?;
                let args = match component_field(fields, "with") {
                    None => Vec::new(),
                    Some(component_core::Tag::List(_, values)) => values
                        .iter()
                        .map(|value| component_plain_text(value, depth + 1))
                        .collect::<Option<Vec<_>>>()?,
                    Some(_) => return None,
                };
                match crate::lang::translate_with_args(&key, &args) {
                    Some(translated) => translated,
                    None => match component_field(fields, "fallback") {
                        Some(fallback) => {
                            crate::lang::format_template(&component_string(fallback)?, &args)
                        }
                        None => key,
                    },
                }
            } else if let Some(fallback) = component_field(fields, "fallback") {
                component_string(fallback)?
            } else {
                return None;
            };
            if let Some(extra) = component_field(fields, "extra") {
                let component_core::Tag::List(_, siblings) = extra else {
                    return None;
                };
                for sibling in siblings {
                    text.push_str(&component_plain_text(sibling, depth + 1)?);
                }
            }
            Some(text)
        }
        _ => None,
    }
}

/// CB 18 body 閳?container id.
pub fn decode_close(payload: &[u8]) -> Option<u32> {
    if payload.is_empty() {
        return Some(0);
    }
    let mut off = 0usize;
    Some(p::read_varint(payload, &mut off))
}

// ---------------------------------------------------------------------------
// Wire encoders (serverbound)
// ---------------------------------------------------------------------------

fn write_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(b);
}

fn write_hashed_stack(out: &mut Vec<u8>, stack: Option<Stack>) {
    match stack {
        None => out.push(0),
        Some(s) => {
            out.push(1);
            p::write_varint(out, s.item);
            p::write_varint(out, s.count);
            p::write_varint(out, 0); // no hashed component patch
            p::write_varint(out, 0);
        }
    }
}

/// SB 18 `container_click`. `changed` stays empty: the server re-syncs with
/// CB 19 after every click (ledger E67 boundary 閳?HashedStack is not
/// validated server-side either).
pub fn encode_click(
    container_id: u32,
    state_id: i32,
    slot: i16,
    button: i8,
    input: u32,
    carried: Option<Stack>,
) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, state_id as u32);
    write_bytes(&mut out, &slot.to_be_bytes());
    out.push(button as u8);
    p::write_varint(&mut out, input);
    p::write_varint(&mut out, 0); // changedSlots
    write_hashed_stack(&mut out, carried);
    out
}

/// SB 47 `set_carried_item` = `[short slot]`.
pub fn encode_set_carried_item(slot: usize) -> Vec<u8> {
    (slot as i16).to_be_bytes().to_vec()
}

/// SB 18 `container_close` = `[CONTAINER_ID]`.
pub fn encode_close(container_id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, container_id);
    out
}

/// SB 17 `container_button_click` = `[container id VarInt][button id VarInt]`.
/// Stonecutter buttons use the selected recipe's zero-based index.
pub fn encode_button_click(container_id: u32, button_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, button_id);
    out
}

// ---------------------------------------------------------------------------
// Window layout (screen pixels, top-left origin)
// ---------------------------------------------------------------------------

/// A rectangle on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Screen layout of an open window: the container grid on top, then the player
/// main inventory (3 rows) and the hotbar (1 row), matching vanilla's
/// `AbstractContainerScreen` proportions.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowLayout {
    pub panel: Rect,
    pub slots: Vec<(i16, Rect)>,
    pub title: Rect,
    /// Stonecutter's two non-slot recipe-selection buttons (previous, next).
    pub recipe_buttons: Option<(Rect, Rect)>,
    /// EnchantmentMenu's three offer buttons (`clickMenuButton` ids 0..2).
    pub enchant_buttons: Option<[Rect; 3]>,
}

/// Convert a click on the stonecutter's non-slot recipe buttons into the
/// zero-based button id sent by `ServerboundContainerButtonClickPacket`.
pub fn stonecutter_recipe_button_target(
    window: &Window,
    layout: &WindowLayout,
    x: f32,
    y: f32,
) -> Option<u32> {
    if window.menu_type != 24 {
        return None;
    }
    let (previous, next) = layout.recipe_buttons?;
    let selected = window.selected_recipe.unwrap_or(-1);
    if previous.contains(x, y) {
        Some(selected.saturating_sub(1).max(0) as u32)
    } else if next.contains(x, y) {
        Some(selected.saturating_add(1).max(0) as u32)
    } else {
        None
    }
}

/// Convert a click on one of the `EnchantmentScreen` offer rows into the
/// zero-based `clickMenuButton` id sent by `ServerboundContainerButtonClickPacket`.
pub fn enchantment_button_target(
    window: &Window,
    layout: &WindowLayout,
    x: f32,
    y: f32,
) -> Option<u32> {
    if window.menu_type != ENCHANTMENT_MENU_TYPE {
        return None;
    }
    let buttons = layout.enchant_buttons?;
    buttons.iter().position(|rect| rect.contains(x, y)).map(|index| index as u32)
}

/// Slot pitch used by the window (the HUD uses 40 px; the panel uses the same
/// so the swatches line up with the hotbar).
pub const WINDOW_SLOT_PX: f32 = 40.0;
pub const WINDOW_SLOT_GAP: f32 = 2.0;
pub const WINDOW_HOTBAR_GAP: f32 = 12.0;

impl WindowLayout {
    pub fn new(window: &Window, screen: (u32, u32)) -> Self {
        if window.container_id == 0 {
            return Self::player_inventory(screen);
        }
        Self::for_menu(window.menu_type, window.container_slots(), screen)
    }

    /// Layout using the menu-specific slot coordinates from the 26.3 client.
    /// The server menu index is retained as the layout slot id, so pointer hit
    /// testing and the packet's slot field always share the same mapping.
    pub fn for_menu(menu_type: u32, container: usize, screen: (u32, u32)) -> Self {
        if menu_type == LOCAL_PLAYER_MENU_TYPE {
            return Self::player_inventory(screen);
        }
        let native_generic_rows = Self::native_generic_rows(menu_type, container);
        let mut positions = Vec::<(i16, f32, f32)>::with_capacity(container + 36);
        let mut add = |slot: usize, x: f32, y: f32| {
            positions.push((slot as i16, x, y));
        };

        let player_top = match menu_type {
            16 => 51.0, // HopperMenu.addStandardInventorySlots
            0..=5 => 18.0 + (container / 9) as f32 * 18.0 + 13.0,
            _ => 84.0, // CraftingMenu / AbstractFurnaceMenu / EnchantmentMenu
        };

        match menu_type {
            12 => {
                add(0, 124.0, 35.0); // result
                for row in 0..3 {
                    for col in 0..3 {
                        add(1 + row * 3 + col, 30.0 + col as f32 * 18.0, 17.0 + row as f32 * 18.0);
                    }
                }
            }
            10 | 14 | 22 => {
                add(0, 56.0, 17.0);
                add(1, 56.0, 53.0);
                add(2, 116.0, 35.0);
            }
            BREWING_MENU_TYPE => {
                add(0, 56.0, 51.0);
                add(1, 79.0, 58.0);
                add(2, 102.0, 51.0);
                add(3, 79.0, 17.0);
                add(4, 17.0, 17.0);
            }
            16 => {
                for col in 0..5 {
                    add(col, 44.0 + col as f32 * 18.0, 20.0);
                }
            }
            19 => {
                add(0, 136.0, 37.0);
                add(1, 162.0, 37.0);
                add(2, 220.0, 37.0);
            }
            24 => {
                add(0, 104.0, 35.0); // ingredient
                add(1, 148.0, 35.0); // selected recipe result
            }
            13 => {
                add(0, 15.0, 47.0); // item to enchant
                add(1, 35.0, 47.0); // lapis lazuli
            }
            15 => {
                add(0, 49.0, 19.0); // input
                add(1, 49.0, 40.0); // additional input
                add(2, 129.0, 34.0); // result
            }
            21 => {
                add(0, 8.0, 48.0); // template
                add(1, 26.0, 48.0); // base
                add(2, 44.0, 48.0); // addition
                add(3, 98.0, 48.0); // result
            }
            18 => {
                add(0, 13.0, 26.0); // banner
                add(1, 33.0, 26.0); // dye
                add(2, 23.0, 45.0); // pattern
                add(3, 143.0, 57.0); // result
            }
            9 => {
                add(0, 136.0, 110.0); // beacon payment
            }
            23 => {
                add(0, 15.0, 15.0); // map
                add(1, 15.0, 52.0); // additional
                add(2, 145.0, 39.0); // result
            }
            7 => {
                // CrafterMenu: 3x3 grid at (26,17) step 18, then the result.
                for row in 0..3 {
                    for column in 0..3 {
                        add(row * 3 + column,
                            26.0 + column as f32 * 18.0,
                            17.0 + row as f32 * 18.0);
                    }
                }
                add(45, 134.0, 35.0); // non-interactive result
            }
            _ => {
                for slot in 0..container {
                    let row = slot / 9;
                    let col = slot % 9;
                    add(slot, 8.0 + col as f32 * 18.0, 18.0 + row as f32 * 18.0);
                }
            }
        }
        let player_x = if menu_type == 19 { 108.0 } else { 8.0 };
        let main_y = player_top;
        for k in 0..27usize {
            add(container + k, player_x + (k % 9) as f32 * 18.0, main_y + (k / 9) as f32 * 18.0);
        }
        for k in 0..9usize {
            add(container + 27 + k, player_x + k as f32 * 18.0, player_top + 58.0);
        }
        let native_background = matches!(menu_type, 10 | 11 | 12 | 14 | 22);
        let mut layout = if let Some(rows) = native_generic_rows {
            Self::from_native_generic(rows, positions, screen)
        } else if native_background {
            Self::from_native_176x166(positions, screen)
        } else {
            Self::from_vanilla_positions(positions, screen)
        };
        if menu_type == 24 {
            let scale = WINDOW_SLOT_PX / 18.0;
            let origin_x = layout.panel.x + 10.0 - 8.0 * scale;
            let origin_y = layout.panel.y + 10.0 + 20.0 - 18.0 * scale;
            let button = |x: f32| Rect {
                x: origin_x + x * scale,
                y: origin_y + 18.0 * scale,
                w: 18.0 * scale,
                h: 18.0 * scale,
            };
            layout.recipe_buttons = Some((button(12.0), button(35.0)));
        } else if menu_type == ENCHANTMENT_MENU_TYPE {
            // `EnchantmentScreen`: three offer rows at x=60..108, y=14..55.
            let scale = WINDOW_SLOT_PX / 18.0;
            let origin_x = layout.panel.x + 10.0 - 8.0 * scale;
            let origin_y = layout.panel.y + 10.0 + 20.0 - 18.0 * scale;
            let button = |y: f32| Rect {
                x: origin_x + 60.0 * scale,
                y: origin_y + y * scale,
                w: 108.0 * scale,
                h: 19.0 * scale,
            };
            layout.enchant_buttons = Some([button(14.0), button(33.0), button(52.0)]);
        }
        layout
    }

    /// Whether this menu/count pair is one of the native 26.3 generic chest
    /// menus (rows 1 through 6, with nine container slots per row).
    pub fn is_native_generic_menu(menu_type: u32, container: usize) -> bool {
        Self::native_generic_rows(menu_type, container).is_some()
    }

    fn native_generic_rows(menu_type: u32, container: usize) -> Option<u32> {
        let rows = menu_type.checked_add(1).filter(|rows| (1..=6).contains(rows))?;
        (container == rows as usize * 9).then_some(rows)
    }

    /// Layout from just the container slot count for older HUD snapshots.
    pub fn for_panel(container: usize, screen: (u32, u32)) -> Self {
        Self::for_menu(2, container, screen)
    }

    fn from_vanilla_positions(positions: Vec<(i16, f32, f32)>, screen: (u32, u32)) -> Self {
        let scale = WINDOW_SLOT_PX / 18.0;
        let pad = 10.0;
        let title_h = 20.0;
        let min_x = positions.iter().map(|(_, x, _)| *x).fold(f32::INFINITY, f32::min);
        let max_x = positions.iter().map(|(_, x, _)| *x).fold(f32::NEG_INFINITY, f32::max) + 18.0;
        let min_y = positions.iter().map(|(_, _, y)| *y).fold(f32::INFINITY, f32::min);
        let max_y = positions.iter().map(|(_, _, y)| *y).fold(f32::NEG_INFINITY, f32::max) + 18.0;
        let content_w = (max_x - min_x) * scale;
        let content_h = (max_y - min_y) * scale;
        let panel = Rect {
            x: (screen.0 as f32 - content_w - pad * 2.0) / 2.0,
            y: (screen.1 as f32 - content_h - title_h - pad * 2.0) / 2.0,
            w: content_w + pad * 2.0,
            h: content_h + title_h + pad * 2.0,
        };
        let origin_x = panel.x + pad - min_x * scale;
        let origin_y = panel.y + pad + title_h - min_y * scale;
        let slots = positions.into_iter().map(|(slot, x, y)| (slot, Rect {
            x: origin_x + x * scale,
            y: origin_y + y * scale,
            w: WINDOW_SLOT_PX,
            h: WINDOW_SLOT_PX,
        })).collect();
        WindowLayout {
            panel,
            slots,
            title: Rect { x: panel.x + pad, y: panel.y + pad, w: content_w, h: title_h },
            recipe_buttons: None,
            enchant_buttons: None,
        }
    }

    /// Generic `ContainerScreen` uses the 176x(114+18*rows) native panel and
    /// centers it in the ceil-scaled logical viewport.
    fn from_native_generic(
        rows: u32,
        positions: Vec<(i16, f32, f32)>,
        screen: (u32, u32),
    ) -> Self {
        let mut scale = 1u32;
        while screen.0 / (scale + 1) >= 320 && screen.1 / (scale + 1) >= 240 {
            scale += 1;
        }
        let s = scale as f32;
        let image_height = 114 + 18 * rows;
        let logical_w = screen.0.div_ceil(scale) as i64;
        let logical_h = screen.1.div_ceil(scale) as i64;
        let left = (logical_w - 176) / 2;
        let top = (logical_h - i64::from(image_height)) / 2;
        let panel = Rect {
            x: left as f32 * s,
            y: top as f32 * s,
            w: 176.0 * s,
            h: image_height as f32 * s,
        };
        let slots = positions
            .into_iter()
            .map(|(slot, x, y)| {
                (
                    slot,
                    Rect {
                        // The native item origin is (x,y); its 18x18 hitbox
                        // starts one logical pixel earlier in each direction.
                        x: panel.x + (x - 1.0) * s,
                        y: panel.y + (y - 1.0) * s,
                        w: 18.0 * s,
                        h: 18.0 * s,
                    },
                )
            })
            .collect();
        WindowLayout {
            panel,
            slots,
            title: Rect {
                x: panel.x + 8.0 * s,
                y: panel.y + 6.0 * s,
                w: 160.0 * s,
                h: 10.0 * s,
            },
            recipe_buttons: None,
            enchant_buttons: None,
        }
    }

    /// Crafting and furnace-family screens use the native 176x166 container
    /// background. Their 18-unit slot pitch follows the same integer GUI scale
    /// as the creative screen, keeping drawing and hit testing aligned.
    fn from_native_176x166(positions: Vec<(i16, f32, f32)>, screen: (u32, u32)) -> Self {
        let mut scale = 1u32;
        while screen.0 / (scale + 1) >= 320 && screen.1 / (scale + 1) >= 240 {
            scale += 1;
        }
        let s = scale as f32;
        // Native Window uses ceil-scaled dimensions, then integer division for
        // AbstractContainerScreen.leftPos/topPos. Project that logical origin
        // back to device pixels so odd viewport remainders match vanilla.
        let logical_w = screen.0.div_ceil(scale);
        let logical_h = screen.1.div_ceil(scale);
        let left = logical_w.saturating_sub(176) / 2;
        let top = logical_h.saturating_sub(166) / 2;
        let panel = Rect {
            x: left as f32 * s,
            y: top as f32 * s,
            w: 176.0 * s,
            h: 166.0 * s,
        };
        let slots = positions
            .into_iter()
            .map(|(slot, x, y)| {
                (
                    slot,
                    Rect {
                        // Native Slot content begins at (x,y), while
                        // AbstractContainerScreen.isHovering uses an 18x18
                        // hitbox from (x-1,y-1). draw_window_stack insets this
                        // rect by one logical pixel to recover item origin.
                        x: panel.x + (x - 1.0) * s,
                        y: panel.y + (y - 1.0) * s,
                        w: 18.0 * s,
                        h: 18.0 * s,
                    },
                )
            })
            .collect();
        WindowLayout {
            panel,
            slots,
            title: Rect {
                x: panel.x + 8.0 * s,
                y: panel.y + 6.0 * s,
                w: 160.0 * s,
                h: 10.0 * s,
            },
            recipe_buttons: None,
            enchant_buttons: None,
        }
    }

    /// Vanilla `InventoryMenu` (the player E screen) slot order and geometry.
    pub fn player_inventory(screen: (u32, u32)) -> Self {
        let mut positions = Vec::with_capacity(PLAYER_MENU_SLOTS);
        positions.push((0i16, 154.0, 28.0)); // crafting result
        for row in 0..2 {
            for col in 0..2 {
                positions.push(((1 + row * 2 + col) as i16, 98.0 + col as f32 * 18.0, 18.0 + row as f32 * 18.0));
            }
        }
        for i in 0..4 {
            positions.push(((5 + i) as i16, 8.0, 8.0 + i as f32 * 18.0)); // armor
        }
        for k in 0..27usize {
            positions.push(((9 + k) as i16, 8.0 + (k % 9) as f32 * 18.0, 84.0 + (k / 9) as f32 * 18.0));
        }
        for k in 0..9usize {
            positions.push(((36 + k) as i16, 8.0 + k as f32 * 18.0, 142.0));
        }
        positions.push((45i16, 77.0, 62.0)); // offhand
        Self::from_vanilla_positions(positions, screen)
    }

    /// Menu slot under the cursor.
    pub fn slot_at(&self, x: f32, y: f32) -> Option<i16> {
        self.slots.iter().find(|(_, r)| r.contains(x, y)).map(|(s, _)| *s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(item: u32, count: u32) -> Stack {
        Stack::of(item, count)
    }

    /// The exact bytes the server writes for a plain stack (ledger E66).
    fn stack_bytes(item: u32, count: u32) -> Vec<u8> {
        let mut out = Vec::new();
        p::write_varint(&mut out, count);
        if count > 0 {
            p::write_varint(&mut out, item);
            p::write_varint(&mut out, 0);
            p::write_varint(&mut out, 0);
        }
        out
    }

    #[test]
    fn brewing_menu_uses_five_native_slots_and_receives_four_data_properties() {
        let mut inventory = InventoryState::default();
        inventory.open_window(17, BREWING_MENU_TYPE, "Brewing Stand".into());
        let window = inventory.window.as_ref().unwrap();
        assert_eq!(window.slots.len(), 41);
        assert_eq!(window.container_slots(), 5);
        assert!(window.is_brewing_menu());

        inventory.apply_data(17, 0, 400);
        inventory.apply_data(17, 1, 20);
        inventory.apply_data(17, 2, 400);
        inventory.apply_data(17, 3, 20);
        inventory.apply_data(17, 4, 99);
        let window = inventory.window.as_ref().unwrap();
        assert_eq!(window.brewing_data, [Some(400), Some(20), Some(400), Some(20)]);
        assert_eq!(window.furnace_data, [None; 4]);

        let layout = WindowLayout::new(window, (800, 600));
        assert_eq!(layout.slots.len(), 41);
        let ingredient = layout.slots.iter().find(|(slot, _)| *slot == 3).unwrap().1;
        assert_eq!(layout.slot_at(ingredient.x + ingredient.w / 2.0, ingredient.y + ingredient.h / 2.0), Some(3));
        let player = layout.slots.iter().find(|(slot, _)| *slot == 5).unwrap().1;
        assert_eq!(layout.slot_at(player.x + player.w / 2.0, player.y + player.h / 2.0), Some(5));
    }

    fn creative_prediction_stack() -> Stack {
        let mut patch = component_core::Patch::default();
        patch.set(COMPONENT_DAMAGE, component_core::Value::Int(17));
        patch.set(COMPONENT_CUSTOM_NAME, component_core::Value::Component(
            component_core::Tag::literal("Predicted item"),
        ));
        patch.remove(COMPONENT_REPAIR_COST);
        Stack {
            item: 7,
            count: 3,
            damage: 17,
            patch: std::sync::Arc::new(patch),
        }
    }

    #[test]
    fn creative_prediction_updates_player_and_local_inventory_menu_without_ack() {
        let mut inventory = InventoryState::default();
        inventory.open_player_inventory();
        let stack = creative_prediction_stack();
        let counters = (
            inventory.content_packets,
            inventory.slot_packets,
            inventory.cursor_packets,
            inventory.player_inventory_packets,
            inventory.player_state_id,
            inventory.window.as_ref().unwrap().state_id,
        );

        assert!(inventory.predict_creative_slot(36, stack.clone()));
        assert_eq!(inventory.hotbar(0), Some(stack.clone()));
        assert_eq!(inventory.player[36], Some(stack.clone()));
        assert_eq!(inventory.window.as_ref().unwrap().slots[36], Some(stack.clone()));
        assert!(std::sync::Arc::ptr_eq(
            &inventory.player[36].as_ref().unwrap().patch,
            &stack.patch,
        ));
        assert!(std::sync::Arc::ptr_eq(
            &inventory.window.as_ref().unwrap().slots[36].as_ref().unwrap().patch,
            &stack.patch,
        ));
        assert_eq!(
            counters,
            (
                inventory.content_packets,
                inventory.slot_packets,
                inventory.cursor_packets,
                inventory.player_inventory_packets,
                inventory.player_state_id,
                inventory.window.as_ref().unwrap().state_id,
            ),
            "local prediction does not invent an authoritative packet or state id",
        );
    }

    #[test]
    fn creative_prediction_rejects_invalid_slots_and_remote_windows_without_mutation() {
        let stack = creative_prediction_stack();
        let mut local = InventoryState::default();
        local.open_player_inventory();
        let before = local.clone();
        assert!(!local.predict_creative_slot(8, stack.clone()));
        assert_eq!(local, before);
        assert!(!local.predict_creative_slot(36, Stack::of(0, 0)));
        assert_eq!(local, before);

        local.open_window(7, 2, "Remote chest".into());
        let before_remote = local.clone();
        assert!(!local.predict_creative_slot(36, stack));
        assert_eq!(local, before_remote);
    }

    #[test]
    fn authoritative_player_inventory_packet_replaces_creative_prediction() {
        let mut inventory = InventoryState::default();
        inventory.open_player_inventory();
        assert!(inventory.predict_creative_slot(36, creative_prediction_stack()));

        let mut payload = Vec::new();
        p::write_varint(&mut payload, 0); // raw player Inventory hotbar slot 0
        payload.extend(stack_bytes(55, 2));
        assert!(inventory.apply_packet(crate::packet_ids::CB_SET_PLAYER_INVENTORY, &payload).unwrap());

        let authoritative = Some(stack(55, 2));
        assert_eq!(inventory.hotbar(0), authoritative);
        assert_eq!(inventory.player[36], authoritative);
        assert_eq!(inventory.window.as_ref().unwrap().slots[36], authoritative);
        assert_eq!(inventory.player_inventory_packets, 1);
    }

    /// The exact bytes the server writes for a damaged stack (ledger E71).
    fn damaged_stack_bytes(item: u32, count: u32, damage: u32) -> Vec<u8> {
        let mut out = Vec::new();
        p::write_varint(&mut out, count);
        p::write_varint(&mut out, item);
        p::write_varint(&mut out, 1); // one added component
        p::write_varint(&mut out, 0); // removed count precedes entries
        p::write_varint(&mut out, COMPONENT_DAMAGE);
        p::write_varint(&mut out, damage);
        out
    }

    #[test]
    fn decodes_the_damage_component() {
        let bytes = damaged_stack_bytes(1047, 1, 120);
        // count 1, then raw item 1047 as a two-byte varint (0x97 0x08).
        assert_eq!(&bytes[..3], &[1, 0x97, 0x08]);
        let mut off = 0;
        let s = read_stack(&bytes, &mut off).expect("decodes");
        assert_eq!(s, Stack { item: 1047, count: 1, damage: 120, patch: std::sync::Arc::new(component_core::Patch { added: [(3,std::sync::Arc::new(component_core::Value::Int(120)))].into(), removed: Default::default() }) });
        assert_eq!(off, bytes.len());
        // A plain stack still round-trips.
        let mut off = 0;
        assert_eq!(read_stack(&stack_bytes(7, 3), &mut off), Some(stack(7, 3)));
    }

    #[test]
    fn consumes_the_custom_name_nbt_string_component() {
        let text = b"Excalibur";
        let mut bytes = vec![1, 7, 1, 0, 6, 8];
        bytes.extend_from_slice(&(text.len() as u16).to_be_bytes());
        bytes.extend_from_slice(text);
        let mut off = 0;
        let decoded=read_stack(&bytes,&mut off).unwrap();
        assert_eq!((decoded.item,decoded.count),(7,1));
        assert_eq!(decoded.patch.added_value(6),Some(&component_core::Value::Component(component_core::Tag::literal("Excalibur"))));
        assert_eq!(off, bytes.len());
    }

    #[test]
    fn consumes_repair_cost_as_a_varint_component() {
        let bytes = [1, 7, 1, 0, 19, 0xac, 0x02];
        let mut off = 0;
        let decoded=read_stack(&bytes,&mut off).unwrap();
        assert_eq!((decoded.item,decoded.count),(7,1));
        assert_eq!(decoded.patch.added_value(19),Some(&component_core::Value::Int(300)));
        assert_eq!(off, bytes.len());
    }

    #[test]
    fn an_unknown_component_is_rejected_not_guessed() {
        // `[count][holder][added=1][type=99 閳ヮ泝` 閳?the payload length is unknown,
        // so decoding must fail instead of silently mis-parsing the rest.
        let mut bytes = Vec::new();
        p::write_varint(&mut bytes, 1);
        p::write_varint(&mut bytes, 8);
        p::write_varint(&mut bytes, 1);
        p::write_varint(&mut bytes, 0);
        p::write_varint(&mut bytes, 99);
        p::write_varint(&mut bytes, 7);
        let mut off = 0;
        assert_eq!(read_stack(&bytes, &mut off), None);
    }

    #[test]
    fn durability_fraction_follows_the_prototype_max_damage() {
        // iron_pickaxe = item 1047, `ToolMaterial.IRON` durability 250.
        let fresh = Stack { item: 1047, count: 1, damage: 0, patch: Default::default() };
        assert_eq!(fresh.max_damage(), 250);
        assert_eq!(fresh.durability(), None, "a fresh stack shows no bar");
        let half = Stack { item: 1047, count: 1, damage: 125, patch: Default::default() };
        assert_eq!(half.durability(), Some(0.5));
        let nearly = Stack { item: 1047, count: 1, damage: 249, patch: Default::default() };
        let left = nearly.durability().unwrap();
        assert!((left - 0.004).abs() < 1e-6, "{left}");
        // A non-damageable item has no maximum at all.
        let dirt = Stack::of(55, 64);
        assert_eq!(dirt.max_damage(), 0);
        assert_eq!(dirt.durability(), None);
        // Golden tools are the fragile ones (32).
        let gold = Stack { item: 1042, count: 1, damage: 1, patch: Default::default() };
        assert_eq!(gold.max_damage(), 32);
    }

    #[test]
    fn decodes_a_container_set_content_packet() {
        let mut payload = Vec::new();
        p::write_varint(&mut payload, 0);
        p::write_varint(&mut payload, 3);
        p::write_varint(&mut payload, 46);
        for i in 0..46u32 {
            if i == 36 {
                payload.extend(stack_bytes(55, 5));
            } else {
                payload.extend(stack_bytes(0, 0));
            }
        }
        payload.extend(stack_bytes(0, 0)); // carried
        let (cid, state, slots, carried) = decode_set_content(&payload).expect("decode");
        assert_eq!((cid, state), (0, 3));
        assert_eq!(slots.len(), PLAYER_MENU_SLOTS);
        assert_eq!(slots[36], Some(stack(55, 5)));
        assert_eq!(carried, None);

        let mut inv = InventoryState::default();
        inv.apply_content(cid, state, slots, carried);
        assert_eq!(inv.hotbar(0), Some(stack(55, 5)));
        assert_eq!(inv.held(), Some(stack(55, 5)));
    }

    #[test]
    fn decodes_a_set_slot_and_held_slot() {
        let mut payload = Vec::new();
        p::write_varint(&mut payload, 1);
        p::write_varint(&mut payload, 9);
        payload.extend_from_slice(&36i16.to_be_bytes());
        payload.extend(stack_bytes(7, 2));
        let (cid, state, slot, st) = decode_set_slot(&payload).expect("decode");
        assert_eq!((cid, state, slot), (1, 9, 36));
        assert_eq!(st, Some(stack(7, 2)));

        assert_eq!(decode_held_slot(&[3]), Some(3));
        assert_eq!(decode_held_slot(&[9]), None, "out of range");
    }

    #[test]
    fn stonecutter_data_and_button_click_use_varint_container_ids() {
        let mut payload = Vec::new();
        p::write_varint(&mut payload, 300);
        payload.extend_from_slice(&0i16.to_be_bytes());
        payload.extend_from_slice(&(-1i16).to_be_bytes());
        assert_eq!(decode_set_data(&payload), Some((300, 0, -1)));
        let mut trailing = payload.clone();
        trailing.push(0);
        assert_eq!(decode_set_data(&trailing), None, "trailing bytes are rejected");

        let mut inv = InventoryState::default();
        inv.open_window(300, 24, "Stonecutter".into());
        let window = inv.window.as_ref().unwrap();
        assert_eq!(window.container_slots(), 2);
        assert_eq!(window.slots.len(), 38);
        assert_eq!(window.selected_recipe, None);
        inv.apply_data(299, 0, 4);
        assert_eq!(inv.window.as_ref().unwrap().selected_recipe, None, "other container is ignored");
        inv.apply_data(300, 1, 4);
        assert_eq!(inv.window.as_ref().unwrap().selected_recipe, None, "non-stonecutter property is ignored");
        inv.apply_data(300, 0, -1);
        assert_eq!(inv.window.as_ref().unwrap().selected_recipe, Some(-1));

        assert_eq!(encode_button_click(300, 128), vec![0xac, 0x02, 0x80, 0x01]);

        let window = inv.window.as_ref().unwrap();
        let layout = WindowLayout::new(window, (1280, 720));
        let (_, next) = layout.recipe_buttons.unwrap();
        let center = |rect: Rect| (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        assert_eq!(stonecutter_recipe_button_target(window, &layout, center(next).0, center(next).1), Some(0));
        inv.apply_data(300, 0, 3);
        let window = inv.window.as_ref().unwrap();
        let layout = WindowLayout::new(window, (1280, 720));
        let (previous, next) = layout.recipe_buttons.unwrap();
        assert_eq!(stonecutter_recipe_button_target(window, &layout, center(previous).0, center(previous).1), Some(2));
        assert_eq!(stonecutter_recipe_button_target(window, &layout, center(next).0, center(next).1), Some(4));
        assert_eq!(stonecutter_recipe_button_target(window, &layout, 1.0, 1.0), None);
    }

    #[test]
    fn enchanting_menu_data_slots_and_offer_buttons_reach_the_client() {
        let mut inv = InventoryState::default();
        inv.open_window(310, ENCHANTMENT_MENU_TYPE, "Enchant".into());
        let window = inv.window.as_ref().unwrap();
        assert_eq!(window.container_slots(), 2, "item + lapis");
        assert_eq!(window.slots.len(), 38);
        assert_eq!(window.enchanting_data, [None; 10]);

        // `EnchantmentMenu` data slot order: costs 0..2, seed, clues, levels.
        for (property, value) in [(0i16, 7i16), (1, 15), (2, 30), (3, 1234),
                                  (4, 0), (5, 13), (6, -1), (7, 2), (8, 3), (9, -1)] {
            inv.apply_data(310, property, value);
        }
        let window = inv.window.as_ref().unwrap();
        assert_eq!(window.enchanting_data[0], Some(7));
        assert_eq!(window.enchanting_data[2], Some(30));
        assert_eq!(window.enchanting_data[3], Some(1234));
        assert_eq!(window.enchanting_data[9], Some(-1));

        let layout = WindowLayout::new(window, (1280, 720));
        let buttons = layout.enchant_buttons.expect("three offer rows");
        let center = |rect: Rect| (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        for (index, rect) in buttons.iter().enumerate() {
            let (x, y) = center(*rect);
            assert_eq!(enchantment_button_target(window, &layout, x, y), Some(index as u32));
        }
        assert_eq!(enchantment_button_target(window, &layout, 1.0, 1.0), None);

        // A stonecutter window never reports enchantment buttons.
        inv.open_window(311, 24, "Stonecutter".into());
        let window = inv.window.as_ref().unwrap();
        let layout = WindowLayout::new(window, (1280, 720));
        assert_eq!(enchantment_button_target(window, &layout, 400.0, 300.0), None);
    }

    #[test]
    fn decodes_open_screen_and_close() {
        // [container 1][menu type 2][TAG_String][len]["Chest"]
        let mut payload = vec![1, 2, 8, 0, 5];
        payload.extend_from_slice(b"Chest");
        let (cid, menu, title) = decode_open_screen(&payload).expect("decode");
        assert_eq!((cid, menu, title.as_str()), (1, 2, "Chest"));
        assert_eq!(decode_close(&[1]), Some(1));
        assert_eq!(decode_close(&[]), Some(0));
    }

    #[test]
    fn decodes_official_translatable_workbench_title_component() {
        // Native 26.3 ComponentSerialization.TRUSTED_STREAM_CODEC bytes for
        // Component.translatable("container.crafting"), preceded by an
        // illustrative [container=1, menuType=12] CB 56 header.
        let payload = hex::decode(
            "010c0a0800097472616e736c6174650012636f6e7461696e65722e6372616674696e6700",
        )
        .unwrap();
        assert_eq!(
            decode_open_screen(&payload),
            Some((1, 12, "Crafting".to_string()))
        );
    }

    #[test]
    fn rejects_malformed_or_trailing_open_screen_component_bytes() {
        let mut truncated = hex::decode(
            "010c0a0800097472616e736c6174650012636f6e7461696e65722e6372616674696e6700",
        )
        .unwrap();
        truncated.pop();
        assert_eq!(decode_open_screen(&truncated), None);

        let mut trailing = hex::decode(
            "010c0a0800097472616e736c6174650012636f6e7461696e65722e6372616674696e6700",
        )
        .unwrap();
        trailing.push(0);
        assert_eq!(decode_open_screen(&trailing), None);
    }

    #[test]
    fn window_lifecycle_and_player_half_mirroring() {
        let mut inv = InventoryState::default();
        inv.open_window(1, 2, "Chest".into());
        assert_eq!(inv.window.as_ref().unwrap().slots.len(), 63);
        assert_eq!(inv.window.as_ref().unwrap().container_slots(), 27);

        // Container 0 arriving later fills the window's player half: InventoryMenu
        // slot 36 (hotbar 0) is window slot 27 + 27 = 54 for a chest.
        let mut slots = vec![None; PLAYER_MENU_SLOTS];
        slots[36] = Some(stack(3, 4));
        slots[9] = Some(stack(5, 1));
        inv.apply_content(0, 4, slots, None);
        let w = inv.window.as_ref().unwrap();
        assert_eq!(w.slots[54], Some(stack(3, 4)), "hotbar 0");
        assert_eq!(w.slots[27], Some(stack(5, 1)), "main inventory 9");

        // A chest slot update only touches the window.
        inv.apply_slot(1, 5, 0, Some(stack(9, 2)));
        assert_eq!(inv.window.as_ref().unwrap().slots[0], Some(stack(9, 2)));
        assert_eq!(inv.hotbar(0), Some(stack(3, 4)));

        inv.close_window(1);
        assert!(inv.window.is_none());
        inv.close_window(7); // unknown id: nothing happens
        assert!(inv.window.is_none());
    }

    #[test]
    fn click_encoding_matches_the_servers_decoder_layout() {
        let bytes = encode_click(1, 7, 54, 0, INPUT_QUICK_MOVE, None);
        // [cid 1][state 7][short 54][button 0][input 1][changed 0][carried 0]
        assert_eq!(&bytes[..2], &[1, 7]);
        assert_eq!(&bytes[2..4], &54i16.to_be_bytes());
        assert_eq!(bytes[4], 0);
        assert_eq!(bytes[5], INPUT_QUICK_MOVE as u8);
        assert_eq!(&bytes[6..], &[0, 0]);

        let carried = encode_click(2, 1, 0, 0, INPUT_PICKUP, Some(stack(55, 16)));
        // present + raw item 55 + count 16 + two zero patch counts
        // [cid][state][short][button][input][changed 0][present 1][holder][count][0][0]
        assert_eq!(&carried[7..], &[1, 55, 16, 0, 0]);
        assert_eq!(encode_set_carried_item(3), vec![0, 3]);
        assert_eq!(encode_close(1), vec![1]);
    }

    #[test]
    fn window_layout_hit_tests_every_slot() {
        let mut inv = InventoryState::default();
        inv.open_window(1, 2, "Chest".into());
        let w = inv.window.as_ref().unwrap();
        let layout = WindowLayout::new(w, (1280, 720));
        assert_eq!(layout.slots.len(), 63);
        for (slot, rect) in &layout.slots {
            let cx = rect.x + rect.w / 2.0;
            let cy = rect.y + rect.h / 2.0;
            assert_eq!(layout.slot_at(cx, cy), Some(*slot), "slot {slot}");
        }
        // Outside the panel.
        assert_eq!(layout.slot_at(2.0, 2.0), None);
        // Native GUI scale 3 uses ceil(1280/3)=427 logical pixels, then
        // integer centering: left=(427-176)/2=125, rather than pixel center 640.
        assert_eq!(layout.panel, Rect { x: 375.0, y: 108.0, w: 528.0, h: 504.0 });
    }

    #[test]
    fn local_player_inventory_opens_from_and_tracks_authoritative_state() {
        let mut inv = InventoryState::default();
        inv.apply_content(0, 7, vec![Some(stack(3, 2)); PLAYER_MENU_SLOTS], Some(stack(4, 1)));
        inv.open_player_inventory();
        let window = inv.window.as_ref().unwrap();
        assert_eq!(window.container_id, 0);
        assert_eq!(window.state_id, 7);
        assert_eq!(window.carried, Some(stack(4, 1)));
        assert_eq!(window.slots.len(), PLAYER_MENU_SLOTS);
        assert_eq!(window.slots, inv.player);

        // Container-0 updates remain authoritative while the local view is open.
        inv.apply_slot(0, 8, 45, Some(stack(9, 1)));
        inv.apply_cursor(Some(stack(5, 3)));
        let window = inv.window.as_ref().unwrap();
        assert_eq!(window.state_id, 8);
        assert_eq!(window.slots[45], Some(stack(9, 1)));
        assert_eq!(window.carried, Some(stack(5, 3)));
        assert_eq!(inv.player[45], Some(stack(9, 1)));

        inv.close_window(0);
        inv.open_player_inventory();
        let window = inv.window.as_ref().unwrap();
        assert_eq!(window.state_id, 8);
        assert_eq!(window.slots[45], Some(stack(9, 1)));
        assert_eq!(window.carried, Some(stack(5, 3)));
    }

    #[test]
    fn local_player_inventory_layout_has_all_46_menu_slots() {
        let mut inv = InventoryState::default();
        inv.open_player_inventory();
        let window = inv.window.as_ref().unwrap();
        let layout = WindowLayout::new(window, (1280, 720));
        // The HUD draws through for_menu(menu_type, container_slots), not new().
        let hud_layout = WindowLayout::for_menu(
            window.menu_type,
            window.container_slots(),
            (1280, 720),
        );
        assert_eq!(window.slots.len(), PLAYER_MENU_SLOTS);
        assert_eq!(layout.slots.len(), PLAYER_MENU_SLOTS);
        assert_eq!(hud_layout, layout);
        for (slot, rect) in &layout.slots {
            let cx = rect.x + rect.w / 2.0;
            let cy = rect.y + rect.h / 2.0;
            assert_eq!(layout.slot_at(cx, cy), Some(*slot), "slot {slot}");
        }
    }

    #[test]
    fn hopper_windows_lay_out_five_container_slots() {
        let mut inv = InventoryState::default();
        inv.open_window(2, 16, "Item Hopper".into());
        let w = inv.window.as_ref().unwrap();
        assert_eq!(w.container_slots(), 5);
        assert_eq!(w.slots.len(), 41);
        let layout = WindowLayout::new(w, (1280, 720));
        assert_eq!(layout.slots.len(), 41);
        assert_eq!(layout.slots[5].0, 5, "first player slot follows the container");
    }

    #[test]
    fn menu_type_slot_counts_match_26_3_registry_menus() {
        for (menu_type, expected) in [(0, 9), (1, 18), (2, 27), (5, 54), (6, 9), (7, 9), (12, 10), (14, 3), (16, 5), (19, 3)] {
            let mut inv = InventoryState::default();
            inv.open_window(1, menu_type, "menu".into());
            let window = inv.window.as_ref().unwrap();
            assert_eq!(window.container_slots(), expected, "menu type {menu_type}");
            assert_eq!(window.slots.len(), expected + 36, "menu type {menu_type}");
        }
    }

    #[test]
    fn number_key_swap_buttons_address_only_the_nine_hotbar_slots() {
        for slot in 0..9 {
            assert_eq!(container_hotbar_swap_button(slot), Some(slot as i8));
        }
        assert_eq!(container_hotbar_swap_button(9), None);
        assert_eq!(container_hotbar_swap_button(usize::MAX), None);
    }

    #[test]
    fn container_actions_encode_vanilla_input_and_button_values() {
        assert_eq!(container_action_packet(ContainerAction::Pickup { right_button: false }, false), Some((INPUT_PICKUP, 0)));
        assert_eq!(container_action_packet(ContainerAction::Pickup { right_button: true }, false), Some((INPUT_PICKUP, 1)));
        assert_eq!(container_action_packet(ContainerAction::QuickMove, false), Some((INPUT_QUICK_MOVE, 0)));
        assert_eq!(container_action_packet(ContainerAction::PickupAll { reverse: false }, false), Some((INPUT_PICKUP_ALL, 0)));
        assert_eq!(container_action_packet(ContainerAction::PickupAll { reverse: true }, false), Some((INPUT_PICKUP_ALL, 1)));
        assert_eq!(container_action_packet(ContainerAction::Throw { all: false }, false), Some((INPUT_THROW, 0)));
        assert_eq!(container_action_packet(ContainerAction::Throw { all: true }, false), Some((INPUT_THROW, 1)));
        assert_eq!(container_action_packet(ContainerAction::Swap { hotbar_slot: 8 }, false), Some((INPUT_SWAP, 8)));
        assert_eq!(container_action_packet(ContainerAction::Swap { hotbar_slot: 9 }, false), None);
    }

    #[test]
    fn quick_craft_masks_and_creative_gates_match_official_menu() {
        let packet = |header, distribution, creative| {
            container_action_packet(ContainerAction::QuickCraft { header, distribution }, creative)
        };
        assert_eq!(packet(0, 0, false), Some((INPUT_QUICK_CRAFT, 0)));
        assert_eq!(packet(1, 0, false), Some((INPUT_QUICK_CRAFT, 1)));
        assert_eq!(packet(2, 0, false), Some((INPUT_QUICK_CRAFT, 2)));
        assert_eq!(packet(0, 1, false), Some((INPUT_QUICK_CRAFT, 4)));
        assert_eq!(packet(2, 1, false), Some((INPUT_QUICK_CRAFT, 6)));
        assert_eq!(packet(0, 2, false), None, "creative drag is unavailable in survival");
        assert_eq!(packet(2, 2, true), Some((INPUT_QUICK_CRAFT, 10)));
        assert_eq!(packet(3, 0, false), None, "header 3 is reserved");
        assert_eq!(packet(0, 3, true), None, "distribution 3 is reserved");
    }

    #[test]
    fn clone_requires_creative_mode_and_uses_button_two() {
        assert_eq!(container_action_packet(ContainerAction::Clone, false), None);
        assert_eq!(container_action_packet(ContainerAction::Clone, true), Some((INPUT_CLONE, 2)));
    }

    #[test]
    fn pickup_all_requires_double_click_carried_stack_and_empty_target() {
        assert!(is_pickup_all_candidate(true, true, true));
        assert!(!is_pickup_all_candidate(false, true, true));
        assert!(!is_pickup_all_candidate(true, false, true));
        assert!(!is_pickup_all_candidate(true, true, false));
    }

    #[test]
    fn crafting_and_furnace_use_vanilla_slot_geometry_and_indices() {
        let crafting = WindowLayout::for_menu(12, 10, (1280, 720));
        assert_eq!(crafting.slots.len(), 46);
        assert_eq!((crafting.panel.w, crafting.panel.h), (176.0 * 3.0, 166.0 * 3.0));
        assert!((crafting.panel.x + crafting.panel.w / 2.0 - 639.0).abs() < 0.01);
        assert!((crafting.panel.y + crafting.panel.h / 2.0 - 360.0).abs() < 0.01);
        let at = |layout: &WindowLayout, slot| layout.slots.iter().find(|(s, _)| *s == slot).unwrap().1;
        let result = at(&crafting, 0);
        let input00 = at(&crafting, 1);
        let input10 = at(&crafting, 2);
        let input01 = at(&crafting, 4);
        let scale = 3.0;
        assert!((result.x + scale - crafting.panel.x - 124.0 * scale).abs() < 0.01);
        assert!((input00.x + scale - crafting.panel.x - 30.0 * scale).abs() < 0.01);
        assert!((input00.y + scale - crafting.panel.y - 17.0 * scale).abs() < 0.01);
        assert!((result.x - input00.x - (94.0 * scale)).abs() < 0.01);
        assert!((input10.x - input00.x - 18.0 * scale).abs() < 0.01);
        assert!((input01.y - input00.y - 18.0 * scale).abs() < 0.01);
        assert_eq!(input00.w, 18.0 * scale);

        let furnace = WindowLayout::for_menu(14, 3, (1280, 720));
        let input = at(&furnace, 0);
        let fuel = at(&furnace, 1);
        let output = at(&furnace, 2);
        assert!((input.x + scale - furnace.panel.x - 56.0 * scale).abs() < 0.01);
        assert!((input.y + scale - furnace.panel.y - 17.0 * scale).abs() < 0.01);
        assert!((fuel.y - input.y - 36.0 * scale).abs() < 0.01);
        assert!((output.x - input.x - (60.0 * scale)).abs() < 0.01);
        assert_eq!(output.w, 18.0 * scale);

        let at_1024 = WindowLayout::for_menu(14, 3, (1024, 768));
        assert_eq!(at_1024.slots[0].1.w, 54.0, "native effective GUI scale is 3");
        assert_eq!((at_1024.panel.x, at_1024.panel.y), (249.0, 135.0));
    }

    #[test]
    fn generic_container_layout_matches_native_rows_scale_and_hitboxes() {
        for rows in 1..=6u32 {
            let menu_type = rows - 1;
            let container = rows as usize * 9;
            assert!(WindowLayout::is_native_generic_menu(menu_type, container));
            let layout = WindowLayout::for_menu(menu_type, container, (1024, 768));
            assert_eq!(
                layout.panel,
                Rect {
                    x: 249.0,
                    y: ((256 - (114 + 18 * rows)) / 2 * 3) as f32,
                    w: 528.0,
                    h: (114 + 18 * rows) as f32 * 3.0,
                }
            );
            assert_eq!(layout.slots.len(), container + 36);
            let scale = 3.0;
            let first = layout.slots.iter().find(|(slot, _)| *slot == 0).unwrap().1;
            assert_eq!(
                (first.x + scale, first.y + scale),
                (layout.panel.x + 8.0 * scale, layout.panel.y + 18.0 * scale)
            );
            assert_eq!((first.w, first.h), (18.0 * scale, 18.0 * scale));
            assert_eq!(layout.slot_at(first.x, first.y), Some(0));
            assert_eq!(layout.slot_at(first.x + first.w, first.y), Some(1));
            let last = layout.slots.iter().find(|(slot, _)| *slot == 8).unwrap().1;
            assert_eq!(layout.slot_at(last.x + last.w, last.y), None);

            let main = layout.slots.iter().find(|(slot, _)| *slot == container as i16).unwrap().1;
            let expected_main_y = layout.panel.y + (18 * rows + 31) as f32 * scale;
            assert_eq!(main.y + scale, expected_main_y);
            let hotbar = layout.slots.iter().find(|(slot, _)| *slot == (container + 27) as i16).unwrap().1;
            assert_eq!(hotbar.y + scale, layout.panel.y + (18 * rows + 89) as f32 * scale);
        }

        assert!(!WindowLayout::is_native_generic_menu(0, 0));
        assert!(!WindowLayout::is_native_generic_menu(6, 63));
        assert!(!WindowLayout::is_native_generic_menu(2, 26));
        let undersized = WindowLayout::for_menu(0, 9, (100, 100));
        assert_eq!((undersized.panel.x, undersized.panel.y), (-38.0, -16.0));
    }

    #[test]
    fn vanilla_menu_layouts_hit_test_every_server_slot() {
        for screen in [(1280, 720), (854, 480)] {
            for (menu_type, container) in [(2, 27), (10, 3), (12, 10), (14, 3), (16, 5), (19, 3), (22, 3), (24, 2)] {
                let layout = WindowLayout::for_menu(menu_type, container, screen);
                assert_eq!(layout.slots.len(), container + 36, "menu type {menu_type}");
                for (slot, rect) in &layout.slots {
                    assert_eq!(layout.slot_at(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), Some(*slot), "menu {menu_type}, slot {slot}");
                }
                if menu_type == 24 {
                    let (previous, next) = layout.recipe_buttons.expect("stonecutter recipe controls");
                    assert!(layout.panel.contains(previous.x, previous.y));
                    assert!(layout.panel.contains(next.x, next.y));
                    assert!(!previous.contains(next.x + next.w / 2.0, next.y + next.h / 2.0));
                } else {
                    assert_eq!(layout.recipe_buttons, None, "menu type {menu_type}");
                }
                assert_eq!(layout.slot_at(2.0, 2.0), None);
            }
            let player = WindowLayout::player_inventory(screen);
            assert_eq!(player.slots.len(), PLAYER_MENU_SLOTS);
            for (slot, rect) in &player.slots {
                assert_eq!(player.slot_at(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), Some(*slot), "player slot {slot}");
            }
        }
    }

    #[test]
    fn item_colours_are_stable_and_distinct() {
        let a = stack(55, 1).color();
        let b = stack(55, 2).color();
        assert_eq!(a, b, "colour depends on the item id only");
        let c = stack(3, 1).color();
        assert_ne!(a, c);
        for c in [a, c] {
            assert!(c[0] <= 1.0 && c[1] <= 1.0 && c[2] <= 1.0 && c[3] > 0.0);
        }
    }
}

#[cfg(test)]
mod e255_native_bar_tests {
    use super::*;
    #[test]
    fn e255_client_effective_damage_matches_native_bar_visibility() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../tests/data/native_damage_bars_26_3.json")).unwrap();
        let mut mismatches=Vec::new();
        let mut results=Vec::new();
        for row in fixture["items"].as_array().unwrap() {
            let text=row["patch"].as_str().unwrap();
            let bytes:Vec<u8>=(0..text.len()).step_by(2).map(|i|u8::from_str_radix(&text[i..i+2],16).unwrap()).collect();
            let mut cursor=component_core::Cursor::new(&bytes,0);
            let patch=cursor.patch().unwrap();assert_eq!(cursor.remaining(),0);
            let stack=Stack{item:row["item"].as_u64().unwrap()as u32,count:row["count"].as_u64().unwrap()as u32,damage:row["raw_damage"].as_u64().unwrap()as u32,patch:std::sync::Arc::new(patch)};
            let bar=stack.durability_bar();
            let expected_visible=row["visible"].as_bool().unwrap();
            let mut matched=stack.max_damage()==row["max_damage"].as_u64().unwrap()as u32
                && stack.damage_value()==row["damage"].as_u64().unwrap()as u32
                && stack.is_damageable()==row["damageable"].as_bool().unwrap()
                && bar.is_some()==expected_visible;
            if let Some(value)=bar {
                matched &= Some(value.width as u64)==row["width"].as_u64() && Some(value.color_rgb as u64)==row["color_rgb"].as_u64();
            }
            if !matched { mismatches.push(row["name"].as_str().unwrap().to_string()); }
            results.push(serde_json::json!({"name":row["name"],"max_damage":stack.max_damage(),"damage":stack.damage_value(),"damageable":stack.is_damageable(),"visible":bar.is_some(),"width":bar.map(|value|value.width),"color_rgb":bar.map(|value|value.color_rgb),"matched":matched}));
        }
        assert_eq!(results.len(),80);
        if let Some(path)=std::env::var_os("MC_E255_CLIENT_BAR_RESULTS") { std::fs::write(path,serde_json::to_vec_pretty(&results).unwrap()).unwrap(); }
        assert!(mismatches.is_empty(),"Native bar property mismatch: {mismatches:?}");
    }
}

#[cfg(test)]
mod furnace_data_tests {
    use super::*;

    fn set_data_payload(container_id: u32, property: i16, value: i16) -> Vec<u8> {
        let mut payload = Vec::new();
        p::write_varint(&mut payload, container_id);
        payload.extend_from_slice(&property.to_be_bytes());
        payload.extend_from_slice(&value.to_be_bytes());
        payload
    }

    #[test]
    fn set_data_decoder_is_bounded_and_requires_exact_packet_body() {
        let payload = set_data_payload(300, 3, 200);
        assert_eq!(decode_set_data(&payload), Some((300, 3, 200)));
        assert_eq!(decode_set_data(&payload[..payload.len() - 1]), None, "truncated value");
        let mut trailing = payload.clone();
        trailing.push(0);
        assert_eq!(decode_set_data(&trailing), None, "trailing bytes");
        assert_eq!(decode_set_data(&[0x80]), None, "truncated container VarInt");
        assert_eq!(decode_set_data(&[0x80, 0x80, 0x80, 0x80, 0x10, 0, 0, 0, 0]), None,
            "overflowing container VarInt");
        assert_eq!(decode_set_data(&[0x80, 0x80, 0x80, 0x80, 0x80, 0, 0, 0, 0]), None,
            "container VarInt longer than five bytes");
    }

    #[test]
    fn abstract_furnace_properties_are_scoped_by_container_menu_and_index() {
        for menu_type in FURNACE_MENU_TYPES {
            let mut inv = InventoryState::default();
            inv.open_window(300, menu_type, "Furnace family".into());
            let window = inv.window.as_ref().unwrap();
            assert!(window.is_furnace_menu());
            assert_eq!(window.container_slots(), 3);
            assert_eq!(window.slots.len(), 39);
            assert_eq!(window.furnace_data, [None; 4]);

            let mut expected = [None; 4];
            for property in 0..4i16 {
                inv.apply_data(299, property, 99);
                assert_eq!(inv.window.as_ref().unwrap().furnace_data, expected, "wrong container preserves every prior property");
                inv.apply_data(300, property, 20 + property);
                expected[property as usize] = Some(20 + property);
                assert_eq!(inv.window.as_ref().unwrap().furnace_data, expected);
            }
            let before = inv.window.as_ref().unwrap().furnace_data;
            inv.apply_data(300, -1, 9);
            inv.apply_data(300, 4, 9);
            assert_eq!(inv.window.as_ref().unwrap().furnace_data, before, "out-of-range property");

            let layout = WindowLayout::new(inv.window.as_ref().unwrap(), (1024, 768));
            assert_eq!(layout.slots.len(), 39);
            assert_eq!(layout.slots[0].0, 0);
            assert_eq!(layout.slots[1].0, 1);
            assert_eq!(layout.slots[2].0, 2);

            inv.open_window(300, menu_type, "Reopened".into());
            assert_eq!(inv.window.as_ref().unwrap().furnace_data, [None; 4], "new window starts clean");
        }
    }

    #[test]
    fn non_furnace_menu_ids_do_not_accept_furnace_data() {
        for menu_type in [2, 8, 23, 24] {
            let mut inv = InventoryState::default();
            inv.open_window(7, menu_type, "Other".into());
            inv.apply_data(7, 0, 12);
            let window = inv.window.as_ref().unwrap();
            assert!(!window.is_furnace_menu());
            assert_eq!(window.furnace_data, [None; 4]);
            assert_eq!(window.selected_recipe, if menu_type == 24 { Some(12) } else { None });
        }
    }
}
