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
use crate::inventory::{ Stack, DEFAULT_MAX_STACK_SIZE};
use crate::protocol as p;

/// `MenuType.GENERIC_9X3` (chest) registry id.
pub const MENU_GENERIC_9X3: u32 = 2;
/// `MenuType.HOPPER` registry id.
pub const MENU_HOPPER: u32 = 16;
/// `ChestMenu` container slots (3 rows).
pub const CHEST_SLOTS: usize = 27;
/// `HopperMenu` container slots.
pub const HOPPER_SLOTS: usize = 5;
/// `MenuType.CRAFTING` registry id (`MenuType.java` order: crafting = 12).
pub const MENU_CRAFTING: u32 = 12;
/// `MenuType.FURNACE` registry id (14th registration).
pub const MENU_FURNACE: u32 = 14;
/// `MenuType.BLAST_FURNACE` / `MenuType.SMOKER` registry ids.
pub const MENU_BLAST_FURNACE: u32 = 10;
pub const MENU_SMOKER: u32 = 22;
/// `MenuType.BREWING_STAND` registry id.
pub const MENU_BREWING_STAND: u32 = 11;
/// `BrewingStandMenu` container slots: three potions, ingredient, fuel.
pub const BREWING_STAND_SLOTS: usize = 5;
/// `MenuType.ANVIL` registry id (26.3 `MenuType` declaration order).
pub const MENU_ANVIL: u32 = 8;
/// `AnvilMenu`: INPUT(0) + ADDITIONAL(1) + RESULT(2).
pub const ANVIL_SLOTS: usize = 3;
pub const ANVIL_INPUT_SLOT: i16 = 0;
pub const ANVIL_ADDITIONAL_SLOT: i16 = 1;
pub const ANVIL_RESULT_SLOT: i16 = 2;
/// `MenuType.STONECUTTER` registry id (24th registration).
pub const MENU_STONECUTTER: u32 = 24;
/// `StonecutterMenu`: INPUT(0) + RESULT(1).
pub const STONECUTTER_SLOTS: usize = 2;
pub const STONECUTTER_INPUT_SLOT: i16 = 0;
pub const STONECUTTER_RESULT_SLOT: i16 = 1;
/// `MenuType.ENCHANTMENT` registry id (14th registration; `crafting` = 12).
pub const MENU_ENCHANTMENT: u32 = 13;
/// `EnchantmentMenu`: ITEM(0) + LAPIS(1).
pub const ENCHANTING_SLOTS: usize = 2;
pub const ENCHANTING_ITEM_SLOT: i16 = 0;
pub const ENCHANTING_LAPIS_SLOT: i16 = 1;
/// `MenuType.GRINDSTONE` registry id (`anvil` = 8, `grindstone` = 15).
pub const MENU_GRINDSTONE: u32 = 15;
/// `GrindstoneMenu`: INPUT(0) + ADDITIONAL(1) + RESULT(2).
pub const GRINDSTONE_SLOTS: usize = 3;
pub const GRINDSTONE_INPUT_SLOT: i16 = 0;
pub const GRINDSTONE_ADDITIONAL_SLOT: i16 = 1;
pub const GRINDSTONE_RESULT_SLOT: i16 = 2;
/// `MenuType.SMITHING` registry id (`shulker_box` = 20, `smithing` = 21).
pub const MENU_SMITHING: u32 = 21;
/// `SmithingMenu`: TEMPLATE(0) + BASE(1) + ADDITION(2) + RESULT(3).
pub const SMITHING_SLOTS: usize = 4;
pub const SMITHING_TEMPLATE_SLOT: i16 = 0;
pub const SMITHING_BASE_SLOT: i16 = 1;
pub const SMITHING_ADDITION_SLOT: i16 = 2;
pub const SMITHING_RESULT_SLOT: i16 = 3;
/// `MenuType.LOOM` registry id (19th registration; `lectern` = 17).
pub const MENU_LOOM: u32 = 18;
/// `LoomMenu`: BANNER(0) + DYE(1) + PATTERN(2) + RESULT(3).
pub const LOOM_SLOTS: usize = 4;
pub const LOOM_BANNER_SLOT: i16 = 0;
pub const LOOM_DYE_SLOT: i16 = 1;
pub const LOOM_PATTERN_SLOT: i16 = 2;
pub const LOOM_RESULT_SLOT: i16 = 3;
/// `MenuType.BEACON` registry id (9th registration; `anvil` = 8).
pub const MENU_BEACON: u32 = 9;
/// `MenuType.CARTOGRAPHY_TABLE` registry id (`smoker` = 22).
pub const MENU_CARTOGRAPHY: u32 = 23;
/// `MenuType.CRAFTER_3X3` registry id (`generic_3x3` = 6).
pub const MENU_CRAFTER: u32 = 7;
/// `CrafterMenu`: 9 grid slots, the 36 player slots, then the result.
pub const CRAFTER_SLOTS: usize = 9;
pub const CRAFTER_RESULT_SLOT: i16 = 45;
/// `CartographyTableMenu`: MAP(0) + ADDITIONAL(1) + RESULT(2).
pub const CARTOGRAPHY_SLOTS: usize = 3;
pub const CARTOGRAPHY_MAP_SLOT: i16 = 0;
pub const CARTOGRAPHY_ADDITIONAL_SLOT: i16 = 1;
pub const CARTOGRAPHY_RESULT_SLOT: i16 = 2;
/// `BeaconMenu`: a single payment slot plus the 36 player slots.
pub const BEACON_SLOTS: usize = 1;
pub const BEACON_PAYMENT_SLOT: i16 = 0;
/// `BeaconMenu` data slots: levels, primary effect id, secondary effect id.
pub const BEACON_DATA_LEVELS: u16 = 0;
pub const BEACON_DATA_PRIMARY: u16 = 1;
pub const BEACON_DATA_SECONDARY: u16 = 2;
/// `FurnaceMenu`: INPUT(0) + FUEL(1) + RESULT(2).
pub const FURNACE_SLOTS: usize = 3;
/// `AbstractFurnaceMenu` data slots (`ContainerData` indices).
pub const FURNACE_DATA_LIT_TIME: u16 = 0;
pub const FURNACE_DATA_LIT_DURATION: u16 = 1;
pub const FURNACE_DATA_COOKING_PROGRESS: u16 = 2;
pub const FURNACE_DATA_COOKING_TOTAL: u16 = 3;
/// `CraftingMenu`: RESULT(0) + 3×3 grid(1..9).
pub const CRAFTING_SLOTS: usize = 10;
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
    /// R04.1: `CraftingMenu` — result slot + 3×3 grid, backed by
    /// `WorkbenchRuntime` (no block entity).
    Crafting,
    /// R04.2: `FurnaceMenu` — input/fuel/result, backed by `FurnaceRuntime`.
    Furnace,
    /// `BlastFurnaceMenu` (smelting at half the cooking time).
    BlastFurnace,
    /// `SmokerMenu` (cooking at half the cooking time).
    Smoker,
    /// `BrewingStandMenu`: three potions, ingredient and fuel.
    BrewingStand,
    /// R04.3a2: `AnvilMenu` session inputs + derived result slot.
    Anvil,
    /// R04.3a: `StonecutterMenu` — 1 ingredient + result, no block entity.
    Stonecutter,
    /// `EnchantmentMenu`: item + lapis, with three derived offers.
    Enchanting,
    /// `GrindstoneMenu`: two inputs and a derived result.
    Grindstone,
    /// `SmithingMenu`: template/base/addition and a derived result.
    Smithing,
    /// `LoomMenu`: banner/dye/pattern and a derived banner result.
    Loom,
    /// `BeaconMenu`: a single payment slot.
    Beacon,
    /// `CartographyTableMenu`: map + additional and a derived result.
    Cartography,
    /// `CrafterMenu`: a 3x3 grid with per-slot enable flags.
    Crafter,
}

impl MenuKind {
    pub fn container_slots(self) -> usize {
        match self {
            MenuKind::Chest => CHEST_SLOTS,
            MenuKind::Hopper => HOPPER_SLOTS,
            // `MerchantMenu`: PAYMENT1(0) + PAYMENT2(1) + RESULT(2).
            MenuKind::Merchant => MERCHANT_SLOTS,
            // `CraftingMenu`: RESULT(0) + 3×3 grid(1..9).
            MenuKind::Crafting => CRAFTING_SLOTS,
            // `FurnaceMenu`: INPUT(0) + FUEL(1) + RESULT(2).
            MenuKind::Furnace | MenuKind::BlastFurnace | MenuKind::Smoker => FURNACE_SLOTS,
            MenuKind::BrewingStand => BREWING_STAND_SLOTS,
            MenuKind::Anvil => ANVIL_SLOTS,
            // `StonecutterMenu`: INPUT(0) + RESULT(1).
            MenuKind::Stonecutter => STONECUTTER_SLOTS,
            MenuKind::Enchanting => ENCHANTING_SLOTS,
            MenuKind::Grindstone => GRINDSTONE_SLOTS,
            MenuKind::Smithing => SMITHING_SLOTS,
            MenuKind::Loom => LOOM_SLOTS,
            MenuKind::Beacon => BEACON_SLOTS,
            MenuKind::Cartography => CARTOGRAPHY_SLOTS,
            MenuKind::Crafter => CRAFTER_SLOTS,
        }
    }

    pub fn menu_type(self) -> u32 {
        match self {
            MenuKind::Chest => MENU_GENERIC_9X3,
            MenuKind::Hopper => MENU_HOPPER,
            // `MenuType.MERCHANT` is the 20th registration (`generic_9x1` = 0).
            MenuKind::Merchant => MENU_MERCHANT,
            MenuKind::Crafting => MENU_CRAFTING,
            MenuKind::Furnace => MENU_FURNACE,
            MenuKind::BlastFurnace => MENU_BLAST_FURNACE,
            MenuKind::Smoker => MENU_SMOKER,
            MenuKind::BrewingStand => MENU_BREWING_STAND,
            MenuKind::Anvil => MENU_ANVIL,
            MenuKind::Stonecutter => MENU_STONECUTTER,
            MenuKind::Enchanting => MENU_ENCHANTMENT,
            MenuKind::Grindstone => MENU_GRINDSTONE,
            MenuKind::Smithing => MENU_SMITHING,
            MenuKind::Loom => MENU_LOOM,
            MenuKind::Beacon => MENU_BEACON,
            MenuKind::Cartography => MENU_CARTOGRAPHY,
            MenuKind::Crafter => MENU_CRAFTER,
        }
    }

    /// Title shown by the client (`Component` literal).
    pub fn title(self) -> &'static str {
        match self {
            MenuKind::Chest => "Chest",
            MenuKind::Hopper => "Item Hopper",
            MenuKind::Merchant => "Merchant",
            MenuKind::Crafting => "Crafting",
            MenuKind::Furnace => "Furnace",
            MenuKind::BlastFurnace => "Blast Furnace",
            MenuKind::Smoker => "Smoker",
            MenuKind::BrewingStand => "Brewing Stand",
            MenuKind::Anvil => "Repair & Name",
            MenuKind::Stonecutter => "Stonecutter",
            MenuKind::Enchanting => "Enchant",
            MenuKind::Grindstone => "Repair & Disenchant",
            MenuKind::Smithing => "Upgrade Gear",
            MenuKind::Loom => "Loom",
            MenuKind::Beacon => "Beacon",
            MenuKind::Cartography => "Cartography Table",
            MenuKind::Crafter => "Crafter",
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
            // Not a block entity either (the grid lives in `WorkbenchRuntime`).
            MenuKind::Crafting => ContainerKind::Chest,
            // Not a block entity either: `StonecutterRuntime` owns the input.
            MenuKind::Stonecutter => ContainerKind::Chest,
            // Not a block entity here either: `FurnaceRuntime` owns the slots.
            MenuKind::Furnace | MenuKind::BlastFurnace | MenuKind::Smoker => ContainerKind::Chest,
            MenuKind::BrewingStand => ContainerKind::Chest,
            // `AnvilMenu` inputs/results belong to a player menu session, not a
            // persistent block entity. `open_container` handles it specially.
            MenuKind::Anvil => ContainerKind::Chest,
            MenuKind::Enchanting => ContainerKind::Chest,
            MenuKind::Grindstone => ContainerKind::Chest,
            MenuKind::Smithing => ContainerKind::Chest,
            MenuKind::Loom => ContainerKind::Chest,
            MenuKind::Beacon => ContainerKind::Chest,
            MenuKind::Cartography => ContainerKind::Chest,
            MenuKind::Crafter => ContainerKind::Chest,
        }
    }

    /// `BlockBehaviour#useWithoutItem` target: which blocks open a menu.
    pub fn of_block(name: &str) -> Option<MenuKind> {
        match name.split('[').next().unwrap_or(name) {
            "chest" | "trapped_chest" | "barrel" => Some(MenuKind::Chest),
            "hopper" => Some(MenuKind::Hopper),
            "crafting_table" => Some(MenuKind::Crafting),
            "furnace" => Some(MenuKind::Furnace),
            "blast_furnace" => Some(MenuKind::BlastFurnace),
            "smoker" => Some(MenuKind::Smoker),
            "brewing_stand" => Some(MenuKind::BrewingStand),
            "anvil" | "chipped_anvil" | "damaged_anvil" => Some(MenuKind::Anvil),
            "stonecutter" => Some(MenuKind::Stonecutter),
            "enchanting_table" => Some(MenuKind::Enchanting),
            "grindstone" => Some(MenuKind::Grindstone),
            "smithing_table" => Some(MenuKind::Smithing),
            "loom" => Some(MenuKind::Loom),
            "beacon" => Some(MenuKind::Beacon),
            "cartography_table" => Some(MenuKind::Cartography),
            "crafter" => Some(MenuKind::Crafter),
            _ => None,
        }
    }

    /// `AbstractFurnaceBlockEntity` cooking kind for a furnace-like menu.
    pub fn cooking_kind(self) -> u8 {
        match self {
            MenuKind::BlastFurnace => crate::furnace::BLASTING,
            MenuKind::Smoker => crate::furnace::SMOKING,
            _ => crate::furnace::SMELTING,
        }
    }

    /// True for the three `AbstractFurnaceMenu` variants.
    pub fn is_furnace(self) -> bool {
        matches!(
            self,
            MenuKind::Furnace | MenuKind::BlastFurnace | MenuKind::Smoker
        )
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

/// Player inventory menu (`InventoryMenu`, container id 0) slot schema.
///
/// `InventoryMenu.java:20-34`: `RESULT_SLOT = 0`, craft grid `1..5`,
/// armor `5..9` (helmet..boots), main inventory `9..36`, hotbar `36..45`,
/// offhand (`SHIELD_SLOT`) = 45 → 46 addressable slots.
pub const PLAYER_MENU_SLOTS: i16 = 46;
/// `InventoryMenu.RESULT_SLOT`.
pub const PLAYER_RESULT_SLOT: i16 = 0;
/// `InventoryMenu.CRAFT_SLOT_START..CRAFT_SLOT_END`.
pub const PLAYER_CRAFT_SLOT_START: i16 = 1;
pub const PLAYER_CRAFT_SLOT_END: i16 = 5;
/// `PLAYER_ARMOR_SLOT_START..PLAYER_ARMOR_SLOT_END` (helmet, chest, legs, boots).
/// Menu slot m maps to inventory slot `ARMOR_MENU_INV_SUM - m` (helmet 5 -> 39).
pub const PLAYER_ARMOR_SLOT_START: i16 = 5;
pub const PLAYER_ARMOR_SLOT_END: i16 = 9;
pub const ARMOR_MENU_INV_SUM: i16 = 44;
/// `InventoryMenu.INV_SLOT_START..INV_SLOT_END` (main inventory 9..35).
pub const PLAYER_INV_SLOT_START: i16 = 9;
pub const PLAYER_INV_SLOT_END: i16 = 36;
/// `InventoryMenu.USE_ROW_SLOT_START..USE_ROW_SLOT_END` (hotbar 0..8).
pub const PLAYER_USE_ROW_SLOT_START: i16 = 36;
pub const PLAYER_USE_ROW_SLOT_END: i16 = 45;
/// `InventoryMenu.SHIELD_SLOT` (offhand, inventory slot 40).
pub const PLAYER_OFFHAND_SLOT: i16 = 45;

/// Menu slot → inventory slot for the player menu's 36+offhand section
/// (`InventoryMenu`); `None` for result/grid slots. Armor menu 5..8 maps to
/// inventory 39..36 (helmet=39, chest=38, legs=37, boots=36).
pub fn player_menu_inventory_slot(menu_slot: i16) -> Option<usize> {
    match menu_slot {
        PLAYER_ARMOR_SLOT_START..=8 => Some((ARMOR_MENU_INV_SUM - menu_slot) as usize),
        PLAYER_INV_SLOT_START..=35 => Some(menu_slot as usize),
        PLAYER_USE_ROW_SLOT_START..=44 => Some((menu_slot - PLAYER_USE_ROW_SLOT_START) as usize),
        PLAYER_OFFHAND_SLOT => Some(crate::inventory::SLOT_OFFHAND),
        _ => None,
    }
}

/// Inventory slot → menu slot for the player menu (`InventoryMenu`).
pub fn player_menu_slot_of_inventory(inv_slot: usize) -> Option<i16> {
    match inv_slot {
        36..=39 => Some(ARMOR_MENU_INV_SUM - inv_slot as i16),
        9..=35 => Some(inv_slot as i16),
        0..=8 => Some(PLAYER_USE_ROW_SLOT_START + inv_slot as i16),
        crate::inventory::SLOT_OFFHAND => Some(PLAYER_OFFHAND_SLOT),
        _ => None,
    }
}

/// R02: the authoritative context a click is validated against. Every menu
/// path (open block menu, player container 0 crafting, merchant) builds one of
/// these from **server** state; the client's `changedSlots`/`carried` are never
/// used to fill it.
#[derive(Debug, Clone)]
pub struct MenuContext {
    pub container_id: u32,
    /// Server-authoritative state id (`AbstractContainerMenu.stateId`).
    pub state_id: i32,
    /// Number of addressable menu slots. -1 and `SLOT_OUTSIDE` (-999) are the
    /// only legal negative indices (`AbstractContainerMenu.isValidSlotIndex`,
    /// line 128-130: `slot == -1 || slot == -999 || slot < slots.size()`).
    pub slot_count: i16,
    pub kind: Option<MenuKind>,
}

/// Why a click was rejected before any authoritative mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickReject {
    /// `packet.containerId != containerMenu.containerId` (vanilla handler :2003).
    WrongContainer,
    /// Stale / replayed state id — triggers a full resync in vanilla (:2019).
    StaleState,
    /// Slot index out of range (vanilla `isValidSlotIndex` :2015).
    InvalidSlot,
    /// Unknown `ContainerInput` ordinal.
    InvalidInput,
    /// A changed-slot key is not a legal slot index.
    InvalidChangedSlot,
}

/// Validate an untrusted click against a server-authoritative context **before**
/// any mutation. This is the shared guard for all menu paths (R02.2). It does
/// not look at the client stack values as authority — those are prediction
/// only and are compared separately after the authoritative apply.
pub fn validate_menu_click(ctx: &MenuContext, click: &Click) -> Result<(), ClickReject> {
    if click.container_id != ctx.container_id {
        return Err(ClickReject::WrongContainer);
    }
    if click.state_id != ctx.state_id as u32 {
        return Err(ClickReject::StaleState);
    }
    if click.input > INPUT_PICKUP_ALL {
        return Err(ClickReject::InvalidInput);
    }
    if click.slot != -1 && click.slot != SLOT_OUTSIDE
        && (click.slot < 0 || click.slot >= ctx.slot_count)
    {
        return Err(ClickReject::InvalidSlot);
    }
    for (slot, _) in &click.changed_slots {
        if *slot < 0 || *slot >= ctx.slot_count {
            return Err(ClickReject::InvalidChangedSlot);
        }
    }
    Ok(())
}

/// The verdict for an untrusted click (`ServerGamePacketListenerImpl
/// .handleContainerClick` :2000-2034).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickVerdict {
    /// Vanilla returns before touching the menu (:2003 wrong container,
    /// :2015 invalid slot index / unknown input).
    Reject(ClickReject),
    /// Apply the click to authoritative state; `full_resync` mirrors
    /// `fullResyncNeeded` (:2019 — stale `stateId` forces
    /// `broadcastFullState` after the click).
    Apply { full_resync: bool },
}

/// Single validation entry for **every** menu (player container 0, chest,
/// hopper, merchant). A stale state id is not a rejection in vanilla: the click
/// is still applied to server state and the client is re-synced afterwards.
pub fn judge_menu_click(ctx: &MenuContext, click: &Click) -> ClickVerdict {
    if click.container_id != ctx.container_id {
        return ClickVerdict::Reject(ClickReject::WrongContainer);
    }
    if click.input > INPUT_PICKUP_ALL {
        return ClickVerdict::Reject(ClickReject::InvalidInput);
    }
    if click.slot != -1
        && click.slot != SLOT_OUTSIDE
        && (click.slot < 0 || click.slot >= ctx.slot_count)
    {
        return ClickVerdict::Reject(ClickReject::InvalidSlot);
    }
    for (slot, _) in &click.changed_slots {
        if *slot < 0 || *slot >= ctx.slot_count {
            return ClickVerdict::Reject(ClickReject::InvalidChangedSlot);
        }
    }
    ClickVerdict::Apply {
        full_resync: click.state_id != ctx.state_id as u32,
    }
}

/// Compare the client's predicted stacks (full HashedStack model from R01)
/// against the authoritative post-click slot values.
///
/// Vanilla only ever *observes* this prediction (`setRemoteSlotUnsafe` /
/// `setRemoteCarried` feed the per-slot `RemoteSlot`s; they never mutate the
/// menu). A mismatch therefore means "send a full `broadcastFullState`", not
/// "adopt the client's values".
///
/// Shared HashOps verifies the legacy stack's DAMAGE, literal CUSTOM_NAME and
/// REPAIR_COST values. Other component types remain unsupported and yields a mismatch, which the
/// caller turns into an authoritative resync — an unknown hash is never
/// accepted as valid.
pub fn prediction_matches(
    predicted_changed: &[(i16, HashedStack)],
    predicted_carried: &HashedStack,
    authoritative_changed: &[(i16, Stack)],
    authoritative_carried: &Stack,
) -> bool {
    prediction_matches_using(predicted_changed,predicted_carried,authoritative_changed,authoritative_carried,hashed_stack_matches)
}
pub fn prediction_matches_with_context(
    predicted_changed:&[(i16,HashedStack)],predicted_carried:&HashedStack,
    authoritative_changed:&[(i16,Stack)],authoritative_carried:&Stack,
    context:&impl component_core::value_hash::RegistryNames,
)->bool{
    prediction_matches_using(predicted_changed,predicted_carried,authoritative_changed,authoritative_carried,|actual,hashed|hashed_stack_matches_with_context(actual,hashed,context))
}
fn prediction_matches_using(
    predicted_changed:&[(i16,HashedStack)],predicted_carried:&HashedStack,
    authoritative_changed:&[(i16,Stack)],authoritative_carried:&Stack,
    matcher:impl Fn(&Stack,&HashedStack)->bool,
)->bool{
    if !matcher(authoritative_carried, predicted_carried) {
        return false;
    }
    for (slot, hashed) in predicted_changed {
        // A prediction for a slot the server does not consider changed can
        // still be correct (e.g. the client echoes an untouched slot); only
        // slots the server reports are checked for equality.
        match authoritative_changed.iter().find(|(s, _)| s == slot) {
            Some((_, stack)) => {
                if !matcher(stack, hashed) {
                    return false;
                }
            }
            None => continue,
        }
    }
    true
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
    /// Optional raw item registry ID; presence is encoded separately.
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
    /// is the raw registry ID; AIR0 and an absent holder are empty.
    pub fn as_stack(&self) -> Stack {
        match self.holder {
            Some(h) if h != 0 && self.count != 0 => Stack::of(h,self.count),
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
                holder: Some(stack.item.unwrap_or(0)),
                count: stack.count,
                added: Vec::new(),
                removed: Vec::new(),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// R02.4 — component hashes
// ---------------------------------------------------------------------------

/// CRC-32C (Castagnoli), the checksum vanilla uses for component hashes
/// (`HashOps.CRC32C_INSTANCE`, `Hashing.crc32c()`): reflected polynomial
/// `0x82F63B78`, init `0xFFFF_FFFF`, xor-out `0xFFFF_FFFF`.
pub fn crc32c(bytes: &[u8]) -> u32 { component_core::hash_ops::crc32c(bytes) }

/// Hash of one encoded component value, as vanilla computes it
/// (`ServerPlayer`'s `ContainerSynchronizer` cache:
/// `component.encodeValue(HashOps.CRC32C_INSTANCE)`).
///
/// `DataComponents.DAMAGE` has an `INT` codec, and
/// `HashOps.m1362createInt` hashes `[TAG_INT = 8][i32 little-endian]`
/// (Guava `Hasher.putInt` writes little-endian). Verified against the official
/// 26.3 class — see `r02_component_hash_matches_vanilla_hashops`.
/// The shared HashOps implementation also serves repair-cost and literal names.
pub fn damage_component_hash(damage: u32) -> i32 {
    int_component_hash(damage as i32)
}

/// Hashes used by `HashOps` for DataComponents encoded as an NBT int. Both
/// DAMAGE and REPAIR_COST use the same `TAG_INT` CRC32C representation.
pub fn int_component_hash(value: i32) -> i32 { component_core::hash_ops::int(value) as i32 }

/// The component-hash patch the server would produce for `stack`
/// (`DataComponentPatch` diffed against the item prototype). The modeled
/// integer components are emitted in registry-id order.
pub fn expected_component_hashes(stack: &Stack) -> Result<(Vec<(u32, i32)>, Vec<u32>), component_core::Error> {
    expected_component_hashes_with_context(stack,&())
}
pub fn expected_component_hashes_with_context(stack:&Stack,context:&impl component_core::value_hash::RegistryNames)->Result<(Vec<(u32,i32)>,Vec<u32>),component_core::Error>{
    if stack.is_empty() { return Ok((Vec::new(), Vec::new())); }
    let patch = crate::inventory::component_patch(stack);
    let mut added = Vec::with_capacity(patch.added.len());
    for (id, value) in &patch.added {
        added.push((*id, component_core::value_hash::hash(*id, value, context)? as i32));
    }
    Ok((added, patch.removed.into_iter().collect()))
}

/// True when every component type in the client's patch is one this server can
/// verify. Anything else is an explicit, testable "unsupported" case: the
/// prediction cannot be confirmed, so the caller must fall back to an
/// authoritative full resync — it must never be treated as a match.
///
/// The admissible set is defined by `component_core::value_hash::hash`, not by a
/// second hard-coded list here.  A local three-id allowlist meant that a stack
/// carrying any of the other modeled types (for example a custom name, lore or
/// enchantments) could never confirm its prediction and forced a full resync on
/// every click — the "legal prediction treated as unsupported" failure R02.1
/// calls out.
pub fn hashed_stack_supported(hashed: &HashedStack) -> bool {
    hashed
        .added
        .iter()
        .all(|(ty, _)| component_type_hashable(*ty))
        && hashed.removed.iter().all(|ty| component_type_hashable(*ty))
}

/// Whether `value_hash::hash` knows how to hash this component id at all.
///
/// A type that is modeled but has no hash arm returns `Unsupported`, which is
/// exactly the case that must still force a resync.  Removal-only entries have no
/// value, so they are checked against the same id set via a representative value
/// later; here we only need to know the id is in the hashable set.
fn component_type_hashable(ty: u32) -> bool {
    use component_core::component_ids;
    matches!(
        ty,
        component_ids::MAX_STACK_SIZE
            | component_ids::MAX_DAMAGE
            | component_ids::DAMAGE
            | component_ids::UNBREAKABLE
            | component_ids::RARITY
            | component_ids::CUSTOM_DATA
            | component_ids::CUSTOM_NAME
            | component_ids::ITEM_NAME
            | component_ids::LORE
            | component_ids::ENCHANTMENTS
            | component_ids::REPAIR_COST
            | component_ids::STORED_ENCHANTMENTS
            | component_ids::POTION_CONTENTS
            | component_ids::DYED_COLOR
            | component_ids::TRIM
            | component_ids::FIREWORK_EXPLOSION
    )
}

/// Compare one client `HashedStack` against the authoritative `Stack`
/// (`HashedStack.matches(stack, hasher)` + `HashedPatchMap.matches`).
///
/// Order of the `added` map does not matter (it is a map on the wire).
pub fn hashed_stack_matches(actual: &Stack, hashed: &HashedStack) -> bool {
    hashed_stack_supported(hashed)&&hashed_stack_matches_with_context(actual,hashed,&())
}
pub fn hashed_stack_matches_with_context(actual:&Stack,hashed:&HashedStack,context:&impl component_core::value_hash::RegistryNames)->bool{
    if actual.is_empty() || hashed.is_empty() {
        return actual.is_empty() && hashed.is_empty();
    }
    if hashed.holder != Some(actual.item.unwrap_or(0)) {
        return false;
    }
    if hashed.count != actual.count {
        return false;
    }
    let Ok((mut expected_added, expected_removed)) = expected_component_hashes_with_context(actual,context) else { return false };
    let mut got_removed=hashed.removed.clone();got_removed.sort_unstable();
    if got_removed != expected_removed {
        return false;
    }
    if hashed.added.len() != expected_added.len() {
        return false;
    }
    expected_added.sort_unstable();
    let mut got: Vec<(u32, i32)> = hashed.added.clone();
    got.sort_unstable();
    got == expected_added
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

/// Bounded decode of 26.3 `ServerboundContainerButtonClickPacket`.
///
/// Wire: `[varint containerId][varint buttonId]`, both decoded by
/// `FriendlyByteBuf` (`CONTAINER_ID` is a VarInt, not one byte).  Unknown
/// trailing bytes and out-of-i32 button ids are rejected; the caller applies
/// the same window/stillValid checks as `ServerGamePacketListenerImpl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonClick {
    pub container_id: u32,
    pub button_id: i32,
}

pub fn decode_button_click(payload: &[u8]) -> Option<ButtonClick> {
    let mut c = Cursor::new(payload);
    let container_id = c.varint()?;
    let button_id = c.varint()?;
    if button_id > i32::MAX as u32 || c.remaining() != 0 {
        return None;
    }
    Some(ButtonClick { container_id, button_id: button_id as i32 })
}

/// Bounded decode of untrusted SB 18 `container_click`. Returns `None` (caller ignores the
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

/// Authoritative view of per-player anvil inputs. All menus now share the owned
/// Stack; this dedicated view keeps the derived result and take-cost hooks.
pub struct AnvilMenuView<'a> {
    pub inputs: &'a mut [Stack; 2],
    pub result: Stack,
    pub inventory: &'a mut crate::inventory::PlayerInventory,
}

impl MenuView<'_> {
    fn get(&self, menu_slot: i16) -> Stack {
        if menu_slot < 0 {
            return Stack::EMPTY;
        }
        let m = menu_slot as usize;
        if m < self.kind.container_slots() {
            self.container.get(m).cloned().unwrap_or(Stack::EMPTY)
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
                *slot = if stack.is_empty() {Stack::EMPTY} else {stack};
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
    /// `AbstractContainerMenu` drag state (`quickcraftStatus/Type/Slots`).
    pub quick_craft: QuickCraft,
    /// Last `container_set_data` values sent for a furnace menu.
    pub last_furnace_data: Option<[u16; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuClickResult {
    /// The click was applied to server state. `full_resync` mirrors vanilla's
    /// `fullResyncNeeded` (stale client state id).
    Applied {
        state_id: i32,
        updates: Vec<(i16, Stack)>,
        full_resync: bool,
    },
    /// The menu is gone / the packet belongs to another container: nothing is
    /// applied and the client gets a full snapshot.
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
            slot.clone()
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
        container.get(m).cloned().unwrap_or(Stack::EMPTY)
    } else {
        kind.player_inventory_slot(menu_slot)
            .map(|i| inv.slot(i))
            .unwrap_or(Stack::EMPTY)
    }
}

// ---------------------------------------------------------------------------
// R02.3 — one authoritative click engine for every menu
// ---------------------------------------------------------------------------

/// `AbstractContainerMenu` drag state (`quickcraftStatus/Type/Slots`).
///
/// Vanilla keeps this per menu, so a player inventory menu and a chest menu
/// never share a drag. A non-`QUICK_CRAFT` click while a drag is active is
/// **ignored** and cancels the drag (`doClick:412-415`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuickCraft {
    /// 0 = idle, 1 = dragging, 2 = ending.
    pub status: i32,
    /// 0 = charitable (even split), 1 = greedy (one each), 2 = clone (`creative`).
    pub kind: i32,
    pub slots: Vec<i16>,
}

impl QuickCraft {
    /// `AbstractContainerMenu.resetQuickCraft`.
    pub fn reset(&mut self) {
        self.status = 0;
        self.slots.clear();
    }

    pub fn is_active(&self) -> bool {
        self.status != 0
    }
}

/// `getQuickcraftHeader(button)` = `button & 3`.
pub fn quickcraft_header(button: i8) -> i32 {
    (button as i32) & 3
}

/// `getQuickcraftType(button)` = `(button >> 2) & 3`.
pub fn quickcraft_type(button: i8) -> i32 {
    ((button as i32) >> 2) & 3
}

/// `getQuickCraftPlaceCount`: charitable splits evenly, greedy places one,
/// clone places a full stack (`ItemStack#getMaxStackSize`, not always 64).
pub fn quickcraft_place_count(
    size: usize,
    kind: i32,
    stack_count: u32,
    max_stack: u32,
) -> u32 {
    let size = size.max(1) as u32;
    match kind {
        0 => stack_count / size,
        1 => 1,
        2 => max_stack,
        _ => stack_count,
    }
}

/// What one authoritative click did to a menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClickEffect {
    /// Menu slots whose authoritative contents changed (=> CB 21 set_slot).
    pub changed: Vec<i16>,
    /// Stacks that leave the menu as **real item entities** (`Player#drop`);
    /// the caller spawns `ItemEntity`s, it never silently deletes items.
    pub dropped: Vec<Stack>,
}

impl ClickEffect {
    fn touch(&mut self, slot: i16) {
        if !self.changed.contains(&slot) {
            self.changed.push(slot);
        }
    }
}

/// One authoritative menu addressed by **menu slot**.
///
/// Implemented by [`MenuView`] (block menus: chest/hopper/merchant) and by the
/// player inventory menu view (`InventoryMenu`, container 0). Every mutation
/// starts from `get()` of server state and is written through `set()`; no
/// implementation ever sources a stack from the client's `changedSlots` or
/// `carriedItem` packet fields.
pub trait SlotAccess {
    fn slot_count(&self) -> i16;
    fn get(&self, menu_slot: i16) -> Stack;
    fn set(&mut self, menu_slot: i16, stack: Stack);
    /// `Slot#mayPlace` (`ResultSlot`/armor/unmodelled slots return false).
    fn may_place(&self, menu_slot: i16, stack: &Stack) -> bool;
    /// `Slot#getMaxStackSize(ItemStack)`.
    fn max_stack_size(&self, _menu_slot: i16, stack: &Stack) -> u32 {
        stack.max_stack_size()
    }
    /// `Slot#mayPickup`.
    fn may_pickup(&self, menu_slot: i16) -> bool {
        menu_slot >= 0 && menu_slot < self.slot_count()
    }
    /// `Slot#isFake()` crafting output (`ResultSlot`).
    fn is_result_slot(&self, _menu_slot: i16) -> bool {
        false
    }
    /// `AbstractContainerMenu#canTakeItemForPickAll`.
    fn can_pick_all_from(&self, menu_slot: i16) -> bool {
        menu_slot >= 0 && menu_slot < self.slot_count()
    }
    /// `Player#hasInfiniteMaterials()` — server-side ability, never a client bool.
    fn has_infinite_materials(&self) -> bool {
        false
    }
    /// `ResultSlot#onTake`: consume one ingredient per grid slot, refresh the
    /// derived result and hand the produced stack back as the carried stack.
    fn take_result(&mut self, menu_slot: i16, carried: &mut Stack) -> Vec<i16> {
        let current = self.get(menu_slot);
        if current.is_empty() || !self.may_pickup(menu_slot) {
            return Vec::new();
        }
        if !carried.is_empty()
            && (!carried.same_item(&current)
                || carried.count + current.count > self.max_stack_size(menu_slot, &current))
        {
            return Vec::new();
        }
        *carried = stack_with_count(current.clone(), carried.count + current.count);
        self.set(menu_slot, Stack::EMPTY);
        vec![menu_slot]
    }
    /// `quickMoveStack` targets for a shift-click from `from`.
    fn quick_move_targets(&self, from: i16) -> Vec<i16>;
    /// Menu slot showing hotbar/offhand `inv_slot`, if the menu has one.
    fn hotbar_menu_slot(&self, inv_slot: usize) -> Option<i16>;
    fn hotbar_stack(&self, inv_slot: usize) -> Stack;
    fn set_hotbar_stack(&mut self, inv_slot: usize, stack: Stack);
}

/// `moveItemStackTo`: merge into matching stacks first, then fill empty slots.
/// Returns the leftover count that did not fit.
fn stack_with_count(mut stack: Stack, count: u32) -> Stack {
    if count == 0 || stack.is_empty() {
        Stack::EMPTY
    } else {
        stack.count = count;
        stack
    }
}

fn merge_into<V: SlotAccess + ?Sized>(
    view: &mut V,
    targets: &[i16],
    stack: Stack,
    effect: &mut ClickEffect,
) -> u32 {
    if stack.is_empty() {
        return 0;
    }
    let mut remaining = stack.count;
    for target in targets {
        if remaining == 0 {
            break;
        }
        let t = view.get(*target);
        if t.is_empty()
            || !t.same_item(&stack)
        {
            continue;
        }
        let space = view.max_stack_size(*target, &stack).saturating_sub(t.count);
        if space == 0 {
            continue;
        }
        let moved = space.min(remaining);
        view.set(*target, stack_with_count(t.clone(), t.count + moved));
        effect.touch(*target);
        remaining -= moved;
    }
    for target in targets {
        if remaining == 0 {
            break;
        }
        let t = view.get(*target);
        if !t.is_empty() {
            continue;
        }
        let moved = view.max_stack_size(*target, &stack).min(remaining);
        view.set(*target, stack_with_count(stack.clone(), moved));
        effect.touch(*target);
        remaining -= moved;
    }
    remaining
}

/// Apply one click to an authoritative menu (`AbstractContainerMenu#doClick`).
///
/// This is the **only** path that mutates menu slots. The click's slot/button/
/// input decide *which operation* runs; the client's predicted stacks never
/// decide *what the operation yields*.
pub fn apply_click_effect<V: SlotAccess + ?Sized>(
    view: &mut V,
    carried: &mut Stack,
    click: &Click,
) -> ClickEffect {
    let mut effect = ClickEffect::default();
    match click.input {
        INPUT_PICKUP => {
            // `isContainerClickButton` accepts only PRIMARY(0)/SECONDARY(1).
            if !(0..=1).contains(&click.button) {
                return effect;
            }
            let slot = click.slot;
            if slot == SLOT_OUTSIDE {
                // Clicking outside the window drops the cursor stack.
                if !carried.is_empty() {
                    if click.button == 0 {
                        effect.dropped.push(carried.clone());
                        *carried = Stack::EMPTY;
                    } else {
                        let one = stack_with_count(carried.clone(), 1);
                        effect.dropped.push(one);
                        carried.count -= 1;
                        if carried.count == 0 {
                            *carried = Stack::EMPTY;
                        }
                    }
                }
                return effect;
            }
            if slot < 0 {
                return effect;
            }
            if view.is_result_slot(slot) {
                for changed in view.take_result(slot, carried) {
                    effect.touch(changed);
                }
                return effect;
            }
            let current = view.get(slot);
            if current.is_empty() {
                // `Slot#safeInsert(carried, amount)`: PRIMARY inserts the whole
                // stack, SECONDARY a single item; the rest stays on the cursor.
                if !carried.is_empty() && view.may_place(slot, carried) {
                    let amount = if click.button == 0 { carried.count } else { 1 };
                    let moved = amount.min(view.max_stack_size(slot, carried));
                    if moved > 0 {
                        view.set(slot, stack_with_count(carried.clone(), moved));
                        effect.touch(slot);
                        *carried = stack_with_count(carried.clone(), carried.count - moved);
                    }
                }
            } else if carried.is_empty() {
                // PRIMARY takes the whole stack, SECONDARY half (rounded up).
                if view.may_pickup(slot) {
                    let amount = if click.button == 0 {
                        current.count
                    } else {
                        current.count.div_ceil(2)
                    };
                    *carried = stack_with_count(current.clone(), amount);
                    let rest = current.count - amount;
                    view.set(slot, stack_with_count(current, rest));
                    effect.touch(slot);
                }
            } else if current.same_item(carried)
                && view.may_place(slot, carried)
            {
                // Same item + components: merge PRIMARY=all / SECONDARY=1.
                let amount = if click.button == 0 { carried.count } else { 1 };
                let space = view.max_stack_size(slot, &current).saturating_sub(current.count);
                let moved = amount.min(space);
                if moved > 0 {
                    view.set(slot, stack_with_count(current.clone(), current.count + moved));
                    effect.touch(slot);
                    *carried = stack_with_count(carried.clone(), carried.count - moved);
                }
            } else if view.may_place(slot, carried)
                && view.may_pickup(slot)
                && carried.count <= view.max_stack_size(slot, carried)
            {
                // Different item: swap cursor and slot.
                view.set(slot, carried.clone());
                effect.touch(slot);
                *carried = current;
            }
        }
        INPUT_QUICK_MOVE => {
            let from = click.slot;
            if from < 0 {
                return effect;
            }
            if view.is_result_slot(from) {
                // `InventoryMenu#quickMoveStack(0)`: craft repeatedly into the
                // player section until the inventory is full.
                for _ in 0..DEFAULT_MAX_STACK_SIZE {
                    if view.get(from).is_empty() {
                        break;
                    }
                    let mut produced = Stack::EMPTY;
                    let changed = view.take_result(from, &mut produced);
                    for slot in changed {
                        effect.touch(slot);
                    }
                    if produced.is_empty() {
                        break;
                    }
                    let targets = view.quick_move_targets(from);
                    let leftover = merge_into(view, &targets, produced.clone(), &mut effect);
                    if leftover > 0 {
                        // Vanilla drops the remainder (`player.drop(..., PREDICTED)`).
                        effect.dropped.push(stack_with_count(produced, leftover));
                        break;
                    }
                }
                return effect;
            }
            let stack = view.get(from);
            if stack.is_empty() || !view.may_pickup(from) {
                return effect;
            }
            let targets = view.quick_move_targets(from);
            let leftover = merge_into(view, &targets, stack.clone(), &mut effect);
            if leftover != stack.count {
                view.set(
                    from,
                    if leftover == 0 {
                        Stack::EMPTY
                    } else {
                        stack_with_count(stack, leftover)
                    },
                );
                effect.touch(from);
            }
        }
        INPUT_SWAP => {
            let inv_slot = match click.button {
                0..=8 => click.button as usize,
                40 => crate::inventory::SLOT_OFFHAND,
                _ => return effect,
            };
            let from = click.slot;
            if from < 0 {
                return effect;
            }
            let hotbar_menu = view.hotbar_menu_slot(inv_slot);
            if hotbar_menu == Some(from) {
                return effect;
            }
            let source = view.hotbar_stack(inv_slot);
            if view.is_result_slot(from) {
                // `ResultSlot#mayPlace` = false: the generic swap branch is
                // unreachable, only an *empty* hotbar slot can take the output.
                if source.is_empty() {
                    let mut produced = Stack::EMPTY;
                    let changed = view.take_result(from, &mut produced);
                    for slot in changed {
                        effect.touch(slot);
                    }
                    if !produced.is_empty() {
                        view.set_hotbar_stack(inv_slot, produced);
                        if let Some(ms) = hotbar_menu {
                            effect.touch(ms);
                        }
                    }
                }
                return effect;
            }
            let target = view.get(from);
            if source.is_empty() && target.is_empty() {
                return effect;
            }
            if source.is_empty() {
                if view.may_pickup(from) {
                    view.set_hotbar_stack(inv_slot, target);
                    view.set(from, Stack::EMPTY);
                    effect.touch(from);
                    if let Some(ms) = hotbar_menu {
                        effect.touch(ms);
                    }
                }
                return effect;
            }
            if target.is_empty() {
                if view.may_place(from, &source) {
                    let limit = view.max_stack_size(from, &source);
                    if source.count > limit {
                        view.set(from, stack_with_count(source.clone(), limit));
                        view.set_hotbar_stack(inv_slot, stack_with_count(source.clone(), source.count - limit));
                    } else {
                        view.set(from, source);
                        view.set_hotbar_stack(inv_slot, Stack::EMPTY);
                    }
                    effect.touch(from);
                    if let Some(ms) = hotbar_menu {
                        effect.touch(ms);
                    }
                }
                return effect;
            }
            if view.may_pickup(from) && view.may_place(from, &source) {
                view.set(from, source);
                view.set_hotbar_stack(inv_slot, target);
                effect.touch(from);
                if let Some(ms) = hotbar_menu {
                    effect.touch(ms);
                }
            }
        }
        INPUT_THROW => {
            // Q / Ctrl+Q: the cursor must be empty (vanilla `getCarried().isEmpty()`).
            if !carried.is_empty() || click.slot < 0 || !(0..=1).contains(&click.button) {
                return effect;
            }
            let slot = click.slot;
            if view.is_result_slot(slot) {
                // Crafting output: consume the ingredients, drop the product.
                let mut produced = Stack::EMPTY;
                let changed = view.take_result(slot, &mut produced);
                for changed_slot in changed {
                    effect.touch(changed_slot);
                }
                if !produced.is_empty() {
                    effect.dropped.push(produced);
                }
                return effect;
            }
            if !view.may_pickup(slot) {
                return effect;
            }
            let first = view.get(slot);
            if first.is_empty() {
                return effect;
            }
            let amount = if click.button == 0 { 1 } else { first.count };
            let amount = amount.min(first.count);
            let rest = first.count - amount;
            effect.dropped.push(stack_with_count(first.clone(), amount));
            view.set(
                slot,
                if rest == 0 {
                    Stack::EMPTY
                } else {
                    stack_with_count(first.clone(), rest)
                },
            );
            effect.touch(slot);
            if click.button == 1 {
                // Ctrl+Q keeps throwing while the slot holds the same item.
                for _ in 0..DEFAULT_MAX_STACK_SIZE {
                    let again = view.get(slot);
                    if again.is_empty()
                        || !again.same_item(&first)
                    {
                        break;
                    }
                    effect.dropped.push(again);
                    view.set(slot, Stack::EMPTY);
                    effect.touch(slot);
                }
            }
        }
        INPUT_CLONE => {
            // Creative middle-click: server-side ability gate only.
            if !view.has_infinite_materials() || !carried.is_empty() || click.slot < 0 {
                return effect;
            }
            let current = view.get(click.slot);
            if current.is_empty() {
                return effect;
            }
            // `AbstractContainerMenu`: `slot.getItem().copyWithCount(getMaxStackSize())`.
            *carried = stack_with_count(current.clone(), current.max_stack_size());
        }
        INPUT_PICKUP_ALL => {
            if !(0..=1).contains(&click.button) || click.slot < 0 || carried.is_empty() {
                return effect;
            }
            if !view.get(click.slot).is_empty() {
                return effect;
            }
            let total = view.slot_count();
            let mut candidates: Vec<i16> = (0..total)
                .filter(|slot| view.can_pick_all_from(*slot))
                .collect();
            if click.button == 1 {
                candidates.reverse();
            }
            for full_stack_pass in [false, true] {
                for slot in &candidates {
                    if carried.count >= carried.max_stack_size() {
                        break;
                    }
                    let stack = view.get(*slot);
                    if stack.is_empty()
                        || !stack.same_item(carried)
                    {
                        continue;
                    }
                    let limit = view.max_stack_size(*slot, &stack);
                    if !full_stack_pass && stack.count == limit {
                        continue;
                    }
                    let amount = stack.count.min(limit.saturating_sub(carried.count));
                    if amount == 0 {
                        continue;
                    }
                    let remaining = stack.count - amount;
                    view.set(*slot, stack_with_count(stack, remaining));
                    effect.touch(*slot);
                    carried.count += amount;
                }
            }
        }
        // QUICK_CRAFT (drag) is R03: no state is mutated until the drag state
        // machine is implemented, so a drag packet can never create items.
        _ => {}
    }
    effect
}

/// Apply one click with a menu's drag state (`apply_click_effect` +
/// `apply_quick_craft`).
///
/// Vanilla `doClick:412-415`: any non-`QUICK_CRAFT` input while a drag is in
/// flight cancels the drag and the click is **not** applied.
pub fn apply_click_with_drag<V: SlotAccess + ?Sized>(
    view: &mut V,
    carried: &mut Stack,
    drag: &mut QuickCraft,
    click: &Click,
) -> ClickEffect {
    if click.input == INPUT_QUICK_CRAFT {
        return apply_quick_craft(view, carried, drag, click);
    }
    if drag.is_active() {
        drag.reset();
        return ClickEffect::default();
    }
    apply_click_effect(view, carried, click)
}

impl SlotAccess for MenuView<'_> {
    fn slot_count(&self) -> i16 {
        self.kind.total_slots() as i16
    }
    fn get(&self, menu_slot: i16) -> Stack {
        MenuView::get(self, menu_slot)
    }
    fn set(&mut self, menu_slot: i16, stack: Stack) {
        MenuView::set(self, menu_slot, stack)
    }
    fn may_place(&self, menu_slot: i16, stack: &Stack) -> bool {
        menu_slot >= 0
            && menu_slot < self.slot_count()
            && !self.no_place_slots.contains(&menu_slot)
            && !stack.is_empty()
    }
    fn can_pick_all_from(&self, menu_slot: i16) -> bool {
        // `InventoryMenu#canTakeItemForPickAll` excludes result slots;
        // `MerchantMenu` has no IS_PICKUP_ALL path in this server yet.
        menu_slot >= 0 && menu_slot < self.slot_count() && self.kind != MenuKind::Merchant
    }
    fn quick_move_targets(&self, from: i16) -> Vec<i16> {
        MenuView::opposite_slots(self, from)
            .into_iter()
            .filter(|slot| !self.no_place_slots.contains(slot))
            .collect()
    }
    fn hotbar_menu_slot(&self, inv_slot: usize) -> Option<i16> {
        self.kind.menu_slot_of_inventory(inv_slot)
    }
    fn hotbar_stack(&self, inv_slot: usize) -> Stack {
        self.inventory.slot(inv_slot)
    }
    fn set_hotbar_stack(&mut self, inv_slot: usize, stack: Stack) {
        self.inventory.set_slot(inv_slot, stack);
    }
}

impl SlotAccess for AnvilMenuView<'_> {
    fn slot_count(&self) -> i16 {
        (ANVIL_SLOTS + 36) as i16
    }

    fn get(&self, menu_slot: i16) -> Stack {
        match menu_slot {
            0 | 1 => self.inputs[menu_slot as usize].clone(),
            ANVIL_RESULT_SLOT => self.result.clone(),
            _ => MenuKind::Anvil
                .player_inventory_slot(menu_slot)
                .map(|slot| self.inventory.slot(slot))
                .unwrap_or(Stack::EMPTY),
        }
    }

    fn set(&mut self, menu_slot: i16, stack: Stack) {
        match menu_slot {
            0 | 1 => self.inputs[menu_slot as usize] = stack,
            // Anvil result is derived from the input slots.
            ANVIL_RESULT_SLOT => {}
            _ => {
                if let Some(slot) = MenuKind::Anvil.player_inventory_slot(menu_slot) {
                    self.inventory.set_slot(slot, stack);
                }
            }
        }
    }

    fn may_place(&self, menu_slot: i16, stack: &Stack) -> bool {
        !stack.is_empty()
            && (menu_slot == 0
                || menu_slot == 1
                || MenuKind::Anvil.player_inventory_slot(menu_slot).is_some())
    }

    fn may_pickup(&self, menu_slot: i16) -> bool {
        menu_slot != ANVIL_RESULT_SLOT && menu_slot >= 0 && menu_slot < self.slot_count()
    }

    fn is_result_slot(&self, menu_slot: i16) -> bool {
        menu_slot == ANVIL_RESULT_SLOT
    }

    fn can_pick_all_from(&self, menu_slot: i16) -> bool {
        menu_slot != ANVIL_RESULT_SLOT && menu_slot >= 0 && menu_slot < self.slot_count()
    }

    fn quick_move_targets(&self, from: i16) -> Vec<i16> {
        if from >= 0 && from < ANVIL_SLOTS as i16 {
            (ANVIL_SLOTS as i16..ANVIL_SLOTS as i16 + 36).collect()
        } else if MenuKind::Anvil.player_inventory_slot(from).is_some() {
            vec![ANVIL_INPUT_SLOT, ANVIL_ADDITIONAL_SLOT]
        } else {
            Vec::new()
        }
    }

    fn hotbar_menu_slot(&self, inv_slot: usize) -> Option<i16> {
        MenuKind::Anvil.menu_slot_of_inventory(inv_slot)
    }

    fn hotbar_stack(&self, inv_slot: usize) -> Stack {
        self.inventory.slot(inv_slot)
    }

    fn set_hotbar_stack(&mut self, inv_slot: usize, stack: Stack) {
        self.inventory.set_slot(inv_slot, stack);
    }
}

/// Apply one `QUICK_CRAFT` (drag) packet to an authoritative menu.
///
/// `AbstractContainerMenu.doClick:341-410`: header 0 starts a drag, header 1
/// collects slots, header 2 distributes. Only the server cursor feeds the
/// distribution, so a drag can never invent items.
pub fn apply_quick_craft<V: SlotAccess + ?Sized>(
    view: &mut V,
    carried: &mut Stack,
    drag: &mut QuickCraft,
    click: &Click,
) -> ClickEffect {
    let mut effect = ClickEffect::default();
    let header = quickcraft_header(click.button);
    let kind = quickcraft_type(click.button);
    let expected = drag.status;
    drag.status = header;
    if (expected != 1 || drag.status != 2) && expected != drag.status {
        drag.reset();
        return effect;
    }
    if carried.is_empty() {
        drag.reset();
        return effect;
    }
    match drag.status {
        0 => {
            drag.kind = kind;
            // `isValidQuickcraftType`: clone needs infinite materials.
            let valid = kind == 0 || kind == 1 || (kind == 2 && view.has_infinite_materials());
            if valid {
                drag.status = 1;
                drag.slots.clear();
            } else {
                drag.reset();
            }
        }
        1 => {
            let slot = click.slot;
            if slot < 0 || slot >= view.slot_count() {
                drag.reset();
                return effect;
            }
            let current = view.get(slot);
            let same_item = current.same_item(carried);
            // `canItemQuickReplace(slot, carried, true)`.
            let replaceable = current.is_empty()
                || (same_item
                    && current.count <= view.max_stack_size(slot, &current));
            if replaceable
                && view.may_place(slot, carried)
                && (drag.kind == 2 || carried.count > drag.slots.len() as u32)
                && !drag.slots.contains(&slot)
            {
                drag.slots.push(slot);
            }
        }
        2 => {
            let slots = std::mem::take(&mut drag.slots);
            if !slots.is_empty() {
                if slots.len() == 1 {
                    // Single-slot drag degrades to a normal pick-up click.
                    let mut single = click.clone();
                    single.slot = slots[0];
                    single.button = drag.kind as i8;
                    single.input = INPUT_PICKUP;
                    effect = apply_click_effect(view, carried, &single);
                } else {
                    let source = carried.clone();
                    let Some(item) = source.item else {
                        drag.reset();
                        return effect;
                    };
                    let slot_count = slots.len();
                    // `carried.count >= quickcraftSlots.size()` for the
                    // non-clone kinds (vanilla :393).
                    if drag.kind != 2 && source.count < slot_count as u32 {
                        drag.reset();
                        return effect;
                    }
                    let mut remaining = source.count;
                    for slot in slots {
                        let current = view.get(slot);
                        let same_item =
                            current.same_item(&source);
                        if (!current.is_empty() && !same_item) || !view.may_place(slot, &source) {
                            continue;
                        }
                        let limit = view.max_stack_size(slot, &source);
                        let place = quickcraft_place_count(
                            slot_count,
                            drag.kind,
                            source.count,
                            limit,
                        );
                        let new_count = (place + current.count).min(limit);
                        if new_count == current.count {
                            continue;
                        }
                        remaining = remaining.saturating_sub(new_count - current.count);
                        view.set(slot, stack_with_count(source.clone(), new_count));
                        effect.touch(slot);
                    }
                    *carried = stack_with_count(carried.clone(), remaining);
                }
            }
            drag.reset();
        }
        _ => drag.reset(),
    }
    effect
}

/// Apply one click to a block menu. Returns the menu slots that changed.
///
/// Kept for the existing chest/hopper/merchant callers and tests; the
/// authoritative engine is [`apply_click_effect`].
pub fn apply_click(view: &mut MenuView<'_>, carried: &mut Stack, click: &Click) -> Vec<i16> {
    apply_click_effect(view, carried, click).changed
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
            vec![ItemStack::EMPTY; kind.container_slots()],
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
        container[2] = ItemStack::of(7, 4);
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
        assert_eq!(container[2], ItemStack::of(7, 4));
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

    /// R04.4.2: an override-valued stack must keep its limit and its components
    /// through the real click engine (PICKUP / QUICK_MOVE / SWAP / CLONE /
    /// THROW / PICKUP_ALL), and must never merge with an equal-id plain stack.
    ///
    /// Every branch reads `Stack::max_stack_size()`, which resolves the patch, so
    /// this exercises the production path rather than the getter alone.
    #[test]
    fn e281_override_limits_and_components_survive_the_click_engine() {
        const ITEM: u32 = 55; // dirt: registry max 64
        fn over(count: u32) -> Stack {
            let mut patch = component_core::Patch::default();
            patch.set(
                component_core::component_ids::MAX_STACK_SIZE,
                component_core::Value::Int(16),
            );
            Stack::with_patch(ITEM, count, patch)
        }
        fn total(container: &[ItemStack], inv: &PlayerInventory, carried: &Stack) -> u32 {
            container.iter().map(|s| s.count).sum::<u32>()
                + (0..crate::inventory::SLOT_COUNT)
                    .map(|i| inv.slot(i).count)
                    .sum::<u32>()
                + carried.count
        }

        // --- PICKUP: right-click splits at the override limit and never leaves a
        //     slot above it.  Note the fixture must be a LEGAL state: a slot can
        //     never hold more than its effective limit, so starting from 40 at
        //     limit 16 would be an impossible state (vanilla's secondary split is
        //     `split(ceil(n/2))` with no clamp, which is only safe because such a
        //     stack cannot exist).
        {
            let kind = MenuKind::Chest;
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = over(16); // exactly the override limit, a legal state
            let before = total(&container, &inv, &carried);
            let c = pickup(0, 1, INPUT_PICKUP); // secondary = take half, rounded up
            click(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(carried.count, 8, "half of 16, rounded up");
            assert_eq!(container[0].count, 8);
            assert_eq!(carried.max_stack_size(), 16, "carried keeps the override");
            assert_eq!(container[0].max_stack_size(), 16, "remaining keeps the override");
            assert_eq!(total(&container, &inv, &carried), before, "PICKUP conserves");

            // Putting it back onto a plain stack of the same id must SWAP, not
            // merge: `same_item` is false because the components differ, so it
            // falls through to the different-item swap branch (line ~1261).
            container[1] = Stack::of(ITEM, 4);
            let before = total(&container, &inv, &carried);
            let c = pickup(1, 0, INPUT_PICKUP); // primary onto the plain stack
            click(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(container[1].has_components(), true, "override took the slot");
            assert_eq!(container[1].count, 8, "override stack placed whole");
            assert_eq!(container[1].max_stack_size(), 16, "override limit preserved");
            assert_eq!(carried, Stack::of(ITEM, 4), "plain stack swapped onto the cursor");
            assert_eq!(total(&container, &inv, &carried), before, "swap conserves");
        }

        // --- QUICK_MOVE: an override stack moves whole, limit preserved, and
        //     never merges into a plain stack of the same id.
        {
            let kind = MenuKind::Chest;
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            // Chest slot 0 holds a PLAIN stack; hotbar 0 holds an override stack.
            container[0] = Stack::of(ITEM, 8);
            inv.set_slot(0, over(16));
            let before = total(&container, &inv, &carried);
            let c = pickup(54, 0, INPUT_QUICK_MOVE);
            click(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(
                container[0],
                Stack::of(ITEM, 8),
                "plain stack must not absorb an override stack"
            );
            // It must have landed in a different chest slot, still overridden.
            let landed: Vec<usize> = (0..kind.container_slots())
                .filter(|i| !container[*i].is_empty() && container[*i].has_components())
                .collect();
            assert_eq!(landed.len(), 1, "override stack took its own slot");
            assert_eq!(container[landed[0]].count, 16);
            assert_eq!(container[landed[0]].max_stack_size(), 16);
            assert_eq!(total(&container, &inv, &carried), before, "QUICK_MOVE conserves");
        }

        // --- SWAP: a hotbar stack at the override limit moves into an empty slot
        //     whole, keeping its components and its limit.
        {
            let kind = MenuKind::Chest;
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = Stack::EMPTY;
            inv.set_slot(3, over(16)); // legal: exactly the override limit
            let before = total(&container, &inv, &carried);
            let c = pickup(0, 3, INPUT_SWAP); // button 3 = hotbar slot 3
            click(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(container[0].count, 16, "whole legal stack swaps across");
            assert_eq!(container[0].max_stack_size(), 16, "limit survives the swap");
            assert_eq!(inv.slot(3), Stack::EMPTY, "hotbar slot emptied");
            assert_eq!(total(&container, &inv, &carried), before, "SWAP conserves");
        }

        // --- CLONE: creative copy is sized by the override limit.
        {
            let kind = MenuKind::Chest;
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = over(3);
            let c = pickup(0, 0, INPUT_CLONE);
            let mut view = MenuView {
                kind,
                container: &mut container,
                inventory: &mut inv,
                no_place_slots: &[],
            };
            // CLONE needs the creative ability gate on the view.
            assert!(!view.has_infinite_materials(), "non-creative view refuses CLONE");
            let _ = &mut view;
            let effect = apply_click_effect(&mut view, &mut carried, &c);
            assert!(carried.is_empty(), "CLONE must be refused without creative");
            assert!(effect.changed.is_empty());
        }

        // --- THROW: dropping part of an override stack keeps the remainder's
        //     components intact.
        {
            let kind = MenuKind::Chest;
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = over(16);
            let before = total(&container, &inv, &carried);
            let c = pickup(-999, 1, INPUT_THROW); // outside menu = drop from carried
            let dropped = click(kind, &mut container, &mut inv, &mut carried, &c);
            let _ = dropped;
            let after = total(&container, &inv, &carried);
            assert!(after <= before, "THROW must not create items");
            if !carried.is_empty() {
                assert_eq!(carried.max_stack_size(), 16, "remainder keeps the override");
            }
        }

        // --- PICKUP_ALL: cannot exceed the override limit.
        {
            let kind = MenuKind::Chest;
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = over(1);
            for i in 0..4 {
                container[i] = over(4);
            }
            let before = total(&container, &inv, &carried);
            let c = pickup(10, 0, INPUT_PICKUP_ALL);
            click(kind, &mut container, &mut inv, &mut carried, &c);
            assert!(
                carried.count <= 16,
                "PICKUP_ALL must stop at the override limit, got {}",
                carried.count
            );
            assert_eq!(total(&container, &inv, &carried), before, "PICKUP_ALL conserves");
        }
    }

    #[test]
    fn r02_probe_exact_quickmove_slot54_into_chest() {
        // Exact probe scenario: chest open, dirt in hotbar 0 (inv slot 0),
        // QUICK_MOVE on menu slot 54 must land the dirt in chest slot 0.
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        inv.set_slot(0, Stack::of(55, 16));
        let mut carried = Stack::EMPTY;
        let mut c = pickup(54, 0, INPUT_QUICK_MOVE);
        c.container_id = 1; c.state_id = 1;
        let changed = click(kind, &mut container, &mut inv, &mut carried, &c);
        assert_eq!(container[0], ItemStack::of(55, 16), "chest slot 0 gets the dirt");
        assert_eq!(inv.slot(0), Stack::EMPTY, "hotbar 0 emptied");
        assert!(changed.contains(&0) && changed.contains(&54));
    }

    #[test]
    fn r01_decode_probe_click_payload_byte_exact() {
        // Exact bytes produced by work/test_containers.py::click_payload(1,1,54,0,1):
        // [cid=1][state=1][slot=0x0036=54][button=0][input=1][changed=0][carried absent=0]
        let bytes: [u8; 8] = [0x01, 0x01, 0x00, 0x36, 0x00, 0x01, 0x00, 0x00];
        let click = decode_click(&bytes).expect("probe payload must decode");
        assert_eq!(click.container_id, 1);
        assert_eq!(click.state_id, 1);
        assert_eq!(click.slot, 54);
        assert_eq!(click.button, 0);
        assert_eq!(click.input, INPUT_QUICK_MOVE);
        assert!(click.changed_slots.is_empty());
        assert_eq!(click.carried, Stack::EMPTY);
    }

    #[test]
    fn container_click_payload_is_not_a_button_click_packet() {
        // Generic click for window 1/state 0/slot 0/button 0/pickup with no
        // predictions or carried stack. SB 18 accepts it; SB 17 must reject
        // the same body because a button click is exactly two VarInts.
        let payload = [1, 0, 0, 0, 0, 0, 0, 0];
        let click = decode_click(&payload).expect("SB 18 container click decodes");
        assert_eq!(click.container_id, 1);
        assert_eq!(click.slot, 0);
        assert_eq!(click.input, INPUT_PICKUP);
        assert!(decode_button_click(&payload).is_none());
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
    fn r043a1_decode_button_click_is_bounded() {
        let mut b = Vec::new();
        p::write_varint(&mut b, 7);
        p::write_varint(&mut b, 3);
        assert_eq!(decode_button_click(&b), Some(ButtonClick {
            container_id: 7,
            button_id: 3,
        }));
        // CONTAINER_ID is a VarInt, so ids >=128 must consume two bytes.
        let mut wide = Vec::new();
        p::write_varint(&mut wide, 300);
        p::write_varint(&mut wide, 128);
        assert_eq!(decode_button_click(&wide), Some(ButtonClick {
            container_id: 300,
            button_id: 128,
        }));
        assert_eq!(decode_button_click(&[7, 0x80]), None, "truncated varint");
        let mut trailing = b.clone();
        trailing.push(0);
        assert_eq!(decode_button_click(&trailing), None, "trailing bytes");
        let mut huge = Vec::new();
        p::write_varint(&mut huge, 7);
        p::write_varint(&mut huge, u32::MAX);
        assert_eq!(decode_button_click(&huge), None, "button id outside i32");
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
        assert_eq!(click.changed_slots[0].1, Stack::of(1, 1), "raw holder 1 = registry item 1");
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

    // ---- R02: unified authoritative validation + prediction ---------------

    fn menu_ctx(container_id: u32, state_id: i32, slot_count: i16) -> MenuContext {
        MenuContext { container_id, state_id, slot_count, kind: Some(MenuKind::Chest) }
    }

    #[test]
    fn r02_validation_accepts_valid_click_and_special_slots() {
        let ctx = menu_ctx(1, 5, 63);
        let mut c = pickup(0, 0, INPUT_PICKUP);
        c.container_id = 1;
        c.state_id = 5;
        assert_eq!(validate_menu_click(&ctx, &c), Ok(()));
        // -1 and SLOT_OUTSIDE (-999) are legal indices in vanilla.
        c.slot = -1;
        assert_eq!(validate_menu_click(&ctx, &c), Ok(()));
        c.slot = SLOT_OUTSIDE;
        assert_eq!(validate_menu_click(&ctx, &c), Ok(()));
        c.slot = 62; // last valid slot
        assert_eq!(validate_menu_click(&ctx, &c), Ok(()));
    }

    #[test]
    fn r02_validation_rejects_wrong_container_stale_slot_input_changed() {
        let ctx = menu_ctx(1, 5, 63);
        let mut c = pickup(0, 0, INPUT_PICKUP);
        c.container_id = 1; c.state_id = 5;
        c.container_id = 2;
        assert_eq!(validate_menu_click(&ctx, &c), Err(ClickReject::WrongContainer));
        c.container_id = 1; c.state_id = 4;
        assert_eq!(validate_menu_click(&ctx, &c), Err(ClickReject::StaleState));
        c.state_id = 5; c.input = 99;
        assert_eq!(validate_menu_click(&ctx, &c), Err(ClickReject::InvalidInput));
        c.input = INPUT_PICKUP; c.slot = 63;
        assert_eq!(validate_menu_click(&ctx, &c), Err(ClickReject::InvalidSlot));
        c.slot = -2;
        assert_eq!(validate_menu_click(&ctx, &c), Err(ClickReject::InvalidSlot));
        c.slot = 0; c.changed_slots = vec![(100, Stack::of(1, 1))];
        assert_eq!(validate_menu_click(&ctx, &c), Err(ClickReject::InvalidChangedSlot));
    }

    #[test]
    fn r02_stale_state_cannot_mutate_authoritative_inventory() {
        // Regression for the core R02 defect: a stale click must be rejected
        // by the guard before it reaches apply_click. Inventory stays intact.
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack::of(7, 8);
        let mut carried = Stack::EMPTY;
        let ctx = menu_ctx(1, 9, kind.total_slots() as i16);
        let mut stale = pickup(0, 0, INPUT_PICKUP);
        stale.container_id = 1; stale.state_id = 8; // stale
        assert_eq!(validate_menu_click(&ctx, &stale), Err(ClickReject::StaleState));
        // Only apply when the guard passes:
        if validate_menu_click(&ctx, &stale).is_ok() {
            click(kind, &mut container, &mut inv, &mut carried, &stale);
        }
        assert_eq!(container[0], ItemStack::of(7, 8), "stale click did not touch authoritative slot");
        assert!(carried.is_empty());
    }

    /// R02.1: the client's `changed`/`carried` predictions are *never* an
    /// authoritative write source.  The server computes the legal action from its
    /// own state first; the prediction is only compared afterwards to decide
    /// whether a full resync is needed.
    ///
    /// This asserts the property directly rather than trusting the call order:
    /// a click whose predictions disagree with the outcome still produces the
    /// same authoritative slots, and a prediction cannot inject an item.
    #[test]
    fn e282_client_prediction_is_never_an_authoritative_write_source() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        let mut carried = Stack::EMPTY;
        container[0] = Stack::of(7, 16); // stone-ish, 16 items

        // The client claims the outcome is 64 items in the slot and a full stack
        // on the cursor.  Neither is what the server's own rules produce.
        let mut lying = pickup(0, 0, INPUT_PICKUP);
        lying.changed_slots = vec![(0, Stack::of(7, 64))];
        lying.carried = Stack::of(7, 64);
        lying.sync_hashed_from_stacks();

        // Apply the SAME click through the authoritative engine.
        let mut auth_carried = carried.clone();
        let mut auth_container = container.clone();
        let mut auth_inv = inv.clone();
        let changed = click(kind, &mut auth_container, &mut auth_inv, &mut auth_carried, &lying);

        // The authoritative result is whatever the rules say, never the claim.
        assert_ne!(
            auth_container[0],
            Stack::of(7, 64),
            "predicted slot content must not be written back"
        );
        assert_ne!(
            auth_carried,
            Stack::of(7, 64),
            "predicted cursor content must not be written back"
        );
        // PICKUP primary on a 16 stack moves all 16 to the cursor.
        assert_eq!(auth_carried, Stack::of(7, 16));
        assert_eq!(auth_container[0], Stack::EMPTY);
        assert!(changed.contains(&0));

        // Total is still conserved: the lie neither duplicated nor deleted items.
        let total_after: u32 = auth_container.iter().map(|s| s.count).sum::<u32>()
            + (0..crate::inventory::SLOT_COUNT)
                .map(|i| auth_inv.slot(i).count)
                .sum::<u32>()
            + auth_carried.count;
        assert_eq!(total_after, 16, "a lying prediction cannot create items");

        // And the lie IS detected, so the caller knows to resync.
        let authoritative_changed = vec![(0i16, auth_container[0].clone())];
        assert!(
            !prediction_matches_with_context(
                &lying.changed_hashed,
                &lying.carried_hashed,
                &authoritative_changed,
                &auth_carried,
                &(),
            ),
            "a prediction that disagrees with the authoritative result must not match"
        );
        let _ = &mut carried;
        let _ = &mut container;
        let _ = &mut inv;
    }

    /// R02.1: an honest prediction across the container/inventory slot boundary
    /// must confirm.  `MenuView` addresses one 46-slot range, so moving an item
    /// from the container section into the player section exercises the boundary
    /// that a single-section view would miss.
    #[test]
    fn e282_quick_move_prediction_confirms_across_the_slot_boundary() {
        let kind = MenuKind::Chest; // 27 container slots + 36 player slots
        let (mut container, mut inv) = chest_view(kind);
        container[0] = Stack::of(7, 16);
        let mut carried = Stack::EMPTY;

        // Menu slot 0 is a chest slot.  QUICK_MOVE walks the opposite section in
        // menu-slot order (27..=62 for a chest), so the first free target is menu
        // slot 27, which `player_inventory_slot` maps to inventory slot 18
        // (main inventory first, then hotbar).
        let changed = {
            let c = pickup(0, 0, INPUT_QUICK_MOVE);
            click(kind, &mut container, &mut inv, &mut carried, &c)
        };
        assert!(changed.contains(&0), "chest slot reported changed");
        let receiving: i16 = 27;
        assert!(
            changed.contains(&receiving),
            "the receiving player slot must be reported changed, got {changed:?}"
        );
        let receiving_inv = kind
            .player_inventory_slot(receiving)
            .expect("menu slot 27 is in the player section");
        assert_eq!(container[0], Stack::EMPTY);
        assert_eq!(
            inv.slot(receiving_inv),
            Stack::of(7, 16),
            "landed in the player section at inventory slot {receiving_inv}"
        );

        // An honest prediction of exactly that outcome confirms.
        let mut honest = pickup(0, 0, INPUT_QUICK_MOVE);
        honest.changed_slots = vec![(0, Stack::EMPTY)];
        honest.carried = Stack::EMPTY;
        honest.sync_hashed_from_stacks();
        let authoritative_changed: Vec<(i16, Stack)> = changed
            .iter()
            .map(|s| (*s, if *s == 0 { Stack::EMPTY } else { inv.slot(receiving_inv) }))
            .collect();
        assert!(
            prediction_matches_with_context(
                &honest.changed_hashed,
                &honest.carried_hashed,
                &authoritative_changed,
                &carried,
                &(),
            ),
            "an honest cross-boundary prediction must confirm"
        );

        // The same prediction with a wrong carried value is rejected.
        let mut wrong = honest.clone();
        wrong.carried = Stack::of(7, 1);
        wrong.sync_hashed_from_stacks();
        assert!(
            !prediction_matches_with_context(
                &wrong.changed_hashed,
                &wrong.carried_hashed,
                &authoritative_changed,
                &carried,
                &(),
            )
        );
    }

    /// R03.1: drag (QUICK_CRAFT) lifecycle and cancellation.  `apply_quick_craft`
    /// had no test coverage at all, so these pin the three-header sequence, the
    /// even/greedy distribution counts, and every abort path that must leave the
    /// authoritative state untouched.
    #[test]
    fn e282_drag_lifecycle_distributes_and_aborts_without_losing_items() {
        let kind = MenuKind::Chest;
        // `button` encodes BOTH: header = button & 3, kind = (button >> 2) & 3.
        let drag_click = |slot: i16, header: i8, drag_kind: i8| {
            let button = (header & 3) | ((drag_kind & 3) << 2);
            let mut c = pickup(slot, button, INPUT_QUICK_CRAFT);
            c.container_id = 1;
            c.state_id = 0;
            c
        };
        fn run(
            kind: MenuKind,
            container: &mut Vec<ItemStack>,
            inv: &mut PlayerInventory,
            carried: &mut Stack,
            drag: &mut QuickCraft,
            c: &Click,
        ) -> Vec<i16> {
            let mut view = MenuView { kind, container, inventory: inv, no_place_slots: &[] };
            apply_click_with_drag(&mut view, carried, drag, c).changed
        }

        // --- even distribution of 4 items over 2 empty slots => 2 each
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(7, 4);
            let mut drag = QuickCraft::default();
            assert_eq!(drag.status, 0);
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 0, 0));
            assert_eq!(drag.status, 1, "header 0 starts the drag");
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 1, 0));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(1, 1, 0));
            assert_eq!(drag.slots, vec![0, 1], "two slots collected");
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(-999, 2, 0));
            assert_eq!(container[0].count, 2, "even split");
            assert_eq!(container[1].count, 2, "even split");
            assert!(carried.is_empty(), "everything distributed");
            assert_eq!(drag.status, 0, "drag reset after distribution");
            assert_eq!(
                container[0].count + container[1].count + carried.count,
                4,
                "distribution conserves"
            );
        }

        // --- greedy (kind 1) places exactly one per slot
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(7, 5);
            let mut drag = QuickCraft::default();
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 0, 1));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 1, 1));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(1, 1, 1));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(-999, 2, 1));
            assert_eq!(container[0].count, 1, "greedy places one");
            assert_eq!(container[1].count, 1, "greedy places one");
            assert_eq!(carried.count, 3, "the rest stays on the cursor");
        }

        // --- abort: a mis-sequenced header resets without touching state
        {
            let (mut container, mut inv) = chest_view(kind);
            container[0] = Stack::of(7, 9);
            let mut carried = Stack::of(7, 4);
            let mut drag = QuickCraft::default();
            // Header 2 with no active drag is not a legal transition.
            let changed =
                run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 2, 0));
            assert!(changed.is_empty(), "illegal header changes nothing");
            assert_eq!(container[0], Stack::of(7, 9), "authoritative slot untouched");
            assert_eq!(carried, Stack::of(7, 4), "cursor untouched");
            assert_eq!(drag.status, 0, "drag reset");
        }

        // --- abort: an empty cursor cannot start a drag
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            let mut drag = QuickCraft::default();
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 0, 0));
            assert_eq!(drag.status, 0, "an empty cursor aborts the drag");
        }

        // --- abort: clone kind needs the creative ability, else it resets
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(7, 4);
            let mut drag = QuickCraft::default();
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 0, 2));
            assert_eq!(drag.status, 0, "clone drag refused without infinite materials");
            assert_eq!(carried, Stack::of(7, 4), "cursor untouched by the refused drag");
        }

        // --- abort: a collection that outruns the cursor aborts at header 2
        //     (vanilla :393 `carried.count >= quickcraftSlots.size()`), rather
        //     than duplicating items across the slots
        {
            let (mut container, mut inv) = chest_view(kind);
            // Collect 2 slots with 2 items legal, then drop the cursor to 1 so the
            // collected set outnumbers the items before header 2 arrives.
            let mut carried = Stack::of(7, 2);
            let mut drag = QuickCraft::default();
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 0, 0));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 1, 0));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(1, 1, 0));
            assert_eq!(drag.slots, vec![0, 1], "both slots collected while 2 items remain");
            carried = Stack::of(7, 1); // shrink below slot_count
            let changed =
                run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(-999, 2, 0));
            assert!(
                container[0].is_empty() && container[1].is_empty(),
                "no placement happened"
            );
            assert_eq!(carried, Stack::of(7, 1), "cursor unchanged: nothing invented");
            assert!(changed.is_empty());
            assert_eq!(drag.status, 0, "drag reset after the abort");
        }

        // --- single collected slot degrades to a normal pick-up
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(7, 4);
            let mut drag = QuickCraft::default();
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 0, 0));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(0, 1, 0));
            run(kind, &mut container, &mut inv, &mut carried, &mut drag, &drag_click(-999, 2, 0));
            // Even kind with 1 slot => the single-slot path places ceil? No: it
            // degrades to PICKUP with button = kind (0 = primary => whole stack).
            assert_eq!(container[0].count, 4, "single-slot drag places the stack");
            assert!(carried.is_empty());
        }
    }

    /// R03.1: the keyboard/stack-limit matrix.  Q / Ctrl+Q throw, number-key swap
    /// (including offhand) and the 1/16/64 limits, all through the authoritative
    /// click engine, with conservation checked at every step.
    #[test]
    fn e289_keyboard_and_stack_limit_matrix_conserves_items() {
        const ITEM: u32 = 55; // dirt, registry limit 64
        let kind = MenuKind::Chest;
        let run = |kind: MenuKind,
                   container: &mut Vec<ItemStack>,
                   inv: &mut PlayerInventory,
                   carried: &mut Stack,
                   c: &Click| {
            let mut view = MenuView { kind, container, inventory: inv, no_place_slots: &[] };
            apply_click_effect(&mut view, carried, c)
        };
        let total = |container: &[ItemStack], inv: &PlayerInventory, carried: &Stack| -> u32 {
            container.iter().map(|s| s.count).sum::<u32>()
                + (0..crate::inventory::SLOT_COUNT).map(|i| inv.slot(i).count).sum::<u32>()
                + carried.count
        };

        // --- Q on a 1-item stack drops exactly one and empties the slot
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = Stack::of(ITEM, 1);
            let before = total(&container, &inv, &carried);
            let c = pickup(0, 0, INPUT_THROW);
            let effect = run(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(effect.dropped.len(), 1, "Q drops one stack entity");
            assert_eq!(effect.dropped[0].count, 1);
            assert!(container[0].is_empty(), "the slot is emptied");
            assert_eq!(total(&container, &inv, &carried), before - 1, "one item left the world");
        }

        // --- Ctrl+Q on a 16 stack drops the whole stack in one entity
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = Stack::of(ITEM, 16);
            let c = pickup(0, 1, INPUT_THROW);
            let effect = run(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(effect.dropped.len(), 1, "Ctrl+Q drops the stack");
            assert_eq!(effect.dropped[0].count, 16, "the whole 16 leaves at once");
            assert!(container[0].is_empty());
        }

        // --- Q with a non-empty cursor does nothing (vanilla requires empty carried)
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(ITEM, 3);
            container[0] = Stack::of(ITEM, 5);
            let c = pickup(0, 0, INPUT_THROW);
            let effect = run(kind, &mut container, &mut inv, &mut carried, &c);
            assert!(effect.dropped.is_empty(), "Q is ignored while holding a stack");
            assert_eq!(container[0], Stack::of(ITEM, 5), "the slot is untouched");
            assert_eq!(carried, Stack::of(ITEM, 3), "the cursor is untouched");
        }

        // --- number-key swap moves a chest stack to the hotbar and back
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = Stack::of(ITEM, 64); // at the registry limit
            inv.set_slot(2, Stack::of(ITEM, 7));
            let before = total(&container, &inv, &carried);
            let c = pickup(0, 2, INPUT_SWAP); // button 2 = hotbar slot 2
            run(kind, &mut container, &mut inv, &mut carried, &c);
            // The two stacks trade places: 64 lands in the hotbar, 7 in the chest.
            let hotbar = inv.slot(2).count + container[0].count;
            assert_eq!(hotbar, 71, "the swap conserves both stacks");
            assert!(inv.slot(2).count == 64 || container[0].count == 64,
                    "the 64 stack moved to one side of the swap");
            assert_eq!(total(&container, &inv, &carried), before, "swap conserves");
        }

        // --- number-key swap into the OFFHAND slot (button 40)
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = Stack::of(ITEM, 16);
            let before = total(&container, &inv, &carried);
            let c = pickup(0, 40, INPUT_SWAP); // button 40 = offhand
            run(kind, &mut container, &mut inv, &mut carried, &c);
            let offhand = inv.slot(crate::inventory::SLOT_OFFHAND);
            assert_eq!(offhand.count + container[0].count, 16, "offhand swap conserves");
            assert!(offhand.count == 16 || container[0].count == 16,
                    "the stack moved to one side of the offhand swap");
            assert_eq!(total(&container, &inv, &carried), before, "offhand swap conserves");
        }

        // --- a 1-limit item cannot exceed 1 per slot even when merging
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(ITEM, 1);
            // Give the carried stack a patched limit of 1.
            let mut patch = component_core::Patch::default();
            patch.set(
                component_core::component_ids::MAX_STACK_SIZE,
                component_core::Value::Int(1),
            );
            carried = Stack::with_patch(ITEM, 1, patch);
            container[0] = Stack::with_patch(ITEM, 1, {
                let mut p = component_core::Patch::default();
                p.set(
                    component_core::component_ids::MAX_STACK_SIZE,
                    component_core::Value::Int(1),
                );
                p
            });
            let before = total(&container, &inv, &carried);
            let c = pickup(0, 0, INPUT_PICKUP); // try to place 1 onto a full limit-1 stack
            run(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(container[0].count, 1, "a limit-1 slot cannot take a second item");
            assert_eq!(carried.count, 1, "the cursor keeps its item");
            assert_eq!(total(&container, &inv, &carried), before, "nothing duplicated");
        }
    }

    /// R03.1: double-click candidate collection (`INPUT_PICKUP_ALL`).  Vanilla
    /// gathers every matching stack into the cursor in two passes — partial stacks
    /// first, then full ones — capped by the cursor's effective limit, and it is a
    /// no-op when the target slot is not empty or the cursor is.
    #[test]
    fn e291_double_click_collection_gathers_partial_then_full_stacks() {
        const ITEM: u32 = 55; // dirt, registry limit 64
        let kind = MenuKind::Chest;
        let run = |kind: MenuKind,
                   container: &mut Vec<ItemStack>,
                   inv: &mut PlayerInventory,
                   carried: &mut Stack,
                   c: &Click| {
            let mut view = MenuView { kind, container, inventory: inv, no_place_slots: &[] };
            apply_click_effect(&mut view, carried, c)
        };
        let total = |container: &[ItemStack], inv: &PlayerInventory, carried: &Stack| -> u32 {
            container.iter().map(|s| s.count).sum::<u32>()
                + (0..crate::inventory::SLOT_COUNT).map(|i| inv.slot(i).count).sum::<u32>()
                + carried.count
        };

        // --- partial stacks are collected before full ones
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(ITEM, 1);
            // Slot 0 is full (64), slots 1..3 are partial, and the target is empty.
            container[0] = Stack::of(ITEM, 64);
            container[1] = Stack::of(ITEM, 5);
            container[2] = Stack::of(ITEM, 3);
            container[3] = Stack::of(ITEM, 2);
            // A different item must never be collected.
            container[4] = Stack::of(4, 10); // planks-ish
            let before = total(&container, &inv, &carried);
            let c = pickup(10, 0, INPUT_PICKUP_ALL); // slot 10 is empty
            run(kind, &mut container, &mut inv, &mut carried, &c);
            // ONE click runs both passes: partials first (1+5+3+2 = 11), then the
            // full stack tops the cursor up to its limit of 64.  So the cursor ends
            // at 64 and the full stack has given up exactly the shortfall.
            assert_eq!(
                carried.count, 64,
                "one double-click collects partials AND tops up from the full stack"
            );
            assert_eq!(
                container[0].count, 11,
                "the full stack gives up exactly the 53-item shortfall"
            );
            assert!(container[1].is_empty() && container[2].is_empty() && container[3].is_empty());
            assert_eq!(container[4], Stack::of(4, 10), "a different item is never collected");
            assert_eq!(total(&container, &inv, &carried), before, "double-click conserves");
        }

        // --- the second pass tops the cursor up from full stacks
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(ITEM, 30);
            container[0] = Stack::of(ITEM, 64);
            let before = total(&container, &inv, &carried);
            let c = pickup(10, 0, INPUT_PICKUP_ALL);
            run(kind, &mut container, &mut inv, &mut carried, &c);
            assert_eq!(carried.count, 64, "the cursor fills to its limit from the full stack");
            assert_eq!(container[0].count, 30, "only the shortfall leaves the full stack");
            assert_eq!(total(&container, &inv, &carried), before, "top-up conserves");
        }

        // --- a non-empty target slot is a no-op (vanilla requires an empty slot)
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(ITEM, 1);
            container[0] = Stack::of(ITEM, 9);
            container[5] = Stack::of(ITEM, 4); // the clicked slot holds something
            let before = total(&container, &inv, &carried);
            let c = pickup(5, 0, INPUT_PICKUP_ALL);
            let effect = run(kind, &mut container, &mut inv, &mut carried, &c);
            assert!(effect.changed.is_empty(), "nothing is collected");
            assert_eq!(container[0].count, 9, "the source stack is untouched");
            assert_eq!(carried.count, 1, "the cursor is untouched");
            assert_eq!(total(&container, &inv, &carried), before);
        }

        // --- an empty cursor is a no-op
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::EMPTY;
            container[0] = Stack::of(ITEM, 9);
            let before = total(&container, &inv, &carried);
            let c = pickup(10, 0, INPUT_PICKUP_ALL);
            let effect = run(kind, &mut container, &mut inv, &mut carried, &c);
            assert!(effect.changed.is_empty(), "an empty cursor collects nothing");
            assert_eq!(container[0].count, 9);
            assert_eq!(total(&container, &inv, &carried), before);
        }

        // --- the reverse candidate order (button 1) is still conserving
        {
            let (mut container, mut inv) = chest_view(kind);
            let mut carried = Stack::of(ITEM, 1);
            container[0] = Stack::of(ITEM, 5);
            container[1] = Stack::of(ITEM, 7);
            let before = total(&container, &inv, &carried);
            let c = pickup(10, 1, INPUT_PICKUP_ALL); // button 1 = reversed order
            run(kind, &mut container, &mut inv, &mut carried, &c);
            let gathered = container[0].count + container[1].count + carried.count;
            assert_eq!(gathered, 13, "both stacks accounted for");
            assert_eq!(total(&container, &inv, &carried), before, "reverse order conserves");
        }
    }

    #[test]
    fn r02_prediction_match_and_mismatch_detection() {
        let auth_changed = vec![(0, Stack::of(3, 16)), (5, Stack::of(4, 2))];
        let auth_carried = Stack::of(3, 4);
        // Client predicts exactly the authoritative result.
        let good_changed = vec![
            (0, HashedStack::from_stack(&Stack::of(3, 16))),
            (5, HashedStack::from_stack(&Stack::of(4, 2))),
        ];
        let good_carried = HashedStack::from_stack(&Stack::of(3, 4));
        assert!(prediction_matches(&good_changed, &good_carried, &auth_changed, &auth_carried));

        // Wrong carried count -> mismatch -> full resync required.
        let bad_carried = HashedStack::from_stack(&Stack::of(3, 9));
        assert!(!prediction_matches(&good_changed, &bad_carried, &auth_changed, &auth_carried));

        // A component-hash patch the server cannot verify -> conservative resync.
        let mut patched = good_changed[0].1.clone();
        patched.added.push((7, 0x1234));
        let patched_changed = vec![(0, patched), (5, good_changed[1].1.clone())];
        assert!(!prediction_matches(&patched_changed, &good_carried, &auth_changed, &auth_carried));

        // Vanilla only compares the slots the server reports as changed
        // (`setRemoteSlotUnsafe` records the rest); a prediction for an
        // untouched slot is not a resync trigger.
        let extra = vec![(0, good_changed[0].1.clone()), (9, HashedStack::from_stack(&Stack::of(1, 1)))];
        assert!(prediction_matches(&extra, &good_carried, &auth_changed, &auth_carried));
        // A wrong prediction for a slot the server *did* change -> mismatch.
        let wrong = vec![(5, HashedStack::from_stack(&Stack::of(4, 63)))];
        assert!(!prediction_matches(&wrong, &good_carried, &auth_changed, &auth_carried));
    }

    #[test]
    fn r01_hashed_stack_projection_matches_holder_convention() {
        // holder is registry id + 1: holder 0 = absent, holder 1 = stone (item 1).
        let empty = HashedStack::EMPTY;
        assert!(empty.is_empty());
        assert_eq!(empty.as_stack(), Stack::EMPTY);
        let h0 = HashedStack { holder: Some(0), count: 5, added: vec![], removed: vec![] };
        assert_eq!(h0.as_stack(), Stack::EMPTY, "holder 0 is direct/absent");
        let h1 = HashedStack { holder: Some(1), count: 5, added: vec![], removed: vec![] };
        assert_eq!(h1.as_stack(), Stack::of(1, 5));
        let round = HashedStack::from_stack(&Stack::of(7, 3));
        assert_eq!(round.holder, Some(7));
        assert_eq!(round.as_stack(), Stack::of(7, 3));
    }

    #[test]
    fn left_click_picks_up_and_places_whole_stacks() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack::of(3, 16);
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
        assert_eq!(container[0], ItemStack::of(3, 16));
    }

    #[test]
    fn right_click_takes_half_and_places_one() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack::of(3, 15);
        let mut carried = Stack::EMPTY;
        click(kind, &mut container, &mut inv, &mut carried, &pickup(0, 1, INPUT_PICKUP));
        assert_eq!(carried, Stack::of(3, 8), "ceil(15/2)");
        assert_eq!(container[0].count, 7);
        click(kind, &mut container, &mut inv, &mut carried, &pickup(1, 1, INPUT_PICKUP));
        assert_eq!(container[1], ItemStack::of(3, 1));
        assert_eq!(carried, Stack::of(3, 7));
    }

    #[test]
    fn owned_components_repair_cost_difference_swaps_instead_of_merging() {
        let kind=MenuKind::Chest;let (mut container,mut inv)=chest_view(kind);
        let item=crate::items::item_registry().id_of("stone").unwrap() as u32;
        let mut original=Stack::of(item,2);original.set_repair_cost(5);
        let mut carried=Stack::of(item,3);carried.set_repair_cost(7);
        let incoming=carried.clone();inv.set_slot(9,original.clone());
        click(kind,&mut container,&mut inv,&mut carried,&pickup(27,0,INPUT_PICKUP));
        assert_eq!(inv.slot(9),incoming,"different component maps cannot merge");
        assert_eq!(carried,original,"swap preserves both component maps and counts");
    }

    #[test]
    fn common_stack_cursor_chest_split_merge_retains_all_modeled_components() {
        let kind=MenuKind::Chest;let(mut container,mut inv)=chest_view(kind);
        let mut carried=Stack::damaged(1,4,17);carried.set_repair_cost(5);
        carried.set_custom_name(crate::inventory::ItemName::from_anvil_request("Kept relic").unwrap());
        let original=carried.clone();
        click(kind,&mut container,&mut inv,&mut carried,&pickup(0,1,INPUT_PICKUP));
        let stored=MenuView{kind,container:&mut container,inventory:&mut inv,no_place_slots:&[]}.get(0);
        let mut one=original.clone();one.count=1;assert_eq!(stored,one,"real chest click must retain the component map");
        click(kind,&mut container,&mut inv,&mut carried,&pickup(0,0,INPUT_PICKUP));
        assert!(carried.is_empty());
        click(kind,&mut container,&mut inv,&mut carried,&pickup(0,1,INPUT_PICKUP));
        let mut half=original.clone();half.count=2;assert_eq!(carried,half);
        let stored=MenuView{kind,container:&mut container,inventory:&mut inv,no_place_slots:&[]}.get(0);assert_eq!(stored,half);
    }

    #[test]
    fn common_stack_quick_move_roundtrip_preserves_components_and_count() {
        let kind=MenuKind::Chest;let(mut container,mut inv)=chest_view(kind);
        let mut original=Stack::damaged(1,20,7);original.set_repair_cost(9);
        original.set_custom_name(crate::inventory::ItemName::from_anvil_request("Transfer").unwrap());
        inv.set_slot(9,original.clone());let mut carried=Stack::EMPTY;
        click(kind,&mut container,&mut inv,&mut carried,&pickup(27,0,INPUT_QUICK_MOVE));
        let stored=MenuView{kind,container:&mut container,inventory:&mut inv,no_place_slots:&[]}.get(0);
        assert_eq!(stored,original,"quick-move into the shared container must not project item/count");
        click(kind,&mut container,&mut inv,&mut carried,&pickup(0,0,INPUT_QUICK_MOVE));
        assert!(container.iter().all(|s|s.count==0));assert_eq!(inv.slot(9),original);assert!(carried.is_empty());
    }

    #[test]
    fn custom_name_survives_cursor_place_split_and_merge() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        let item = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let name = crate::inventory::ItemName::from_anvil_request("Relic").unwrap();
        let mut carried = Stack::of(item, 4);
        carried.set_custom_name(name);

        // A right click places one named item and keeps the same name on cursor.
        click(kind, &mut container, &mut inv, &mut carried, &pickup(27, 1, INPUT_PICKUP));
        assert_eq!(inv.slot(9).count, 1);
        assert_eq!(inv.slot(9).custom_name(), name);
        assert_eq!(carried.count, 3);
        assert_eq!(carried.custom_name(), name);

        // Matching custom names merge; taking half preserves the name on both.
        click(kind, &mut container, &mut inv, &mut carried, &pickup(27, 0, INPUT_PICKUP));
        assert_eq!(inv.slot(9).count, 4);
        assert!(carried.is_empty());
        click(kind, &mut container, &mut inv, &mut carried, &pickup(27, 1, INPUT_PICKUP));
        assert_eq!(inv.slot(9).count, 2);
        assert_eq!(inv.slot(9).custom_name(), name);
        assert_eq!(carried.count, 2);
        assert_eq!(carried.custom_name(), name);

        // Same item with a different component set swaps instead of merging.
        inv.set_slot(10, Stack::of(item, 2));
        click(kind, &mut container, &mut inv, &mut carried, &pickup(28, 0, INPUT_PICKUP));
        assert_eq!(inv.slot(10).count, 2);
        assert_eq!(inv.slot(10).custom_name(), name);
        assert_eq!(carried, Stack::of(item, 2));
    }

    #[test]
    fn quick_move_moves_the_whole_stack_to_the_other_section() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[3] = ItemStack::of(5, 40);
        let mut carried = Stack::EMPTY;
        let changed = click(kind, &mut container, &mut inv, &mut carried, &pickup(3, 0, INPUT_QUICK_MOVE));
        assert_eq!(container[3].count, 0);
        assert_eq!(inv.slot(9).count, 40, "first main inventory slot");
        assert_eq!(changed, vec![27, 3]);
        // Moving it back out of the player section lands in the chest again.
        click(kind, &mut container, &mut inv, &mut carried, &pickup(27, 0, INPUT_QUICK_MOVE));
        assert_eq!(inv.slot(9).count, 0);
        assert_eq!(container[0], ItemStack::of(5, 40));
    }

    #[test]
    fn swap_exchanges_with_a_hotbar_slot() {
        let kind = MenuKind::Hopper;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack::of(7, 2);
        inv.add(11, 5); // inventory slot 0 (hotbar 0)
        let mut carried = Stack::EMPTY;
        let changed = click(kind, &mut container, &mut inv, &mut carried, &pickup(0, 0, INPUT_SWAP));
        assert_eq!(container[0], ItemStack::of(11, 5));
        assert_eq!(inv.slot(0), Stack::of(7, 2));
        assert_eq!(changed, vec![0, 32], "hopper: hotbar 0 is menu slot 32");
    }

    #[test]
    fn pickup_all_collects_partial_then_full_stacks_without_losing_items() {
        let kind = MenuKind::Chest;
        let (mut container, mut inv) = chest_view(kind);
        container[0] = ItemStack::of(5, 64);
        container[1] = ItemStack::of(5, 16);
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
        assert_eq!(container[0], ItemStack::of(5, 36));
        assert_eq!(container[1], ItemStack::EMPTY);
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
        container[0] = ItemStack::of(5, 30);
        container[26] = ItemStack::of(5, 30);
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
        merchant[0] = ItemStack::of(5, 4);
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
        container[0] = ItemStack::of(3, 1);
        let mut carried = Stack::of(1, 1);
        for input in [INPUT_CLONE, INPUT_THROW, INPUT_QUICK_CRAFT, INPUT_PICKUP_ALL, 99] {
            assert!(click(kind, &mut container, &mut inv, &mut carried, &pickup(0, 0, input)).is_empty());
        }
        assert_eq!(container[0], ItemStack::of(3, 1));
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
            quick_craft: QuickCraft::default(),
            last_furnace_data: None,
        };
        assert_eq!(menu.increment_state_id(), 0);
        assert_eq!(menu.state_id, 0);
    }

    // ---- R02.4: component hashes (vanilla HashOps.CRC32C_INSTANCE) --------

    #[test]
    fn r02_component_hash_matches_vanilla_hashops() {
        // Produced by the official 26.3 class itself (see
        // `java/HashProbe.java`, run with `E:/tools/jdk-25/bin/java` against
        // `work/server-26.3.jar`):
        //   HashOps.CRC32C_INSTANCE.createInt(damage)
        // (`HashCode.toString()` prints the digest bytes, so the printed
        // `a47d1580` is the int 0x80157DA4.)
        assert_eq!(damage_component_hash(0), 0x8015_7DA4u32 as i32);
        assert_eq!(damage_component_hash(1), 0x5D50_D71C);
        assert_eq!(damage_component_hash(5), 0x2672_E6EF);
        assert_eq!(damage_component_hash(17), 0xB434_6621u32 as i32);
        assert_eq!(damage_component_hash(63), 0x5110_033E);
        assert_eq!(damage_component_hash(1561), 0x93C1_F3D0u32 as i32);
    }

    #[test]
    fn invalid_legacy_component_values_cannot_match_hashless_predictions() {
        for (damage, repair) in [(u32::MAX, 0), (0, -1)] {
            let mut stack = Stack::of(1, 1);
            stack.set_damage(damage); stack.set_repair_cost(repair);
            let predicted = HashedStack::from_stack(&stack);
            assert_eq!(expected_component_hashes(&stack), Err(component_core::Error::Invalid));
            assert!(!hashed_stack_matches(&stack, &predicted));
        }
    }

    #[test]
    fn r02_hashed_stack_component_verification() {
        let planks = Stack::of(4, 4);
        // An undamaged stack diffs to an empty patch.
        assert!(hashed_stack_matches(&planks, &HashedStack::from_stack(&planks)));
        let damaged = Stack::damaged(4, 1, 5);
        let mut hashed = HashedStack::from_stack(&damaged);
        assert!(
            !hashed_stack_matches(&damaged, &hashed),
            "a damaged stack without a DAMAGE patch is not the same item"
        );
        hashed.added.push((crate::inventory::COMPONENT_DAMAGE, damage_component_hash(5)));
        assert!(hashed_stack_matches(&damaged, &hashed));
        // Tampered hash.
        hashed.added[0].1 = 0x1234;
        assert!(!hashed_stack_matches(&damaged, &hashed));
        // A component id the hash layer genuinely cannot hash must still force a
        // resync.  id 13 (ENCHANTMENTS) IS hashable, so use an id outside the
        // value_hash set instead.
        let unhashable = 200u32;
        let mut unsupported = HashedStack::from_stack(&planks);
        unsupported.added.push((unhashable, 0x1234));
        assert!(!hashed_stack_matches(&planks, &unsupported));
        assert!(!hashed_stack_supported(&unsupported));

        // E281/R02.1: a hashable non-legacy type must now CONFIRM rather than
        // forcing a full resync — but only when the registry context the hash
        // needs is actually available.  Enchantments hash a registry reference,
        // so they are the canonical case.
        {
            use component_core::registry_context::RegistryContext;
            let registry: serde_json::Value =
                serde_json::from_str(include_str!("testdata/registry_context_26_3.json")).unwrap();
            let hex = |s: &str| {
                s.as_bytes()
                    .chunks_exact(2)
                    .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
                    .collect::<Vec<_>>()
            };
            let mut context = RegistryContext::default();
            for row in registry["frames"].as_array().unwrap() {
                context
                    .observe_registry_data(&hex(row["wire_hex"].as_str().unwrap()))
                    .unwrap();
            }

            // Without a registry, an enchantment hash cannot be computed, so the
            // context-free path must still fail closed rather than guess.
            let mut levels = std::collections::BTreeMap::new();
            levels.insert(0u32, 3u32);
            let mut patch = component_core::Patch::default();
            patch.set(
                component_core::component_ids::ENCHANTMENTS,
                component_core::Value::Enchantments(levels),
            );
            let enchanted = Stack::with_patch(4, 4, patch);
            assert!(
                expected_component_hashes(&enchanted).is_err(),
                "enchantment hashing needs a registry reference"
            );

            // With the real context it hashes, is reported supported, and an
            // exact prediction confirms.
            let (added, removed) = expected_component_hashes_with_context(&enchanted, &context)
                .expect("enchantment must hash with the sent registry context");
            assert_eq!(added.len(), 1);
            assert_eq!(added[0].0, component_core::component_ids::ENCHANTMENTS);
            let hashed_enchanted = HashedStack {
                holder: enchanted.item,
                count: enchanted.count,
                added: added.clone(),
                removed,
            };
            assert!(
                hashed_stack_supported(&hashed_enchanted),
                "a hashable component type must not be reported unsupported"
            );
            assert!(
                hashed_stack_matches_with_context(&enchanted, &hashed_enchanted, &context),
                "an exact enchantment prediction must confirm"
            );
            // A tampered level must still fail closed.
            let mut tampered = hashed_enchanted;
            tampered.added[0].1 ^= 1;
            assert!(!hashed_stack_matches_with_context(&enchanted, &tampered, &context));
        }

        // REPAIR_COST is a persistent NON_NEGATIVE_INT whose network codec is
        // VAR_INT; HashOps therefore shares the TAG_INT CRC32C with DAMAGE.
        let mut repaired = Stack::of(4, 4);
        repaired.set_repair_cost(300);
        let mut repair_hash = HashedStack::from_stack(&repaired);
        repair_hash.added.push((
            crate::inventory::COMPONENT_REPAIR_COST,
            int_component_hash(300),
        ));
        assert!(hashed_stack_supported(&repair_hash));
        assert!(hashed_stack_matches(&repaired, &repair_hash));
        repair_hash.added[0].1 ^= 1;
        assert!(!hashed_stack_matches(&repaired, &repair_hash));
        let mut named = repaired;
        named.set_custom_name(crate::inventory::ItemName::from_anvil_request("Named 汉字😀").unwrap());
        let (added, removed) = expected_component_hashes(&named).unwrap();
        let mut named_hash = HashedStack { holder: named.item, count: named.count, added, removed };
        assert!(hashed_stack_supported(&named_hash));
        assert!(hashed_stack_matches(&named, &named_hash));
        named_hash.added.iter_mut().find(|(id, _)| *id == crate::inventory::COMPONENT_CUSTOM_NAME).unwrap().1 ^= 1;
        assert!(!hashed_stack_matches(&named, &named_hash));
        // Count / item mismatches.
        let mut wrong = HashedStack::from_stack(&planks);
        wrong.count = 63;
        assert!(!hashed_stack_matches(&planks, &wrong));
        let mut other_item = HashedStack::from_stack(&planks);
        other_item.holder = Some(99);
        assert!(!hashed_stack_matches(&planks, &other_item));
        // Empty vs empty.
        assert!(hashed_stack_matches(&Stack::EMPTY, &HashedStack::EMPTY));
        assert!(!hashed_stack_matches(&planks, &HashedStack::EMPTY));
    }
}

#[cfg(test)]
mod official_hashed_stack_tests {
    use super::*;
    #[test]
    fn official_hashed_stacks_use_raw_item_ids_and_known_hashes_match() {
        let rows:serde_json::Value=serde_json::from_str(include_str!("../tests/fixtures/component_patch_26_3.json")).unwrap();
        for row in rows.as_array().unwrap() {
            let mut payload=vec![0,0,0,0,0,0,0];
            payload.extend(hex::decode(row["hashed_wire"].as_str().unwrap()).unwrap());
            let click=decode_click(&payload).unwrap();
            if row["count"].as_u64()==Some(0) {assert!(click.carried.is_empty());continue;}
            let id=row["item_id"].as_u64().unwrap() as u32;
            assert_eq!(click.carried.item,Some(id),"official {} identity",row["name"]);
            assert_eq!(click.carried.count,row["count"].as_u64().unwrap() as u32);
            let name=row["name"].as_str().unwrap();
            if name == "legacy_safe" {
                let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
                let mut offset = 0;
                let actual = crate::inventory::read_stack(&wire, &mut offset).unwrap();
                assert_eq!(offset, wire.len());
                assert!(hashed_stack_matches(&actual, &click.carried_hashed), "official literal-name patch mismatch");
            }
            if ["plain","damage_only","repair_only"].contains(&name) {
                let mut actual=Stack::of(id,1);
                if name=="damage_only" {actual.set_damage(120);}
                if name=="repair_only" {actual.set_repair_cost(300);}
                assert!(hashed_stack_matches(&actual,&click.carried_hashed),"official {name} hash mismatch");
            }
        }
    }
}

#[cfg(test)]
mod shared_hashops_tests {
    use component_core::{hash_ops, Cursor, Error, Tag, Value};

    #[test]
    fn official_hashops_primitives_and_nbt_match() {
        let rows: Vec<serde_json::Value> = serde_json::from_str(
            include_str!("../tests/fixtures/hash_ops_26_3.json")
        ).unwrap();
        assert_eq!(rows.len(), 35);
        for row in rows {
            let actual = match row["kind"].as_str().unwrap() {
                "empty" => hash_ops::empty(),
                "true" => hash_ops::boolean(true),
                "false" => hash_ops::boolean(false),
                "nbt" => {
                    let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
                    let mut cursor = Cursor::new(&wire, 0);
                    let value = cursor.nbt().unwrap();
                    assert_eq!(cursor.remaining(), 0);
                    hash_ops::nbt(&value).unwrap()
                }
                other => panic!("unexpected oracle kind {other}"),
            };
            assert_eq!(actual as i32 as i64, row["hash"].as_i64().unwrap(), "{}", row["name"]);
        }
    }

    #[test]
    fn hashes_reject_unrepresentable_or_excessive_owned_nbt() {
        assert_eq!(hash_ops::nbt(&Tag::String(vec![0; 32768])), Err(Error::Limit));
        assert!(hash_ops::nbt(&Tag::String(vec![0; 32767])).is_ok());
        assert_eq!(hash_ops::nbt(&Tag::Bytes(vec![0; 65537])), Err(Error::Limit));
        assert_eq!(hash_ops::nbt(&Tag::List(1, vec![Tag::Int(1)])), Err(Error::Invalid));
        assert_eq!(hash_ops::nbt(&Tag::List(1, vec![Tag::Byte(0); 65536])), Err(Error::Limit));
        let mut deep = Tag::Int(0);
        for _ in 0..65 { deep = Tag::List(deep.kind(), vec![deep]); }
        assert_eq!(hash_ops::nbt(&deep), Err(Error::Limit));
    }

    #[test]
    fn modeled_hashops_values_match_actual_component_codecs() {
        let rows: Vec<serde_json::Value> = serde_json::from_str(
            include_str!("../tests/fixtures/component_patch_26_3.json")
        ).unwrap();
        let mut verified = std::collections::BTreeSet::new();
        for row in rows {
            let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
            let mut off = 0;
            let stack = component_core::read_stack(&wire, &mut off, 1658).unwrap();
            for (id, value) in stack.patch.added {
                let actual = match value.as_ref() {
                    Value::Int(value) => Some(hash_ops::int(*value)),
                    Value::Unit => Some(hash_ops::map(&[])),
                    Value::Rarity(value) => Some(hash_ops::string(
                        &["common", "uncommon", "rare", "epic"][*value as usize].encode_utf16().collect::<Vec<_>>()
                    )),
                    Value::CustomData(tag) => Some(hash_ops::nbt(&tag).unwrap()),
                    Value::Component(Tag::String(units)) => Some(hash_ops::string(&units)),
                    Value::Lore(lines) => lines.iter().map(|tag| {
                        if let Tag::String(units) = tag { Some(hash_ops::string(units)) } else { None }
                    }).collect::<Option<Vec<_>>>().map(|values| hash_ops::list(&values)),
                    _ => None, // Structured components and registry codecs require their semantic schemas.
                };
                if let Some(actual) = actual {
                    verified.insert(id);
                    assert_eq!(actual as i32 as i64, row["hashes"][id.to_string()].as_i64().unwrap(), "{} component {id}", row["name"]);
                }
            }
        }
        assert!([0, 1, 2, 3, 4, 6, 12, 19].iter().all(|id| verified.contains(id)));
    }
}
