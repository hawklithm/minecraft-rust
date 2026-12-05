//! Player inventory + hotbar runtime (E66).
//!
//! Evidence (`work/jadx-out/sources`, 26.3):
//!  - `Inventory.java:34-37` `INVENTORY_SIZE = 36` (0..8 hotbar, 9..35 main),
//!    `SELECTION_SIZE = 9`, `SLOT_OFFHAND = 40`, `getSelectionSize() = 9`.
//!  - `InventoryMenu.java:52-58`: container 0 slot order is
//!    `0` = crafting result, `1..5` = crafting grid, `5..8` = armor (39..36),
//!    `9..36` = main inventory (9..35), `36..45` = hotbar (0..8),
//!    `45` = offhand (40) — i.e. **menu slot m maps to inventory slot**
//!    `m <= 35 ? m : (m <= 44 ? m - 36 : 40)` for the 36+offhand part we model.
//!  - `ItemStack.java:189-214` `OPTIONAL_STREAM_CODEC`: `[VarInt count]`, `0` =
//!    empty, else `Item.STREAM_CODEC` (raw registry id as VarInt) then
//!    `DataComponentPatch.STREAM_CODEC` = `[VarInt added][VarInt removed]`
//!    (`DataComponentPatch.java:73-92`, both `0` for a plain stack).
//!  - `ClientboundContainerSetContentPacket` (CB 19):
//!    `[CONTAINER_ID VarInt][VarInt stateId][OPTIONAL_LIST items][OPTIONAL carried]`;
//!    `ClientboundContainerSetSlotPacket` (CB 21):
//!    `[CONTAINER_ID][VarInt stateId][short slot][OPTIONAL item]`;
//!    `ByteBufCodecs.CONTAINER_ID = VarInt` (`ByteBufCodecs.java:258-268`).
//!  - `ClientboundSetHeldSlotPacket` (CB 96) = `[VarInt slot]`;
//!    `ServerboundSetCarriedItemPacket` (SB 47) = `[short slot]`
//!    (`ServerGamePacketListenerImpl.java:1565-1576` validates
//!    `0 <= slot < Inventory.getSelectionSize()`).
//!  - `Item.java:133-134` `DEFAULT_MAX_STACK_SIZE = 64`.
//!
//! Scope (ledger E66): the 36 main/hotbar slots + the offhand slot are modelled.
//! Armor slots (36..39), body armor (41) and saddle (42) are not — they are sent
//! as empty menu slots so the client's slot numbering still matches vanilla.
//! Container *clicking* (chest/hopper windows, SB 17/18) is E67.

use crate::protocol as p;

/// `Inventory.INVENTORY_SIZE`.
pub const INVENTORY_SIZE: usize = 36;
/// `Inventory.SELECTION_SIZE`.
pub const SELECTION_SIZE: usize = 9;
/// `Inventory.SLOT_OFFHAND`.
pub const SLOT_OFFHAND: usize = 40;
/// Slots the runtime keeps: 0..35 inventory + 40 offhand.
pub const SLOT_COUNT: usize = 41;
/// `Inventory#getFreeSlot` scans `this.items` only, and `items` is
/// `NonNullList.withSize(36, ...)`.  So an *empty* slot can never be the
/// offhand (40) or one of the four armour slots (36..39), even though those are
/// reachable through `getItem` via `EQUIPMENT_SLOT_MAPPING`.
pub const MAIN_SLOT_COUNT: usize = INVENTORY_SIZE;
/// First armour slot: `EquipmentSlot.FEET.getIndex(36)` (`Inventory.java:40`).
pub const SLOT_ARMOR_FIRST: usize = 36;
/// Last armour slot: `EquipmentSlot.HEAD.getIndex(36)`.
pub const SLOT_ARMOR_LAST: usize = 39;
/// `InventoryMenu` slot count for container id 0 (0..45).
pub const MENU_SLOTS: usize = 46;
/// `Item.DEFAULT_MAX_STACK_SIZE`.
pub const DEFAULT_MAX_STACK_SIZE: u32 = 64;

/// `ItemStack#getMaxStackSize()` = `DataComponents.MAX_STACK_SIZE` of the item
/// (26.3: tools/armor 1, eggs/snowballs/ender pearls/buckets 16, ...). The
/// registry value comes from `Items.java` through `gen_items_data.py`.
pub fn max_stack_size(item: u32) -> u32 {
    crate::items::item_registry()
        .by_id(item as usize)
        .map(|entry| entry.max_stack_size as u32)
        .unwrap_or(DEFAULT_MAX_STACK_SIZE)
        .clamp(1, 99)
}
/// `ItemEntity` pickup delay in ticks (`ItemEntity.java`: `pickupDelay = 10`).
pub const DEFAULT_PICKUP_DELAY_TICKS: u32 = 10;
/// `Entity#setDefaultPickUpDelay()` — `ItemEntity#DEFAULT_PICKUP_DELAY` is 10.
pub const INFINITE_PICKUP_DELAY_TICKS: u32 = 32_767;
/// `LivingEntity#createItemStackToDrop` calls `entity.setPickUpDelay(40)`, so a
/// player-dropped item (death drop, thrown item, menu remainder) waits 40 ticks
/// rather than the 10-tick default.
pub const PLAYER_DROP_PICKUP_DELAY_TICKS: u32 = 40;
pub const ITEM_ENTITY_LIFETIME_TICKS: u32 = 6_000;
/// Kept for existing probe/test callers; this is the spawnAtLocation default.
pub const PICKUP_DELAY_TICKS: u32 = DEFAULT_PICKUP_DELAY_TICKS;
/// Player inventory container id (`InventoryMenu.CONTAINER_ID` is 0).
pub const PLAYER_CONTAINER_ID: u32 = 0;

/// `DataComponents.DAMAGE` registry id (`data_components.rs`; E71).
pub const COMPONENT_DAMAGE: u32 = component_core::component_ids::DAMAGE;
/// `DataComponents.CUSTOM_NAME` registry id (`data_components.rs`).
pub const COMPONENT_CUSTOM_NAME: u32 = component_core::component_ids::CUSTOM_NAME;
/// `DataComponents.REPAIR_COST` registry id (`data_components.rs`).
pub const COMPONENT_REPAIR_COST: u32 = component_core::component_ids::REPAIR_COST;

/// `AnvilMenu.MAX_NAME_LENGTH` is 50 UTF-16 code units. `StringUtil.filterText`
/// removes chars below U+0020, DEL, and section sign before applying the limit.
/// The largest valid UTF-8 representation is 150 bytes (50 three-byte BMP chars).
pub const MAX_CUSTOM_NAME_UTF8_BYTES: usize = 150;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemName {
    bytes: [u8; MAX_CUSTOM_NAME_UTF8_BYTES],
    len: u8,
}

impl ItemName {
    pub const EMPTY: ItemName = ItemName {
        bytes: [0; MAX_CUSTOM_NAME_UTF8_BYTES],
        len: 0,
    };

    /// Java `StringUtil.filterText` followed by `AnvilMenu.validateName`.
    pub fn from_anvil_request(input: &str) -> Option<ItemName> {
        let filtered: String = input
            .chars()
            .filter(|ch| *ch >= '\u{20}' && *ch != '\u{7f}' && *ch != '\u{a7}')
            .collect();
        if filtered.encode_utf16().count() > 50 || filtered.len() > MAX_CUSTOM_NAME_UTF8_BYTES {
            return None;
        }
        let mut name = ItemName::EMPTY;
        name.bytes[..filtered.len()].copy_from_slice(filtered.as_bytes());
        name.len = filtered.len() as u8;
        Some(name)
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len as usize])
            .expect("ItemName is only built from validated UTF-8")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Java `StringUtil.isBlank` treats an empty string and Unicode whitespace
    /// as a request to remove an existing custom name.
    pub fn is_blank(&self) -> bool {
        self.as_str().chars().all(char::is_whitespace)
    }


}

impl Default for ItemName {
    fn default() -> Self {
        ItemName::EMPTY
    }
}

/// Owned runtime stack. Component values are immutable and shared between snapshots.
/// Persistent admission covers thirteen modeled types; the legacy wire helper
/// still admits damage/name/repair only. All values remain owned, never interned.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stack {
    pub item: Option<u32>,
    pub count: u32,
    patch: Option<std::sync::Arc<component_core::Patch>>,
}
impl Stack {
    pub const EMPTY: Stack = Stack { item: None, count: 0, patch: None };
    pub fn of(item: u32, count: u32) -> Stack {
        if count == 0 || item == 0 { Self::EMPTY } else { Self { item: Some(item), count, patch: None } }
    }
    /// Build a stack from an explicit component patch.  Public so other modules
    /// (menu click tests, probes) can construct a stack whose effective values
    /// differ from the prototype defaults without exposing the private field.
    pub fn with_patch(item: u32, count: u32, patch: component_core::Patch) -> Stack {
        if count == 0 || item == 0 {
            return Stack::EMPTY;
        }
        Stack {
            item: Some(item),
            count,
            patch: if patch.added.is_empty() && patch.removed.is_empty() {
                None
            } else {
                Some(std::sync::Arc::new(patch))
            },
        }
    }
    /// Whether this stack carries any non-default component value.
    pub fn has_components(&self) -> bool { self.patch.is_some() }
    pub fn with_count(&self,count:u32)->Self{
        if count==0||self.is_empty(){Self::EMPTY}else{let mut stack=self.clone();stack.count=count;stack}
    }
    pub fn damaged(item: u32, count: u32, damage: u32) -> Stack {
        let mut stack=Self::of(item,count);stack.set_damage(damage);stack
    }
    pub fn is_empty(&self) -> bool { self.item.is_none() || self.item==Some(0) || self.count==0 }
    pub fn count(&self) -> u32 { if self.is_empty() {0} else {self.count} }
    /// Effective prototype + patch lookup. Removals suppress prototype values.
    pub(crate) fn effective_value(&self,id:u32)->Option<&component_core::Value>{
        if self.is_empty(){return None;}
        if let Some(patch)=self.patch.as_deref(){
            if patch.removed.contains(&id){return None;}
            if let Some(value)=patch.added_value(id){return Some(value);}
        }
        component_core::prototypes::item(self.item?)?.added_value(id)
    }
    /// Built-in 26.3 WEAPON defaults; custom WEAPON additions are not yet decoded.
    pub(crate) fn builtin_weapon_damage_per_attack(&self) -> Option<u32> {
        if self.is_empty() || self.patch.as_deref().is_some_and(|patch|
            patch.removed.contains(&component_core::component_ids::WEAPON)) { return None; }
        let path = crate::items::item_registry().name_of(self.item? as usize)?;
        if matches!(path, "trident" | "mace") { return Some(1); }
        let (material, kind) = path.split_once('_')?;
        if !matches!(material, "wooden" | "stone" | "copper" | "iron" | "golden" | "diamond" | "netherite") {
            return None;
        }
        match kind {
            "sword" | "spear" => Some(1),
            "axe" | "pickaxe" | "shovel" | "hoe" => Some(2),
            _ => None,
        }
    }
    pub fn max_stack_size(&self)->u32{
        match self.effective_value(component_core::component_ids::MAX_STACK_SIZE){Some(component_core::Value::Int(n))=>(*n).max(0)as u32,_=>1}
    }
    pub fn max_damage(&self)->u32{
        match self.effective_value(component_core::component_ids::MAX_DAMAGE){Some(component_core::Value::Int(n))=>(*n).max(0)as u32,_=>0}
    }
    pub fn is_damageable(&self)->bool{
        self.effective_value(component_core::component_ids::MAX_DAMAGE).is_some()
            &&self.effective_value(component_core::component_ids::UNBREAKABLE).is_none()
            &&self.effective_value(COMPONENT_DAMAGE).is_some()
    }
    pub fn is_damaged(&self)->bool{self.is_damageable()&&self.damage()>0}
    pub fn is_stackable(&self)->bool{self.max_stack_size()>1&&!self.is_damaged()}
    /// getDamageValue clamps the effective value; it does not rewrite the patch.
    pub fn damage(&self)->u32{
        match self.effective_value(COMPONENT_DAMAGE){Some(component_core::Value::Int(n))=>(*n).max(0)as u32,_=>0}.min(self.max_damage())
    }
    /// Raw component value is distinct from the clamped gameplay getter.
    pub fn raw_damage(&self)->u32{match self.value(COMPONENT_DAMAGE){Some(component_core::Value::Int(n))=>*n as u32,_=>0}}
    pub fn set_damage_value(&mut self,n:u32){self.set_legacy(COMPONENT_DAMAGE,Some(component_core::Value::Int(n.min(self.max_damage())as i32)));}
    pub fn repair_cost(&self) -> i32 {match self.value(COMPONENT_REPAIR_COST) {Some(component_core::Value::Int(n))=>*n,_=>0}}
    pub fn custom_name(&self) -> ItemName {
        match self.value(COMPONENT_CUSTOM_NAME) {
            Some(component_core::Value::Component(component_core::Tag::String(units))) => String::from_utf16(units).ok().and_then(|text| ItemName::from_anvil_request(&text)).unwrap_or_default(),
            _ => ItemName::EMPTY,
        }
    }
    fn value(&self,id:u32)->Option<&component_core::Value>{self.patch.as_deref()?.added_value(id)}
    fn set_legacy(&mut self,id:u32,value:Option<component_core::Value>){
        if self.is_empty(){return;}
        if value.is_none() && self.patch.is_none(){return;}
        let patch=std::sync::Arc::make_mut(self.patch.get_or_insert_with(Default::default));
        if let Some(value)=value {
            let same_default=component_core::prototypes::item(self.item.unwrap()).and_then(|p|p.added_value(id))==Some(&value);
            patch.removed.remove(&id);
            if same_default{patch.added.remove(&id);}else{patch.set(id,value);}
        } else {patch.added.remove(&id);patch.removed.remove(&id);}
        if patch.added.is_empty()&&patch.removed.is_empty(){self.patch=None;}
    }
    /// Legacy raw DAMAGE mutation, with zero restoring the prototype; use
    /// set_damage_value for the ItemStack.setDamageValue gameplay operation.
    pub fn set_damage(&mut self,n:u32){self.set_legacy(COMPONENT_DAMAGE,(n!=0).then_some(component_core::Value::Int(n as i32)));}
    pub fn set_repair_cost(&mut self,n:i32){self.set_legacy(COMPONENT_REPAIR_COST,(n!=0).then_some(component_core::Value::Int(n)));}
    pub fn set_custom_name(&mut self,name:ItemName){self.set_legacy(COMPONENT_CUSTOM_NAME,(!name.is_empty()).then(||component_core::Value::Component(component_core::Tag::literal(name.as_str()))));}
    pub(crate) fn same_item(&self,other:&Stack)->bool{!self.is_empty()&&self.item==other.item&&self.patch==other.patch}
}

#[cfg(test)]
pub(crate) fn native_component_context()->component_core::registry_context::RegistryContext{
    let registry:serde_json::Value=serde_json::from_str(include_str!("testdata/registry_context_26_3.json")).unwrap();let mut context=component_core::registry_context::RegistryContext::default();
    for row in registry["frames"].as_array().unwrap(){context.observe_registry_data(&hex::decode(row["wire_hex"].as_str().unwrap()).unwrap()).unwrap();}context
}
#[cfg(test)]
pub(crate) fn native_storage_items()->Vec<(String,crate::nbt::Compound,Vec<u8>)>{
    let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/stack_storage_26_3.json")).unwrap();rows.iter().map(|row|{
        let bytes=hex::decode(row["canonical"].as_str().unwrap()).unwrap();let mut cursor=component_core::Cursor::new(&bytes,0);let tag=cursor.nbt().unwrap();assert_eq!(cursor.remaining(),0);
        let crate::nbt::Tag::Compound(item)=crate::nbt::Tag::from_shared(&tag).unwrap()else{panic!("item")};
        (row["name"].as_str().unwrap().into(),item,hex::decode(row["wire"].as_str().unwrap()).unwrap())
    }).collect()
}

/// Runtime admission is limited to the thirteen fully modeled persistent codecs.
/// Unknown removal defaults cannot yet be normalized from projected prototypes.
pub(crate) fn modeled_component(id:u32)->bool{
    use component_core::component_ids::*;
    // NOTE: this list must stay in step with `component_core::persistent::modeled`.
    // It had drifted: DYED_COLOR, TRIM and FIREWORK_EXPLOSION could be *written* (the
    // shared persistent codec accepts them) but were rejected on load here with
    // "unsupported runtime component N", so those stacks could never be read back.
    // INTANGIBLE_PROJECTILE was added with its codec (R04.4.1 E307).
    // `server_admission_covers_every_owned_codec` pins the two lists together.
    matches!(id,CUSTOM_DATA|MAX_STACK_SIZE|MAX_DAMAGE|DAMAGE|ENCHANTABLE|UNBREAKABLE|CUSTOM_NAME|ITEM_NAME|LORE|RARITY|ENCHANTMENTS|REPAIR_COST|MAP_ID|STORED_ENCHANTMENTS|POTION_CONTENTS|DYED_COLOR|TRIM|FIREWORK_EXPLOSION|INTANGIBLE_PROJECTILE|FOOD|CONSUMABLE|MINIMUM_ATTACK_CHARGE)
        || component_core::persistent::raw_component(id)
}

/// Ids the shared persistent codec can encode, i.e. the contract
/// `modeled_component` must cover.  Exposed for the cross-check test.
#[cfg(test)]
pub(crate) fn owned_codec_ids() -> Vec<u32> {
    use component_core::component_ids::*;
    vec![
        CUSTOM_DATA, MAX_STACK_SIZE, MAX_DAMAGE, DAMAGE, ENCHANTABLE, UNBREAKABLE, CUSTOM_NAME,
        ITEM_NAME, LORE, RARITY, ENCHANTMENTS, REPAIR_COST, MAP_ID, STORED_ENCHANTMENTS,
        POTION_CONTENTS, DYED_COLOR, TRIM, FIREWORK_EXPLOSION, INTANGIBLE_PROJECTILE,
        FOOD, CONSUMABLE, MINIMUM_ATTACK_CHARGE, BLOCK_ENTITY_DATA, PROFILE, NOTE_BLOCK_SOUND, BANNER_PATTERNS,
        POT_DECORATIONS, CONTAINER, BLOCK_STATE, BEES, LOCK, CONTAINER_LOOT,
    ]
}
pub fn components_to_nbt(stack:&Stack,context:&impl component_core::value_hash::RegistryNames)->Result<Option<crate::nbt::Compound>,String>{
    if stack.is_empty(){return Ok(None);}
    let patch=component_patch(stack);
    if patch.added.is_empty()&&patch.removed.is_empty(){return Ok(None);}
    let shared=component_core::persistent::encode_patch(&patch,context).map_err(|e|format!("encode components: {e:?}"))?;
    match crate::nbt::Tag::from_shared(&shared).map_err(|e|format!("component NBT bridge: {e:?}"))?{
        crate::nbt::Tag::Compound(c)=>Ok(Some(c)),_=>Err("component patch must be a compound".into())
    }
}
pub fn apply_components_nbt(stack:&mut Stack,components:&crate::nbt::Compound,context:&impl component_core::persistent::RegistryIds)->Result<(),String>{
    let shared=crate::nbt::Tag::Compound(components.clone()).to_shared().map_err(|e|format!("component NBT bridge: {e:?}"))?;
    let mut patch=component_core::persistent::decode_patch(&shared,context).map_err(|e|format!("decode components: {e:?}"))?;
    for id in patch.added.keys().chain(patch.removed.iter()){
        if !modeled_component(*id){return Err(format!("unsupported runtime component {id}"));}
    }
    if let Some(prototype)=stack.item.and_then(component_core::prototypes::item){patch.normalize(prototype);}
    stack.patch=(!patch.added.is_empty()||!patch.removed.is_empty()).then(||std::sync::Arc::new(patch));
    Ok(())
}
pub fn validate_persistent_stack(stack:&Stack)->Result<(),String>{
    if stack.effective_value(component_core::component_ids::MAX_DAMAGE).is_some()&&stack.max_stack_size()>1{
        return Err("ItemStack cannot have both MAX_DAMAGE and MAX_STACK_SIZE > 1".into());
    }
    Ok(())
}

/// Canonical persistent fields for the three components admitted by the
/// current runtime adapter. Full typed persistence/context remains separate.
pub fn modeled_components_to_nbt(stack:&Stack)->Option<crate::nbt::Compound>{
    let mut components=crate::nbt::Compound::new();
    if stack.raw_damage()>0{components.put_int("minecraft:damage",stack.raw_damage()as i32);}
    let name=stack.custom_name();
    if !name.is_empty(){components.put_string("minecraft:custom_name",name.as_str());}
    if stack.repair_cost()!=0{components.put_int("minecraft:repair_cost",stack.repair_cost());}
    (!components.is_empty()).then_some(components)
}

/// Preserve the existing player-loader compatibility while sharing it with
/// containers and furnace sidecars. This is not a generic122-component codec.
pub fn apply_modeled_components_nbt(stack:&mut Stack,components:&crate::nbt::Compound){
    use crate::nbt::Tag;
    let damage=match components.get("minecraft:damage"){Some(Tag::Int(v))=>(*v).max(0)as u32,Some(Tag::Short(v))=>(*v).max(0)as u32,_=>0};
    let name=match components.get("minecraft:custom_name"){Some(Tag::String(v))=>ItemName::from_anvil_request(v).unwrap_or_default(),_=>ItemName::EMPTY};
    let repair_cost=match components.get("minecraft:repair_cost"){Some(Tag::Int(v))=>(*v).max(0),_=>0};
    stack.set_damage(damage);stack.set_custom_name(name);stack.set_repair_cost(repair_cost);
}

// ---------------------------------------------------------------------------
// Wire codecs
// ---------------------------------------------------------------------------

/// `ItemStack.OPTIONAL_STREAM_CODEC.encode`.
pub fn component_patch(stack: &Stack) -> component_core::Patch {
    stack.patch.as_deref().cloned().unwrap_or_default()
}
pub fn write_stack(out: &mut Vec<u8>, stack: &Stack) {
    component_core::write_stack(out,&component_core::WireStack { item: stack.item,count: stack.count,patch: component_patch(stack) });
}

/// Bounded legacy adapter. Unsupported values/removals are rejected rather
/// than projected into a lossy Copy Stack. Production writers share the schema.
pub fn read_stack(buf: &[u8], off: &mut usize) -> Option<Stack> {
    use component_core::{Value,Tag};
    let mut pos=*off;
    let wire=component_core::read_stack(buf,&mut pos,crate::items::item_registry().len() as u32).ok()?;
    if wire.item.is_none() { *off=pos;return Some(Stack::EMPTY); }
    if !wire.patch.removed.is_empty() { return None; }
    let mut stack=Stack::of(wire.item?,wire.count);
    let patch=std::sync::Arc::new(wire.patch.clone());
    for (id,value) in wire.patch.added {
        match (id,value.as_ref()) {
            (COMPONENT_DAMAGE,Value::Int(n)) if *n>=0 => stack.set_damage(*n as u32),
            (COMPONENT_REPAIR_COST,Value::Int(n)) if *n>=0 => stack.set_repair_cost(*n),
            (COMPONENT_CUSTOM_NAME,Value::Component(Tag::String(units))) => {
                let text=String::from_utf16(&units).ok()?;
                let name=ItemName::from_anvil_request(&text)?;
                if name.as_str()!=text { return None; } // no name filtering during packet decode
                stack.set_custom_name(name);
            },
            (component_core::component_ids::POTION_CONTENTS,Value::Potion(_)) => stack.patch=Some(patch.clone()),
            _=>return None,
        }
    }
    *off=pos;Some(stack)
}

/// CB 19 `container_set_content` body.
pub fn encode_set_content(container_id: u32, state_id: i32, stacks: &[Stack], carried: &Stack) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, state_id as u32);
    p::write_varint(&mut out, stacks.len() as u32);
    for s in stacks {
        write_stack(&mut out, s);
    }
    write_stack(&mut out, carried);
    out
}

/// CB 21 `container_set_slot` body.
pub fn encode_set_slot(container_id: u32, state_id: i32, slot: i32, stack: &Stack) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, state_id as u32);
    out.extend_from_slice(&(slot as i16).to_be_bytes());
    write_stack(&mut out, stack);
    out
}

/// CB 96 `set_held_slot` body (`[VarInt slot]`).
pub fn encode_set_held_slot(slot: usize) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, slot as u32);
    out
}

/// SB 47 `set_carried_item` body (`[short slot]`).
pub fn decode_set_carried_item(payload: &[u8]) -> Option<usize> {
    if payload.len() < 2 {
        return None;
    }
    let slot = i16::from_be_bytes([payload[0], payload[1]]);
    if slot < 0 {
        None
    } else {
        Some(slot as usize)
    }
}

// ---------------------------------------------------------------------------
// Inventory
// ---------------------------------------------------------------------------

/// `InventoryMenu` slot → inventory slot (`None` for slots we do not model:
/// crafting 0..4, armor 5..8).
pub fn menu_slot_to_inventory(menu_slot: usize) -> Option<usize> {
    match menu_slot {
        9..=35 => Some(menu_slot),
        36..=44 => Some(menu_slot - 36),
        45 => Some(SLOT_OFFHAND),
        _ => None,
    }
}

/// Inverse mapping (inventory slot → `InventoryMenu` slot).
pub fn inventory_slot_to_menu(inv_slot: usize) -> Option<usize> {
    match inv_slot {
        0..=8 => Some(inv_slot + 36),
        9..=35 => Some(inv_slot),
        SLOT_OFFHAND => Some(45),
        _ => None,
    }
}

/// One player's inventory (`Inventory` + the selected hotbar slot).
#[derive(Debug, Clone)]
pub struct PlayerInventory {
    slots: Vec<Stack>,
    /// `Inventory.getSelectedSlot()` (0..8).
    selected: usize,
    /// `AbstractContainerMenu.incrementStateId()` — the client echoes it back.
    state_id: i32,
    /// Set when the client must be re-synced with a full CB 19.
    pub dirty: bool,
    /// Diagnostics for the probe.
    pub pickups: u32,
}

impl Default for PlayerInventory {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerInventory {
    pub fn new() -> Self {
        PlayerInventory {
            slots: vec![Stack::EMPTY; SLOT_COUNT],
            selected: 0,
            state_id: 0,
            dirty: true,
            pickups: 0,
        }
    }

    pub fn slot(&self, inv_slot: usize) -> Stack {
        self.slots.get(inv_slot).cloned().unwrap_or(Stack::EMPTY)
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn state_id(&self) -> i32 {
        self.state_id
    }

    pub fn held(&self) -> Stack {
        self.slot(self.selected)
    }

    /// `Inventory.setSelectedSlot` — false for an out-of-range slot (vanilla
    /// logs a warning and ignores the packet). Changing selection does not
    /// dirty container contents; the client already tracks its selected slot.
    pub fn set_selected(&mut self, slot: usize) -> bool {
        if slot >= SELECTION_SIZE {
            return false;
        }
        if self.selected != slot {
            self.selected = slot;
        }
        true
    }

    /// Merge order for a partial insert — exactly `getSlotWithRemainingSpace`:
    /// the selected hotbar slot first, then the offhand (40), then `items`
    /// (0..35).  The four armour slots are **never** a merge target.
    ///
    /// Native re-tests the selected slot in the `0..items.size()` loop; that is
    /// a no-op there because it is already full, but here the list is also used
    /// by `space_for`, where a duplicate would double-count the free space.
    fn merge_order(&self) -> Vec<usize> {
        let mut order = Vec::with_capacity(MAIN_SLOT_COUNT + 1);
        order.push(self.selected);
        order.push(SLOT_OFFHAND);
        order.extend((0..MAIN_SLOT_COUNT).filter(|slot| *slot != self.selected));
        order
    }

    /// `Inventory#add` (`addResource`): merge into matching stacks first (in
    /// `getSlotWithRemainingSpace` order), then fill empty slots. Returns the
    /// count that did not fit.
    ///
    /// The empty-slot pass must stay inside `items` (`0..35`): `getFreeSlot`
    /// scans `this.items` only, so armour (36..39) and the offhand (40) are
    /// never auto-filled.  Scanning all 41 slots used to let a plain item land
    /// in `FurnaceFuelSlot`-style equipment slots that refuse it on a manual
    /// click.
    pub fn add(&mut self, item: u32, count: u32) -> u32 {
        let max_stack = max_stack_size(item);
        let probe = Stack::of(item, 1);
        let mut left = count;
        for slot in self.merge_order() {
            if left == 0 {
                break;
            }
            let s = &mut self.slots[slot];
            // `hasRemainingSpaceForItem`: same item *and* components, stackable,
            // and not yet at the cap.
            if s.same_item(&probe) && s.is_stackable() && s.count < max_stack {
                let moved = (max_stack - s.count).min(left);
                s.count += moved;
                left -= moved;
                self.dirty = true;
            }
        }
        for slot in 0..MAIN_SLOT_COUNT {
            if left == 0 {
                break;
            }
            if self.slots[slot].is_empty() {
                let moved = max_stack.min(left);
                self.slots[slot] = Stack::of(item, moved);
                left -= moved;
                self.dirty = true;
            }
        }
        left
    }

    /// Insert an authoritative stack without merging stacks that differ in
    /// modeled components. Unlike `add(item, count)`, this preserves component
    /// values when a menu returns an item to the player.
    ///
    /// Mirrors `Inventory#add(ItemStack)`: a damaged (non-stackable) stack skips
    /// the merge pass entirely and takes the first free slot, then the whole
    /// stack is moved with its components intact.
    pub fn add_stack(&mut self, stack: Stack) -> u32 {
        if stack.is_empty() {
            return 0;
        }
        let max_stack = stack.max_stack_size();
        let mut left = stack.count;
        if stack.is_stackable() {
            for slot in self.merge_order() {
                if left == 0 {
                    break;
                }
                let s = &mut self.slots[slot];
                if s.same_item(&stack) && s.is_stackable() && s.count < max_stack {
                    let moved = (max_stack - s.count).min(left);
                    s.count += moved;
                    left -= moved;
                    self.dirty = true;
                }
            }
        }
        for slot in 0..MAIN_SLOT_COUNT {
            if left == 0 {
                break;
            }
            if self.slots[slot].is_empty() {
                let moved = max_stack.min(left);
                let mut inserted = stack.clone();
                inserted.count = moved;
                self.slots[slot] = inserted;
                left -= moved;
                self.dirty = true;
            }
        }
        left
    }

    /// How many items of `stack` this inventory could still accept, without
    /// mutating anything.  Used to refuse a grant that would otherwise be
    /// silently truncated (`add`/`add_stack` return the remainder, and a caller
    /// that ignores it destroys the difference).
    pub fn space_for(&self, stack: &Stack) -> u32 {
        if stack.is_empty() {
            return 0;
        }
        let max_stack = stack.max_stack_size();
        let mut space = 0u32;
        if stack.is_stackable() {
            for slot in self.merge_order() {
                let s = &self.slots[slot];
                if s.same_item(stack) && s.is_stackable() && s.count < max_stack {
                    space += max_stack - s.count;
                }
            }
        }
        space += (0..MAIN_SLOT_COUNT)
            .filter(|slot| self.slots[*slot].is_empty())
            .count() as u32
            * max_stack;
        space
    }

    /// Overwrite a slot (`Inventory#setItem`) — the container-window path.
    pub fn set_slot(&mut self, inv_slot: usize, stack: Stack) {
        if inv_slot >= self.slots.len() {
            return;
        }
        self.slots[inv_slot] = if stack.is_empty() { Stack::EMPTY } else { stack };
        self.dirty = true;
    }

    /// Remove one item from an inventory slot (harvest/decrement path).
    pub fn remove_one(&mut self, inv_slot: usize) -> Option<u32> {
        let s = self.slots.get_mut(inv_slot)?;
        if s.is_empty() {
            return None;
        }
        let item = s.item;
        s.count -= 1;
        if s.count == 0 {
            *s = Stack::EMPTY;
        }
        self.dirty = true;
        item
    }

    /// `InventoryMenu` view of the inventory: 46 slots, empty for the crafting /
    /// armor slots we do not model.
    pub fn menu_stacks(&self) -> Vec<Stack> {
        let mut out = vec![Stack::EMPTY; MENU_SLOTS];
        for (inv_slot, stack) in self.slots.iter().enumerate() {
            if stack.is_empty() {
                continue;
            }
            if let Some(menu) = inventory_slot_to_menu(inv_slot) {
                out[menu] = stack.clone();
            }
        }
        out
    }

    /// Bump the container state id (`AbstractContainerMenu.incrementStateId`).
    pub fn bump_state(&mut self) -> i32 {
        self.state_id = self.state_id.wrapping_add(1);
        self.state_id
    }

    /// Total item count (probe diagnostic).
    pub fn total_items(&self) -> u32 {
        self.slots.iter().map(|s| s.count()).sum()
    }

    /// E72: `(slot, stack)` for every non-empty slot — the `Inventory` list
    /// written to `playerdata/<name>.dat` (`ItemStackWithSlot`).
    pub fn entries(&self) -> Vec<(usize, Stack)> {
        self.slots
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, s)| !s.is_empty())
            .collect()
    }

    /// E72: rebuild from a stored `Inventory` list. Out-of-range slots and
    /// unknown items are skipped rather than failing the whole load.
    pub fn from_entries(selected: usize, entries: &[(usize, Stack)]) -> Self {
        let mut inv = PlayerInventory::new();
        for (slot, stack) in entries {
            if *slot < inv.slots.len() {
                inv.slots[*slot] = stack.clone();
            }
        }
        inv.set_selected(selected.min(SELECTION_SIZE - 1));
        inv.dirty = false;
        inv
    }
}

// ---------------------------------------------------------------------------
// Dropped items (pickup surface)
// ---------------------------------------------------------------------------

/// One `ItemEntity` the server tracks so a player can pick it up.
#[derive(Debug, Clone, PartialEq)]
pub struct DroppedItem {
    pub entity_id: u32,
    pub dimension: crate::storage::DimensionKey,
    pub pos: (f64, f64, f64),
    /// `ItemEntity.age`; expires after `ITEM_ENTITY_LIFETIME_TICKS`.
    pub age: u32,
    /// `ItemEntity.pickupDelay`, independent from lifetime age.
    pub pickup_delay: u32,
    pub stack: Stack,
    /// E84: 竖直速度（`ItemEntity.tick` 的重力积分）。落地后归零。
    pub vy: f64,
    /// `ItemEntity#getDeltaMovement().x` / `.z`; integrated with the same
    /// air/ground drag as vanilla.
    pub vx: f64,
    pub vz: f64,
    /// E84: 已经落地（落地后不再积分重力，也不再发 CB 50）。
    pub on_ground: bool,
    /// E149: 上次同步给客户端的 y（CB 50 VecDelta 基准）与 tick 计数
    /// （`EntityType.ITEM.update_interval = 20`）。
    pub last_sent_y: f64,
    pub sync_ticks: u32,
    /// `ItemEntity#setUnlimitedLifetime`: such an item never ages out and is
    /// never pickable (native `age == INFINITE_LIFETIME`).
    pub unlimited_lifetime: bool,
    /// `ItemEntity#setExtendedLifetime`: native starts `age = -6000`, so the item
    /// survives `2 * ITEM_ENTITY_LIFETIME_TICKS` ticks from spawn.
    pub extended_lifetime: bool,
    /// `ItemEntity#tickCount` — drives the merge rate gate
    /// (`tickCount % (moved ? 2 : 40) == 0`).
    pub tick_count: u32,
    /// Whether the item moved during the last tick (`ItemEntity#tick`'s `moved`).
    pub moved_this_tick: bool,
}

impl DroppedItem {
    /// `ItemEntity#getLifetimeDeadline`: `setExtendedLifetime` starts `age` at
    /// `-6000`, so the effective lifetime is doubled.
    pub fn lifetime_ticks(&self) -> u32 {
        if self.extended_lifetime {
            ITEM_ENTITY_LIFETIME_TICKS.saturating_mul(2)
        } else {
            ITEM_ENTITY_LIFETIME_TICKS
        }
    }

    /// `ItemEntity#tick` merge cadence: every 2 ticks while moving, else every 40.
    pub fn merge_rate(&self) -> u32 {
        if self.moved_this_tick {
            2
        } else {
            40
        }
    }

    /// `new ItemEntity(level, x, y, z, stack)` seeds a random horizontal scatter:
    /// `(random*0.2 - 0.1, 0.2, random*0.2 - 0.1)`.  Callers pass the three
    /// uniforms explicitly so the result stays deterministic and testable.
    pub fn apply_spawn_scatter(&mut self, rand_x: f64, rand_z: f64) {
        self.vx = rand_x * 0.2 - 0.1;
        self.vz = rand_z * 0.2 - 0.1;
        self.vy = 0.2;
    }
}

impl DroppedItem {
    pub fn new(entity_id: u32, pos: (f64, f64, f64), item: u32, count: u32) -> Self {
        Self::from_stack(entity_id,pos,Stack::of(item,count))
    }

    pub fn from_stack(entity_id: u32, pos: (f64, f64, f64), stack: Stack) -> Self {
        // `Block.popResource` 给物品一个向上的初速度 0.2。
        DroppedItem {
            entity_id,
            dimension: crate::storage::DimensionKey::Overworld,
            pos,
            age: 0,
            // Programmatic gameplay drops use Entity#spawnAtLocation / Block.popResource,
            // both of which call ItemEntity#setDefaultPickUpDelay.
            pickup_delay: DEFAULT_PICKUP_DELAY_TICKS,
            stack,
            vy: 0.2,
            vx: 0.0,
            vz: 0.0,
            on_ground: false,
            last_sent_y: pos.1,
            sync_ticks: 0,
            unlimited_lifetime: false,
            extended_lifetime: false,
            tick_count: 0,
            moved_this_tick: false,
        }
    }

    fn persisted(&self) -> Result<PersistedDroppedItem, String> {
        let age = if self.unlimited_lifetime {
            INFINITE_LIFETIME_AGE
        } else if self.extended_lifetime {
            EXTENDED_LIFETIME_AGE.checked_add(
                i32::try_from(self.age).map_err(|_| "dropped item age exceeds native short")?,
            ).ok_or("dropped item age exceeds native short")?
        } else {
            i32::try_from(self.age).map_err(|_| "dropped item age exceeds native short")?
        };
        if !(i16::MIN as i32..=i16::MAX as i32).contains(&age) {
            return Err("dropped item age exceeds native short".into());
        }
        if self.pickup_delay > INFINITE_PICKUP_DELAY_TICKS {
            return Err("dropped item pickup delay exceeds native sentinel".into());
        }
        if self.pos.0.is_finite() && self.pos.1.is_finite() && self.pos.2.is_finite()
            && self.vx.is_finite() && self.vy.is_finite() && self.vz.is_finite()
        {
            Ok(PersistedDroppedItem {
                dimension: self.dimension,
                pos: self.pos,
                motion: (self.vx, self.vy, self.vz),
                age,
                pickup_delay: self.pickup_delay,
                on_ground: self.on_ground,
                stack: self.stack.clone(),
            })
        } else {
            Err("dropped item has non-finite position or motion".into())
        }
    }

    pub fn to_nbt_with_context(
        &self,
        context: &impl component_core::value_hash::RegistryNames,
    ) -> Result<crate::nbt::Compound, String> {
        self.persisted()?.to_nbt(context)
    }

    pub fn from_nbt_with_context(
        entity_id: u32,
        tag: &crate::nbt::Compound,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Self, String> {
        PersistedDroppedItem::from_nbt(tag, context).map(|saved| saved.into_runtime(entity_id))
    }
}

const INFINITE_LIFETIME_AGE: i32 = -32768;
const EXTENDED_LIFETIME_AGE: i32 = -6000;

#[derive(Debug, Clone, PartialEq)]
pub struct PersistedDroppedItem {
    pub dimension: crate::storage::DimensionKey,
    pub pos: (f64, f64, f64),
    pub motion: (f64, f64, f64),
    pub age: i32,
    pub pickup_delay: u32,
    pub on_ground: bool,
    pub stack: Stack,
}

impl PersistedDroppedItem {
    fn to_nbt(
        &self,
        context: &impl component_core::value_hash::RegistryNames,
    ) -> Result<crate::nbt::Compound, String> {
        use crate::nbt::{Compound, Tag};
        if self.stack.is_empty() || self.stack.count == 0 {
            return Err("cannot persist an empty dropped stack".into());
        }
        validate_persistent_stack(&self.stack)?;
        let item = self.stack.item.ok_or("dropped stack has no item")? as usize;
        let name = crate::items::item_registry().name_of(item)
            .ok_or_else(|| format!("unknown dropped item id {item}"))?;
        let mut item_tag = Compound::new();
        item_tag.put_string("id", &format!("minecraft:{name}"));
        item_tag.put_int("count", self.stack.count as i32);
        if let Some(components) = components_to_nbt(&self.stack, context)? {
            item_tag.put_compound("components", components);
        }
        let mut tag = Compound::new();
        tag.put_string("id", "minecraft:item");
        // This project-owned sidecar is not a native entity-region file.
        if self.dimension != crate::storage::DimensionKey::Overworld {
            tag.put_string("codex:dimension", self.dimension.as_resource_location());
        }
        tag.put_short("Health", 5);
        tag.put_short("Age", self.age as i16);
        tag.put_short("PickupDelay", self.pickup_delay as i16);
        tag.put_bool("OnGround", self.on_ground);
        tag.put_list("Pos", vec![
            Tag::Double(self.pos.0), Tag::Double(self.pos.1), Tag::Double(self.pos.2),
        ]);
        tag.put_list("Motion", vec![
            Tag::Double(self.motion.0), Tag::Double(self.motion.1), Tag::Double(self.motion.2),
        ]);
        tag.put_compound("Item", item_tag);
        Ok(tag)
    }

    pub fn from_nbt(
        tag: &crate::nbt::Compound,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Self, String> {
        use crate::nbt::Tag;
        if tag.get_string("id") != Some("minecraft:item") {
            return Err("dropped entity id must be minecraft:item".into());
        }
        let position = tag.get_list("Pos").ok_or("dropped entity is missing Pos")?;
        if position.len() != 3 {
            return Err("dropped entity Pos must have three coordinates".into());
        }
        let coordinate = |index: usize| match position[index] {
            Tag::Double(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let pos = (coordinate(0), coordinate(1), coordinate(2));
        let pos = match pos {
            (Some(x), Some(y), Some(z)) => (x, y, z),
            _ => return Err("dropped entity Pos must contain finite doubles".into()),
        };
        let mut motion = (0.0, 0.0, 0.0);
        if let Some(values) = tag.get_list("Motion") {
            if values.len() != 3 {
                return Err("dropped entity Motion must have three coordinates".into());
            }
            let coordinate = |index: usize| match values[index] {
                Tag::Double(value) if value.is_finite() => Some(value),
                _ => None,
            };
            motion = match (coordinate(0), coordinate(1), coordinate(2)) {
                (Some(x), Some(y), Some(z)) => (x, y, z),
                _ => return Err("dropped entity Motion must contain finite doubles".into()),
            };
        }
        let item = tag.get_compound("Item").ok_or("dropped entity is missing Item")?;
        let name = item.get_string("id").ok_or("dropped entity Item is missing id")?;
        let item_id = crate::items::item_registry().id_of_persisted(name)
            .ok_or_else(|| format!("unknown dropped item {name}"))?;
        let count = item.get_int("count").unwrap_or(1);
        if count <= 0 || count > 99 {
            return Err(format!("invalid dropped item count {count}"));
        }
        let mut stack = Stack::of(item_id as u32, count as u32);
        if let Some(components) = item.get_compound("components") {
            apply_components_nbt(&mut stack, components, context)?;
        }
        validate_persistent_stack(&stack)?;
        let pickup_delay = tag.get_short("PickupDelay").unwrap_or(0);
        if pickup_delay < 0 {
            return Err(format!("invalid dropped entity PickupDelay {pickup_delay}"));
        }
        let dimension = match tag.get("codex:dimension") {
            None => crate::storage::DimensionKey::Overworld,
            Some(crate::nbt::Tag::String(name)) => crate::storage::DimensionKey::from_resource_location(name)?,
            Some(_) => return Err("dropped entity dimension must be a string".into()),
        };
        Ok(Self {
            dimension,
            pos,
            motion,
            age: i32::from(tag.get_short("Age").unwrap_or(0)),
            pickup_delay: pickup_delay as u32,
            on_ground: tag.get_bool("OnGround").unwrap_or(false),
            stack,
        })
    }

    pub fn into_runtime(self, entity_id: u32) -> DroppedItem {
        let unlimited_lifetime = self.age == INFINITE_LIFETIME_AGE;
        let extended_lifetime = !unlimited_lifetime && (EXTENDED_LIFETIME_AGE..0).contains(&self.age);
        let age = if unlimited_lifetime {
            0
        } else if extended_lifetime {
            (self.age - EXTENDED_LIFETIME_AGE) as u32
        } else {
            self.age.max(0) as u32
        };
        DroppedItem {
            entity_id,
            dimension: self.dimension,
            pos: self.pos,
            age,
            pickup_delay: self.pickup_delay,
            stack: self.stack,
            vx: self.motion.0,
            vy: self.motion.1,
            vz: self.motion.2,
            on_ground: self.on_ground,
            last_sent_y: self.pos.1,
            sync_ticks: 0,
            unlimited_lifetime,
            extended_lifetime,
            tick_count: 0,
            moved_this_tick: false,
        }
    }
}

/// What one pickup pass changed.
#[derive(Debug, Default, Clone)]
pub struct PickupOutcome {
    /// (player key, inventory slot, new stack) — one CB 21 per entry.
    pub slots: Vec<(u64, usize, Stack)>,
    /// Entity ids to remove with CB 73.
    pub removed: Vec<u32>,
    /// Item entities whose count shrank but that are still on the ground.
    pub updated: Vec<DroppedItem>,
    /// E84: `(item entity id, collector player key, amount)` — one CB 34
    /// `take_item_entity` per entry（客户端播「物品飞向玩家」动画），
    /// 完全消耗掉的再跟一条 CB 73。
    pub taken: Vec<(u32, u64, u32)>,
}

/// `ItemEntity.playerTouch` reduced to the distance test: `distanceToSqr <= 1.0`
/// (the player's bounding box inflated by 1 block in vanilla).
pub const PICKUP_RADIUS_SQR: f64 = 1.0;

#[cfg(test)]
mod tests {
    #[test]
    fn dropped_item_native_age_sentinels_and_components_round_trip() {
        use component_core::component_ids::{BANNER_PATTERNS, CONTAINER};
        use component_core::{Patch, Tag, Value};
        let context = component_core::registry_context::RegistryContext::default();
        let mut patch = Patch::default();
        patch.set(BANNER_PATTERNS, Value::Component(Tag::List(0, Vec::new())));
        patch.set(CONTAINER, Value::Component(Tag::List(0, Vec::new())));
        let item = crate::items::item_registry().id_of("white_banner").unwrap() as u32;

        let mut normal = DroppedItem::from_stack(1, (1.5, 70.25, -2.75), Stack::with_patch(item, 2, patch));
        normal.age = 123;
        normal.pickup_delay = 7;
        normal.vx = -0.125;
        normal.vy = 0.03125;
        normal.vz = 0.5;
        normal.on_ground = true;
        normal.tick_count = 99;
        normal.last_sent_y = -100.0;
        normal.sync_ticks = 20;
        normal.moved_this_tick = true;
        let tag = normal.to_nbt_with_context(&context).unwrap();
        assert_eq!(tag.get_short("Age"), Some(123));
        assert_eq!(tag.get_short("PickupDelay"), Some(7));
        let restored = DroppedItem::from_nbt_with_context(80, &tag, &context).unwrap();
        assert_eq!(restored.entity_id, 80);
        assert_eq!(restored.stack, normal.stack);
        assert_eq!((restored.pos, restored.vx, restored.vy, restored.vz, restored.on_ground),
            ((1.5, 70.25, -2.75), -0.125, 0.03125, 0.5, true));
        assert_eq!((restored.age, restored.pickup_delay), (123, 7));
        assert_eq!((restored.tick_count, restored.sync_ticks, restored.moved_this_tick), (0, 0, false));
        assert_eq!(restored.last_sent_y, restored.pos.1);

        let mut lists = crate::nbt::Compound::new();
        lists.put("compounds", crate::nbt::Tag::List(Vec::new()));
        lists.put("strings", crate::nbt::Tag::List(Vec::new()));
        let bytes = crate::nbt::to_bytes_checked(&lists, "").unwrap();
        let (_, decoded) = crate::nbt::from_bytes_utf16(&bytes).unwrap();
        assert_eq!(decoded, lists, "native empty lists canonicalize to element type zero");

        let mut extended = DroppedItem::new(2, (0.0, 64.0, 0.0), item, 1);
        extended.extended_lifetime = true;
        extended.age = 5999;
        let tag = extended.to_nbt_with_context(&context).unwrap();
        assert_eq!(tag.get_short("Age"), Some(-1));
        let restored = DroppedItem::from_nbt_with_context(81, &tag, &context).unwrap();
        assert!(restored.extended_lifetime && !restored.unlimited_lifetime);
        assert_eq!(restored.age, 5999);

        let mut unlimited = DroppedItem::new(3, (0.0, 64.0, 0.0), item, 1);
        unlimited.unlimited_lifetime = true;
        unlimited.pickup_delay = INFINITE_PICKUP_DELAY_TICKS;
        let tag = unlimited.to_nbt_with_context(&context).unwrap();
        assert_eq!(tag.get_short("Age"), Some(-32768));
        assert_eq!(tag.get_short("PickupDelay"), Some(32767));
        let restored = DroppedItem::from_nbt_with_context(82, &tag, &context).unwrap();
        assert!(restored.unlimited_lifetime && !restored.extended_lifetime);
        assert_eq!(restored.pickup_delay, INFINITE_PICKUP_DELAY_TICKS);
    }

    /// R04.4.1: the server's runtime admission list must cover **every** id the shared
    /// persistent codec can encode.
    ///
    /// These are two hand-maintained lists that had already drifted: DYED_COLOR, TRIM
    /// and FIREWORK_EXPLOSION were encodable but rejected on load with
    /// "unsupported runtime component N", so a stack carrying them could be written and
    /// then never read back — silent data loss from the player's point of view.  This
    /// test fails if either list moves without the other.
    #[test]
    fn e309_server_admission_covers_every_owned_codec() {
        // Every id the runtime admits must be encodable by the shared codec.
        let ctx = component_core::registry_context::RegistryContext::default();
        for id in super::owned_codec_ids() {
            assert!(
                super::modeled_component(id),
                "id {id} is in owned_codec_ids but modeled_component rejects it"
            );
            // And the codec must actually accept a Unit-shaped patch for it when that is
            // its type, or at least not silently succeed for a wrong type.  We simply
            // require that encode_patch agrees the id is modeled, by round-tripping a
            // removal (which is the value-independent gate).
            let mut rm = component_core::Patch::default();
            rm.remove(id);
            component_core::persistent::encode_patch(&rm, &ctx)
                .unwrap_or_else(|e| panic!("removal of id {id} must encode: {e:?}"));
        }

        // The converse: an id the codec refuses must not be admitted at runtime either,
        // so a load can never produce a patch the next save would reject.
        let refused = 9999u32;
        assert!(
            !super::modeled_component(refused),
            "an unregistered id must not be admitted at runtime"
        );
        let mut bogus = component_core::Patch::default();
        bogus.remove(refused);
        assert!(
            component_core::persistent::encode_patch(&bogus, &ctx).is_err(),
            "the codec must refuse an unregistered removal"
        );
    }

    /// R04.4.1: the three previously-dropped components now really survive a
    /// component-NBT round trip through the server helpers.
    #[test]
    fn e309_dyed_color_trim_and_firework_survive_server_component_nbt() {
        use component_core::component_ids::*;
        use component_core::{ArmorTrim, FireworkExplosion, Patch, Value};
        let ctx = component_core::registry_context::RegistryContext::default();

        // TRIM is deliberately NOT in this list: it carries dynamic-registry holder
        // ids and therefore needs a real registry context to resolve
        // `minecraft:trim_material`/`trim_pattern` names.  With the empty context used
        // here it fails closed with UnknownReference, which is the correct behaviour
        // (claiming a trim round-trips without a registry would be false).  Its
        // admission is still covered by `e309_server_admission_covers_every_owned_codec`.
        let cases: Vec<(u32, Value)> = vec![
            (DYED_COLOR, Value::Color(0x12_34_56)),
            (
                FIREWORK_EXPLOSION,
                Value::Firework(FireworkExplosion {
                    shape: 1,
                    colors: vec![0x00_ff_00],
                    fade_colors: vec![],
                    trail: true,
                    twinkle: false,
                }),
            ),
        ];
        let _ = ArmorTrim { material: 3, pattern: 7 };

        for (id, value) in cases {
            let mut patch = Patch::default();
            patch.set(id, value.clone());
            let mut stack = Stack::of(1, 1);
            stack.patch = Some(std::sync::Arc::new(patch));

            let nbt = super::components_to_nbt(&stack, &ctx)
                .unwrap_or_else(|e| panic!("id {id} must encode to component NBT: {e}"))
                .unwrap_or_else(|| panic!("id {id} produced no component NBT"));

            let mut decoded = Stack::of(1, 1);
            super::apply_components_nbt(&mut decoded, &nbt, &ctx)
                .unwrap_or_else(|e| panic!("id {id} must load back: {e}"));
            assert_eq!(
                decoded, stack,
                "id {id} must survive the server component-NBT round trip"
            );
        }
    }

    /// E393: TRIM (component 58) must round-trip through the server component-NBT
    /// helpers **with a real registry context**.
    ///
    /// `e309_dyed_color_trim_and_firework_survive_server_component_nbt` deliberately
    /// excludes TRIM because `ArmorTrim` carries dynamic-registry holder ids: with
    /// the empty `RegistryContext::default()` the codec fails closed with
    /// `UnknownReference`.  That is correct behaviour but it leaves the actual
    /// trim round trip unproven, so this test builds the registry the way the
    /// native configuration phase does (`observe_registry_data`) and then
    /// checks the real path.
    ///
    /// Registry contents are the 26.3 bootstrap order from
    /// `work/jadx-out/sources/net/minecraft/world/item/equipment/trim/TrimMaterials.java`
    /// (11 materials) and `TrimPatterns.java` (18 patterns).
    #[test]
    fn e393_armor_trim_round_trips_with_a_real_registry_context() {
        use component_core::component_ids::TRIM;
        use component_core::{ArmorTrim, Patch, Value};

        const MATERIALS: [&str; 11] = [
            "quartz", "iron", "netherite", "redstone", "copper", "gold", "emerald", "diamond",
            "lapis", "amethyst", "resin",
        ];
        const PATTERNS: [&str; 18] = [
            "sentry", "dune", "coast", "wild", "ward", "eye", "vex", "tide", "snout", "rib",
            "spire", "wayfinder", "shaper", "silence", "raiser", "host", "flow", "bolt",
        ];

        // `RegistryData` payload: identifier, varint count, then per entry an
        // identifier and a boolean "has data" byte.
        fn varint(out: &mut Vec<u8>, mut value: u32) {
            loop {
                if value & !0x7F == 0 {
                    out.push(value as u8);
                    return;
                }
                out.push((value as u8 & 0x7F) | 0x80);
                value >>= 7;
            }
        }
        fn registry_payload(registry: &str, names: &[&str]) -> Vec<u8> {
            let mut out = Vec::new();
            varint(&mut out, registry.len() as u32);
            out.extend_from_slice(registry.as_bytes());
            varint(&mut out, names.len() as u32);
            for name in names {
                varint(&mut out, name.len() as u32);
                out.extend_from_slice(name.as_bytes());
                out.push(0); // no element data
            }
            out
        }

        let mut ctx = component_core::registry_context::RegistryContext::default();
        ctx.observe_registry_data(&registry_payload("minecraft:trim_material", &MATERIALS))
            .expect("trim_material registry must load");
        ctx.observe_registry_data(&registry_payload("minecraft:trim_pattern", &PATTERNS))
            .expect("trim_pattern registry must load");

        // Every (material, pattern) pair must survive encode -> decode.
        for (material, material_name) in MATERIALS.iter().enumerate() {
            for (pattern, pattern_name) in PATTERNS.iter().enumerate() {
                let value = Value::ArmorTrim(ArmorTrim {
                    material: material as u32,
                    pattern: pattern as u32,
                });
                let mut patch = Patch::default();
                patch.set(TRIM, value);

                let mut stack = Stack::of(1, 1);
                stack.patch = Some(std::sync::Arc::new(patch));

                let nbt = super::components_to_nbt(&stack, &ctx)
                    .unwrap_or_else(|e| {
                        panic!("trim {material_name}/{pattern_name} must encode: {e}")
                    })
                    .unwrap_or_else(|| panic!("trim {material_name}/{pattern_name} produced no NBT"));

                let mut decoded = Stack::of(1, 1);
                super::apply_components_nbt(&mut decoded, &nbt, &ctx).unwrap_or_else(|e| {
                    panic!("trim {material_name}/{pattern_name} must load back: {e}")
                });
                assert_eq!(
                    decoded, stack,
                    "trim {material_name}/{pattern_name} must survive the round trip"
                );
            }
        }
    }

    /// E393: the encoded component NBT must carry the **correct** holder names,
    /// not merely be self-consistent.  A round trip alone would still pass if the
    /// encoder and decoder shared the same off-by-one mapping, so this pins the
    /// wire-level names against the 26.3 bootstrap order.
    #[test]
    fn e393_armor_trim_encodes_the_native_holder_names() {
        use component_core::component_ids::TRIM;
        use component_core::{ArmorTrim, Patch, Value};

        const MATERIALS: [&str; 11] = [
            "quartz", "iron", "netherite", "redstone", "copper", "gold", "emerald", "diamond",
            "lapis", "amethyst", "resin",
        ];
        const PATTERNS: [&str; 18] = [
            "sentry", "dune", "coast", "wild", "ward", "eye", "vex", "tide", "snout", "rib",
            "spire", "wayfinder", "shaper", "silence", "raiser", "host", "flow", "bolt",
        ];

        fn varint(out: &mut Vec<u8>, mut value: u32) {
            loop {
                if value & !0x7F == 0 {
                    out.push(value as u8);
                    return;
                }
                out.push((value as u8 & 0x7F) | 0x80);
                value >>= 7;
            }
        }
        fn registry_payload(registry: &str, names: &[&str]) -> Vec<u8> {
            let mut out = Vec::new();
            varint(&mut out, registry.len() as u32);
            out.extend_from_slice(registry.as_bytes());
            varint(&mut out, names.len() as u32);
            for name in names {
                varint(&mut out, name.len() as u32);
                out.extend_from_slice(name.as_bytes());
                out.push(0);
            }
            out
        }

        let mut ctx = component_core::registry_context::RegistryContext::default();
        ctx.observe_registry_data(&registry_payload("minecraft:trim_material", &MATERIALS))
            .expect("trim_material registry");
        ctx.observe_registry_data(&registry_payload("minecraft:trim_pattern", &PATTERNS))
            .expect("trim_pattern registry");

        // One probe per entry proves the whole index->name mapping, not just 0..n.
        for (index, expected) in MATERIALS.iter().enumerate() {
            let mut patch = Patch::default();
            patch.set(
                TRIM,
                Value::ArmorTrim(ArmorTrim {
                    material: index as u32,
                    pattern: 0,
                }),
            );
            let mut stack = Stack::of(1, 1);
            stack.patch = Some(std::sync::Arc::new(patch));
            let nbt = super::components_to_nbt(&stack, &ctx)
                .expect("encode")
                .expect("some NBT");
            let text = format!("{nbt:?}");
            assert!(
                text.contains(&format!("minecraft:{expected}")),
                "material {index} must encode as minecraft:{expected}, got {text}"
            );
        }
        for (index, expected) in PATTERNS.iter().enumerate() {
            let mut patch = Patch::default();
            patch.set(
                TRIM,
                Value::ArmorTrim(ArmorTrim {
                    material: 0,
                    pattern: index as u32,
                }),
            );
            let mut stack = Stack::of(1, 1);
            stack.patch = Some(std::sync::Arc::new(patch));
            let nbt = super::components_to_nbt(&stack, &ctx)
                .expect("encode")
                .expect("some NBT");
            let text = format!("{nbt:?}");
            assert!(
                text.contains(&format!("minecraft:{expected}")),
                "pattern {index} must encode as minecraft:{expected}, got {text}"
            );
        }

        // An out-of-range holder id must be refused, never clamped or wrapped.
        let mut patch = Patch::default();
        patch.set(
            TRIM,
            Value::ArmorTrim(ArmorTrim {
                material: MATERIALS.len() as u32,
                pattern: 0,
            }),
        );
        let mut stack = Stack::of(1, 1);
        stack.patch = Some(std::sync::Arc::new(patch));
        assert!(
            super::components_to_nbt(&stack, &ctx).is_err(),
            "an out-of-range trim material id must not encode"
        );
    }

    /// E393: the trim round trip must fail closed rather than invent an id when
    /// the registry is absent or the holder id is out of range.
    #[test]
    fn e393_armor_trim_fails_closed_without_a_registry() {        use component_core::component_ids::TRIM;
        use component_core::{ArmorTrim, Patch, Value};

        let ctx = component_core::registry_context::RegistryContext::default();
        let mut patch = Patch::default();
        patch.set(
            TRIM,
            Value::ArmorTrim(ArmorTrim {
                material: 3,
                pattern: 7,
            }),
        );
        let mut stack = Stack::of(1, 1);
        stack.patch = Some(std::sync::Arc::new(patch));

        // With no trim registries the encoder cannot name the holders, so it must
        // refuse instead of writing a bogus name.
        assert!(
            super::components_to_nbt(&stack, &ctx).is_err(),
            "TRIM must not encode without trim_material/trim_pattern registries"
        );
    }

    fn e248_stack(row:&serde_json::Value)->Stack {
        let bytes=(0..row["patch"].as_str().unwrap().len()).step_by(2).map(|i|u8::from_str_radix(&row["patch"].as_str().unwrap()[i..i+2],16).unwrap()).collect::<Vec<_>>();
        let patch=component_core::Cursor::new(&bytes,0).patch().unwrap();
        Stack{item:Some(row["item"].as_u64().unwrap()as u32),count:1,patch:Some(std::sync::Arc::new(patch))}
    }
    /// R04.4.2 checkbox 4: an override-valued stack must survive the whole
    /// merge/split/re-merge chain without duplication or loss, and must not
    /// merge with an equal id that carries different components.
    ///
    /// The effective limit is read through the patch, so the conservation total
    /// has to be checked against `stack.max_stack_size()`, not a hard-coded 64.
    #[test]
    fn e280_override_stack_limit_is_honoured_and_conserved_through_merges() {
        const ITEM: u32 = 1; // minecraft:stone, registry max 64
        let override_max = |count: u32| {
            let mut stack = Stack::of(ITEM, count);
            stack.set_legacy(
                component_core::component_ids::MAX_STACK_SIZE,
                Some(component_core::Value::Int(16)),
            );
            stack
        };

        // The registry default and the patched effective limit are distinct.
        assert_eq!(max_stack_size(ITEM), 64);
        assert_eq!(override_max(1).max_stack_size(), 16);

        // Unequal components must not merge: same id, different patch.
        let plain = Stack::of(ITEM, 1);
        assert!(!override_max(1).same_item(&plain));

        // add_stack splits an oversized payload across slots at the OVERRIDE
        // limit, not the registry limit, and conserves the total.
        let mut inv = PlayerInventory::new();
        let total = 40u32;
        let leftover = inv.add_stack(override_max(total));
        assert_eq!(leftover, 0, "40 items fit in 41 slots at limit 16");
        let held: u32 = (0..inv.slots.len()).map(|i| inv.slot(i).count).sum();
        assert_eq!(held, total, "no duplication or loss while splitting");
        for i in 0..inv.slots.len() {
            let slot = inv.slot(i);
            if slot.is_empty() {
                continue;
            }
            assert!(
                slot.count <= 16,
                "slot {i} holds {} which exceeds the patched limit 16",
                slot.count
            );
            assert_eq!(slot.max_stack_size(), 16, "override must be preserved in the slot");
        }

        // Every non-empty slot must still carry the override after the split, so
        // a later re-merge cannot silently absorb them into a plain stack.
        let filled = (0..inv.slots.len()).filter(|i| !inv.slot(*i).is_empty()).count();
        assert_eq!(filled, 3, "40 at limit 16 spans three slots");

        // A plain stack with the same id must not merge into the overridden ones.
        let before: u32 = (0..inv.slots.len()).map(|i| inv.slot(i).count).sum();
        let plain_left = inv.add_stack(Stack::of(ITEM, 5));
        let after: u32 = (0..inv.slots.len()).map(|i| inv.slot(i).count).sum();
        assert_eq!(plain_left, 0);
        assert_eq!(after - before, 5, "the plain stack landed in its own slots");
        // It must occupy fresh slots rather than joining an overridden stack.
        let plain_slots = (0..inv.slots.len())
            .filter(|i| !inv.slot(*i).is_empty() && inv.slot(*i).patch.is_none())
            .count();
        assert_eq!(plain_slots, 1, "plain stack got exactly one slot of its own");
    }

    #[test]
    fn e248_all_native_effective_getters() {
        let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/stack_getters_26_3.json")).unwrap();
        assert_eq!(rows.len(),36);
        for row in rows {
            let stack=e248_stack(&row);
            assert_eq!(stack.max_stack_size()as u64,row["max_stack"].as_u64().unwrap(),"{}",row["name"]);
            assert_eq!(stack.max_damage()as u64,row["max_damage"].as_u64().unwrap(),"{}",row["name"]);
            assert_eq!(stack.is_damageable(),row["damageable"].as_bool().unwrap(),"{}",row["name"]);
            assert_eq!(stack.is_damaged(),row["damaged"].as_bool().unwrap(),"{}",row["name"]);
            assert_eq!(stack.is_stackable(),row["stackable"].as_bool().unwrap(),"{}",row["name"]);
        }
    }
    #[test]
    fn e248_container_capacity_and_actual_click_use_overrides() {
        use crate::block_entities::{Container,ContainerKind};
        use crate::containers::*;
        let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/stack_getters_26_3.json")).unwrap();
        for name in ["stone_limit7","stone_no_limit"] {
            let row=rows.iter().find(|row|row["name"]==name).unwrap();let source=e248_stack(row);let limit=row["max_stack"].as_u64().unwrap()as u32;
            let mut hopper=Container::new(ContainerKind::Hopper);
            assert_eq!(hopper.insert_stack(&source.with_count(limit*5+3)),limit*5);
            assert!(hopper.inventory_full());assert_eq!(hopper.insert_stack(&source),0);
            let mut carried=source.with_count(limit+3);let mut slots=vec![Stack::EMPTY;27];let mut inv=PlayerInventory::new();
            let click=Click{container_id:1,state_id:0,slot:0,button:0,input:INPUT_PICKUP,changed_slots:vec![],carried:Stack::EMPTY,changed_hashed:vec![],carried_hashed:HashedStack::EMPTY};
            let mut view=MenuView{kind:MenuKind::Chest,container:&mut slots,inventory:&mut inv,no_place_slots:&[]};
            apply_click(&mut view,&mut carried,&click);
            assert_eq!(slots[0].count,limit);assert_eq!(carried.count,3);assert_eq!(component_patch(&slots[0]),component_patch(&source));
        }
    }
    #[test]
    fn e248_tool_and_armor_honor_effective_durability() {
        let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/stack_getters_26_3.json")).unwrap();
        let mut world=crate::block_interaction::BlockWorld::new(248);
        for name in ["diamond_sword_unbreakable","diamond_sword_no_damage","diamond_sword_no_max","diamond_sword_damage15_max12"] {
            let row=rows.iter().find(|row|row["name"]==name).unwrap();let source=e248_stack(row);
            world.join_inventory(248).set_slot(0,source.clone());
            let broken=world.hurt_held_tool(248,1);
            if source.is_damageable(){assert_eq!(broken,source.item);assert!(world.inventories[&248].slot(0).is_empty());}
            else {assert_eq!(broken,None);assert_eq!(world.inventories[&248].slot(0),source);}
        }
        for name in ["diamond_chestplate_unbreakable","diamond_chestplate_no_damage","diamond_chestplate_no_max","diamond_chestplate_damage15_max12"] {
            let row=rows.iter().find(|row|row["name"]==name).unwrap();let source=e248_stack(row);let mut equipped=vec![source.clone()];
            let broken=crate::armor_data::hurt_armor(&mut equipped,4.0);
            if source.is_damageable(){assert_eq!(broken,vec![0]);assert!(equipped[0].is_empty());}else{assert!(broken.is_empty());assert_eq!(equipped[0],source);}
        }
    }
    #[test]
    fn e248_native_set_damage_value_preserves_zero_override() {
        let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/stack_getters_26_3.json")).unwrap();
        for name in ["stone","ender_pearl","diamond_sword","diamond_chestplate"] {
            let base=rows.iter().find(|row|row["name"]==name).unwrap();let expected=rows.iter().find(|row|row["name"]==format!("{name}_set2000")).unwrap();let mut actual=e248_stack(base);actual.set_damage_value(2000);
            assert_eq!(component_patch(&actual),component_patch(&e248_stack(expected)),"{name}");
        }
    }
    #[test]
    fn e248_native_damage_getter() {
        let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/stack_getters_26_3.json")).unwrap();
        for row in rows {assert_eq!(e248_stack(&row).damage()as u64,row["damage"].as_u64().unwrap(),"{}",row["name"]);}
    }
    #[test]
    fn e248_inventory_uses_stack_override() {
        let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/stack_getters_26_3.json")).unwrap();
        let row=rows.iter().find(|row|row["name"]=="stone_limit7").unwrap();
        let source=e248_stack(row).with_count(20);let mut inventory=PlayerInventory::new();
        assert_eq!(inventory.add_stack(source),0);
        assert_eq!((inventory.slot(0).count,inventory.slot(1).count,inventory.slot(2).count),(7,7,6));
    }

    #[test]
    fn native24_hashes_use_actual_sent_registry_context(){
        use component_core::registry_context::RegistryContext;
        let registry:serde_json::Value=serde_json::from_str(include_str!("testdata/registry_context_26_3.json")).unwrap();
        let rows:serde_json::Value=serde_json::from_str(include_str!("testdata/registry_hash_values24_26_3.json")).unwrap();
        let hex=|s:&str|s.as_bytes().chunks_exact(2).map(|b|u8::from_str_radix(std::str::from_utf8(b).unwrap(),16).unwrap()).collect::<Vec<_>>();
        let mut context=RegistryContext::default();for row in registry["frames"].as_array().unwrap(){context.observe_registry_data(&hex(row["wire_hex"].as_str().unwrap())).unwrap();}
        for row in rows.as_array().unwrap(){
            let bytes=hex(row["wire"].as_str().unwrap());let mut off=0;let wire=component_core::read_stack(&bytes,&mut off,1658).unwrap();
            let actual=Stack{item:wire.item,count:wire.count,patch:(!wire.patch.added.is_empty()||!wire.patch.removed.is_empty()).then(||std::sync::Arc::new(wire.patch))};
            let(mut added,removed)=crate::containers::expected_component_hashes_with_context(&actual,&context).unwrap();
            let mut expected=row["hashes"].as_object().unwrap().iter().map(|(id,value)|(id.parse::<u32>().unwrap(),value.as_i64().unwrap()as i32)).collect::<Vec<_>>();added.sort_unstable();expected.sort_unstable();assert_eq!(added,expected,"{}",row["name"]);
            let mut hashed=crate::containers::HashedStack{holder:actual.item,count:actual.count,added:expected,removed};
            assert!(crate::containers::hashed_stack_matches_with_context(&actual,&hashed,&context),"{}",row["name"]);hashed.removed.reverse();assert!(crate::containers::hashed_stack_matches_with_context(&actual,&hashed,&context));
        }
    }

    #[test]
    fn owned_stack_payload_is_compact_for_inventory_snapshots() {
        let bytes = std::mem::size_of::<super::Stack>();
        assert!(bytes <= 32, "Stack currently occupies {bytes} bytes; inventory snapshots require a compact shared payload");
    }

    use super::*;

    #[test]
    fn owned_stack_snapshots_share_payload_and_isolate_mutation() {
        use std::sync::Arc;
        let mut original=Stack::damaged(7,1,12);
        original.set_custom_name(ItemName::from_anvil_request("kept").unwrap());original.set_repair_cost(5);
        let weak=Arc::downgrade(original.patch.as_ref().unwrap());
        let mut inv=PlayerInventory::new();inv.set_slot(0,original.clone());
        let before=inv.slot(0);let view=inv.menu_stacks();let entries=inv.entries();
        assert!(Arc::ptr_eq(original.patch.as_ref().unwrap(),view[36].patch.as_ref().unwrap()));
        assert!(Arc::ptr_eq(original.patch.as_ref().unwrap(),entries[0].1.patch.as_ref().unwrap()));
        let mut changed=before.clone();changed.set_damage(15);inv.set_slot(0,changed);
        assert_eq!(original.raw_damage(),12);assert_eq!(before.raw_damage(),12);assert_eq!(inv.slot(0).raw_damage(),15);
        assert_eq!(inv.slot(0).custom_name(),original.custom_name());assert_eq!(inv.slot(0).repair_cost(),5);
        drop(original);drop(before);assert!(weak.upgrade().is_some());drop(view);drop(entries);assert!(weak.upgrade().is_none());
        assert_eq!(inv.slot(0).raw_damage(),15);
        println!("owned_stack_bytes={}",std::mem::size_of::<Stack>());
    }

    #[test]
    fn max_stack_size_comes_from_the_item_registry() {
        let id = |name: &str| {
            crate::items::item_registry().id_of(name).unwrap_or_else(|| panic!("{name}")) as u32
        };
        assert_eq!(max_stack_size(id("stone")), 64);
        assert_eq!(max_stack_size(id("ender_pearl")), 16);
        assert_eq!(max_stack_size(id("snowball")), 16);
        assert_eq!(max_stack_size(id("diamond_sword")), 1);
        assert_eq!(max_stack_size(id("water_bucket")), 1);
    }

    #[test]
    fn inventory_add_respects_the_item_stack_limit() {
        let id = |name: &str| crate::items::item_registry().id_of(name).unwrap() as u32;
        let mut inv = PlayerInventory::default();
        // 20 ender pearls -> 16 in the first slot, 4 in the second.
        assert_eq!(inv.add(id("ender_pearl"), 20), 0);
        assert_eq!(inv.slot(0).count, 16);
        assert_eq!(inv.slot(1).count, 4);
        // A second 20 -> second slot fills to 16 then a third slot.
        assert_eq!(inv.add(id("ender_pearl"), 20), 0);
        assert_eq!(inv.slot(1).count, 16);
        assert_eq!(inv.slot(2).count, 8);
        // Tools stack to 1 only.
        assert_eq!(inv.add(id("diamond_sword"), 3), 0);
        let swords: Vec<usize> = (0..inv.slots.len())
            .filter(|i| inv.slot(*i).item == Some(id("diamond_sword")))
            .collect();
        assert_eq!(swords.len(), 3, "one sword per slot");
        assert!(inv.slot(swords[0]).count == 1);
    }

    #[test]
    fn inventory_add_stack_does_not_merge_different_repair_costs() {
        let item = crate::items::item_registry().id_of("iron_ingot").unwrap() as u32;
        let mut inv = PlayerInventory::new();
        inv.set_slot(0, Stack::of(item, 32));
        let mut repaired = Stack::of(item, 10);
        repaired.set_repair_cost(5);
        assert_eq!(inv.add_stack(repaired), 0);
        assert_eq!(inv.slot(0), Stack::of(item, 32));
        assert_eq!(inv.slot(1).count, 10);
        assert_eq!(inv.slot(1).repair_cost(), 5);

        let mut plain_add = PlayerInventory::new();
        let mut priced = Stack::of(item, 32);
        priced.set_repair_cost(5);
        plain_add.set_slot(0, priced);
        assert_eq!(plain_add.add(item, 10), 0);
        assert_eq!(plain_add.slot(0).count, 32);
        assert_eq!(plain_add.slot(0).repair_cost(), 5);
        assert_eq!(plain_add.slot(1).count, 10);
        assert_eq!(plain_add.slot(1).repair_cost(), 0);
    }

    #[test]
    fn empty_stack_is_a_single_zero_varint() {
        let mut out = Vec::new();
        write_stack(&mut out, &Stack::EMPTY);
        assert_eq!(out, vec![0]);
    }

    #[test]
    fn r011_stack_decoder_rejects_every_truncated_prefix_without_panicking() {
        let mut stack = Stack::damaged(7, 1, 300);
        stack.set_custom_name(ItemName::from_anvil_request("Sword 🌍").unwrap());
        stack.set_repair_cost(300);
        let mut wire = Vec::new();
        write_stack(&mut wire, &stack);
        for len in 0..wire.len() {
            let decoded = std::panic::catch_unwind(|| read_stack(&wire[..len], &mut 0));
            assert!(decoded.is_ok(), "decoder panicked at prefix {len}");
            assert_eq!(decoded.unwrap(), None, "accepted prefix {len}");
        }
        let mut off = 0;
        assert_eq!(read_stack(&wire, &mut off), Some(stack));
        assert_eq!(off, wire.len());
    }

    #[test]
    fn r011_stack_decoder_rejects_overflow_and_unrepresentable_removals() {
        for wire in [
            vec![0x80, 0x80, 0x80, 0x80, 0x10], // fifth-byte overflow
            vec![1, 0xfa, 0x0c, 0, 0], // item1658 is outside the official1658-entry registry
            vec![1, 8, 1, 3, 1, 1, 3], // conflicting add/remove
            vec![1, 8, 2, 3, 1, 3, 2, 0], // repeated addition
            vec![1, 8, 0, 1, 3], // Stack cannot represent explicit removal yet
            vec![1, 8, 0xff, 0xff, 0xff, 0xff, 7], // oversized patch
        ] {
            let result = std::panic::catch_unwind(|| read_stack(&wire, &mut 0));
            assert!(result.is_ok(), "decoder panicked for {wire:?}");
            assert_eq!(result.unwrap(), None, "accepted invalid/lossy patch {wire:?}");
        }
    }

    #[test]
    fn custom_name_component_round_trips_nbt_modified_utf8() {
        let mut stack = Stack::of(7, 1);
        stack.set_custom_name(ItemName::from_anvil_request("Excalibur 🌍").expect("valid anvil name"));
        stack.set_damage(300);
        let mut wire = Vec::new();
        write_stack(&mut wire, &stack);
        let mut off = 0;
        assert_eq!(read_stack(&wire, &mut off), Some(stack));
        assert_eq!(off, wire.len(), "the component patch must consume the full stack");
    }

    #[test]
    fn anvil_name_filter_and_limit_match_fifty_utf16_units() {
        let filtered = ItemName::from_anvil_request("A\u{00a7}B\u{007f}C\nD").unwrap();
        assert_eq!(filtered.as_str(), "ABCD");
        assert!(ItemName::from_anvil_request(&"x".repeat(50)).is_some());
        assert!(ItemName::from_anvil_request(&"x".repeat(51)).is_none());
        assert!(ItemName::from_anvil_request(&"🌍".repeat(25)).is_some());
        assert!(ItemName::from_anvil_request(&"🌍".repeat(26)).is_none());
    }

    #[test]
    fn plain_stack_is_count_holder_and_an_empty_patch() {
        // dirt = item registry id 0 in this project's table? use a fixed id.
        let mut out = Vec::new();
        write_stack(&mut out, &Stack::of(7, 3));
        assert_eq!(out, vec![3, 7, 0, 0]);
        let mut off = 0;
        assert_eq!(read_stack(&out, &mut off), Some(Stack::of(7, 3)));
        assert_eq!(off, out.len());
    }

    #[test]
    fn stack_round_trip_through_the_wire_codec() {
        for (item, count) in [(0u32, 1u32), (1, 64), (300, 12), (1285, 2)] {
            let mut out = Vec::new();
            write_stack(&mut out, &Stack::of(item, count));
            let mut off = 0;
            assert_eq!(read_stack(&out, &mut off), Some(Stack::of(item, count)));
            assert_eq!(off, out.len());
        }
    }

    #[test]
    fn a_damaged_stack_carries_one_damage_component() {
        // `DataComponentPatch` = [added=1][removed=0][type=3 (DAMAGE)][value];
        // `DataComponents.java:127-129` wires DAMAGE to `ByteBufCodecs.VAR_INT`
        // and `data_components.rs` puts `damage` at registry id 3.
        let mut out = Vec::new();
        write_stack(&mut out, &Stack::damaged(7, 1, 120));
        assert_eq!(out, vec![1, 7, 1, 0, 3, 120]);
        let mut off = 0;
        assert_eq!(read_stack(&out, &mut off), Some(Stack::damaged(7, 1, 120)));
        assert_eq!(off, out.len());
    }

    #[test]
    fn repair_cost_component_is_decoded_from_its_varint_codec() {
        // Java 26.3 DataComponents.REPAIR_COST (id 19) uses VAR_INT.
        let wire = [1, 7, 1, 0, 19, 0xac, 0x02];
        let mut off = 0;
        let stack = read_stack(&wire, &mut off).expect("REPAIR_COST stack rejected");
        assert_eq!(stack.repair_cost(), 300);
        assert_eq!(off, wire.len());
    }

    #[test]
    fn damage_round_trips_across_the_whole_varint_range() {
        for damage in [0u32, 1, 2, 63, 64, 127, 128, 255, 1560, 2031] {
            let mut out = Vec::new();
            write_stack(&mut out, &Stack::damaged(1047, 1, damage));
            let mut off = 0;
            assert_eq!(
                read_stack(&out, &mut off),
                Some(Stack::damaged(1047, 1, damage)),
                "damage {damage}"
            );
            assert_eq!(off, out.len());
        }
    }

    #[test]
    fn an_undamaged_and_a_damaged_stack_are_wire_distinct() {
        let mut plain = Vec::new();
        write_stack(&mut plain, &Stack::of(7, 1));
        let mut hurt = Vec::new();
        write_stack(&mut hurt, &Stack::damaged(7, 1, 1));
        assert_ne!(plain, hurt);
        assert_eq!(plain, vec![1, 7, 0, 0]);
        assert_eq!(hurt, vec![1, 7, 1, 0, 3, 1]);
    }

    #[test]
    fn menu_slot_mapping_matches_inventory_menu() {
        assert_eq!(menu_slot_to_inventory(9), Some(9));
        assert_eq!(menu_slot_to_inventory(35), Some(35));
        assert_eq!(menu_slot_to_inventory(36), Some(0));
        assert_eq!(menu_slot_to_inventory(44), Some(8));
        assert_eq!(menu_slot_to_inventory(45), Some(40));
        assert_eq!(menu_slot_to_inventory(0), None);
        assert_eq!(menu_slot_to_inventory(8), None);
        assert_eq!(inventory_slot_to_menu(0), Some(36));
        assert_eq!(inventory_slot_to_menu(35), Some(35));
        assert_eq!(inventory_slot_to_menu(40), Some(45));
        for m in 9..=45 {
            let inv = menu_slot_to_inventory(m).expect("modelled slot");
            assert_eq!(inventory_slot_to_menu(inv), Some(m));
        }
    }

    #[test]
    fn selected_hotbar_slot_changes_without_dirtying_container_contents() {
        let mut inventory = PlayerInventory::new();
        inventory.dirty = false;

        assert!(inventory.set_selected(3));
        assert_eq!(inventory.selected(), 3);
        assert!(!inventory.dirty, "selection does not change menu contents");

        assert!(!inventory.set_selected(9));
        assert_eq!(inventory.selected(), 3, "invalid slot is ignored");
        assert!(!inventory.dirty);
    }

    #[test]
    fn adding_fills_matching_stacks_then_empty_slots() {
        let mut inv = PlayerInventory::new();
        assert_eq!(inv.add(5, 10), 0);
        assert_eq!(inv.slot(0), Stack::of(5, 10));
        assert_eq!(inv.add(5, 60), 0);
        // 10 + 60 > 64 -> 64 in slot 0, 6 in slot 1.
        assert_eq!(inv.slot(0), Stack::of(5, 64));
        assert_eq!(inv.slot(1), Stack::of(5, 6));
        // A different item goes into the next empty slot.
        assert_eq!(inv.add(9, 1), 0);
        assert_eq!(inv.slot(2), Stack::of(9, 1));
        assert_eq!(inv.total_items(), 71);
    }

    #[test]
    fn adding_more_than_the_inventory_holds_returns_the_remainder() {
        let mut inv = PlayerInventory::new();
        // F04: the auto-insert capacity is `items.size()` = 36 slots, not the
        // 41-slot runtime array.  The four armour slots and the offhand are
        // reachable through `getItem` but are never *filled* by `add`.
        let capacity = MAIN_SLOT_COUNT as u32 * DEFAULT_MAX_STACK_SIZE;
        assert_eq!(inv.add(1, capacity), 0);
        assert_eq!(inv.add(1, 7), 7);
        assert_eq!(inv.total_items(), capacity);
        assert_eq!(inv.add(1, 1), 1, "a full backpack accepts nothing more");
        for slot in SLOT_ARMOR_FIRST..=SLOT_ARMOR_LAST {
            assert!(inv.slot(slot).is_empty(), "armour slot {slot} untouched");
        }
        assert!(inv.slot(SLOT_OFFHAND).is_empty(), "offhand untouched");
    }

    #[test]
    fn selection_is_limited_to_the_hotbar() {
        let mut inv = PlayerInventory::new();
        assert!(inv.set_selected(8));
        assert_eq!(inv.selected(), 8);
        assert!(!inv.set_selected(9));
        assert_eq!(inv.selected(), 8);
    }

    /// F04: auto-insert must never land in the armour slots.
    ///
    /// `Inventory#getFreeSlot` scans `this.items`, and `items` is
    /// `NonNullList.withSize(36, ...)`, so slots 36..39 (armour) and 40
    /// (offhand) are not auto-fill targets.  A plain item used to be inserted
    /// into an empty armour slot, where the same item is refused on a manual
    /// click (`ArmorSlot#mayPlace`).
    #[test]
    fn f04_auto_insert_never_fills_an_armor_slot() {
        let mut inv = PlayerInventory::new();
        // Empty the whole main inventory but leave the four armour slots free.
        for slot in 0..MAIN_SLOT_COUNT {
            inv.set_slot(slot, Stack::of(1, 64));
        }
        assert!(inv.slot(SLOT_ARMOR_FIRST).is_empty());

        // Full backpack: add() must refuse, not spill into armour.
        let leftover = inv.add(2, 10);
        assert_eq!(leftover, 10, "a full backpack must refuse, not use armour");
        for slot in SLOT_ARMOR_FIRST..=SLOT_ARMOR_LAST {
            assert!(
                inv.slot(slot).is_empty(),
                "armour slot {slot} must stay empty"
            );
        }
        assert!(inv.slot(SLOT_OFFHAND).is_empty(), "offhand is not auto-filled");

        // Same for the authoritative-stack path.
        let leftover = inv.add_stack(Stack::of(2, 5));
        assert_eq!(leftover, 5);
        assert!(inv.slot(SLOT_ARMOR_FIRST).is_empty());
    }

    /// F04: an equipped armour stack must survive an unrelated `add`.
    ///
    /// The old code scanned all 41 slots for a matching stack, so adding a
    /// helmet could merge into the *worn* helmet and then report a smaller
    /// remainder, silently moving equipment into the backpack accounting.
    #[test]
    fn f04_auto_insert_does_not_merge_into_worn_armor() {
        let id = |name: &str| crate::items::item_registry().id_of(name).unwrap() as u32;
        let helmet = id("diamond_helmet");
        let mut inv = PlayerInventory::new();
        // A worn helmet at full-ish durability is a single non-stackable stack.
        inv.set_slot(SLOT_ARMOR_LAST, Stack::of(helmet, 1));
        let before = inv.slot(SLOT_ARMOR_LAST);

        let leftover = inv.add(helmet, 1);
        assert_eq!(leftover, 0, "the spare helmet fits in the backpack");
        assert_eq!(
            inv.slot(SLOT_ARMOR_LAST),
            before,
            "the worn helmet must not be touched"
        );
        assert_eq!(inv.slot(0), Stack::of(helmet, 1), "it went to slot 0");
    }

    /// F04: `getSlotWithRemainingSpace` order is selected -> 40 -> 0..35.
    #[test]
    fn f04_merge_order_is_selected_then_offhand_then_backpack() {
        let mut inv = PlayerInventory::new();
        inv.set_selected(3);
        inv.set_slot(3, Stack::of(5, 60));
        inv.set_slot(SLOT_OFFHAND, Stack::of(5, 60));
        inv.set_slot(0, Stack::of(5, 60));

        // 4 spare units: selected grabs them first, then offhand, then slot 0.
        assert_eq!(inv.add(5, 4), 0);
        assert_eq!(inv.slot(3).count, 64, "selected slot is the first target");
        assert_eq!(inv.slot(SLOT_OFFHAND).count, 60);
        assert_eq!(inv.slot(0).count, 60);

        assert_eq!(inv.add(5, 8), 0);
        assert_eq!(inv.slot(3).count, 64);
        assert_eq!(inv.slot(SLOT_OFFHAND).count, 64, "offhand is second");
        assert_eq!(inv.slot(0).count, 64, "then the backpack");
    }

    /// F04 conservation: `space_for` must never over-report, or a caller that
    /// trusts it will destroy the difference.
    #[test]
    fn f04_space_for_matches_what_add_actually_accepts() {
        let mut inv = PlayerInventory::new();
        inv.set_slot(0, Stack::of(5, 60));
        inv.set_slot(SLOT_OFFHAND, Stack::of(5, 63));
        inv.set_slot(SLOT_ARMOR_LAST, Stack::of(5, 1)); // worn, not a target

        let probe = Stack::of(5, 1);
        let predicted = inv.space_for(&probe);
        let mut copy = inv.clone();
        let leftover = copy.add(5, predicted);
        assert_eq!(leftover, 0, "space_for must not under-report");
        // And it must not over-report either: one more unit has nowhere to go.
        let mut copy2 = inv.clone();
        assert_eq!(
            copy2.add(5, predicted + 1),
            1,
            "space_for must not over-report"
        );
        assert_eq!(inv.slot(SLOT_ARMOR_LAST).count, 1, "armour untouched");
    }

    /// F04: `take_from_inventory` must consume the stack's own components
    /// instead of rebuilding a bare `Stack::of`.
    #[test]
    fn f04_take_from_inventory_preserves_the_component_patch() {
        let id = |name: &str| crate::items::item_registry().id_of(name).unwrap() as u32;
        let sword = id("diamond_sword");
        let mut inv = PlayerInventory::new();
        inv.set_slot(0, Stack::damaged(sword, 1, 37));
        // A second, pristine sword in slot 1.
        inv.set_slot(1, Stack::of(sword, 1));

        crate::block_interaction::take_from_inventory_for_test(&mut inv, sword, 1);
        // Slot 0 was consumed; slot 1 is untouched and still pristine.
        assert!(inv.slot(0).is_empty() || inv.slot(0).raw_damage() == 0);
        assert_eq!(inv.slot(1).raw_damage(), 0);
    }

    #[test]
    fn set_content_and_set_slot_layouts() {
        let mut inv = PlayerInventory::new();
        inv.add(3, 5);
        let menu = inv.menu_stacks();
        assert_eq!(menu.len(), MENU_SLOTS);
        assert_eq!(menu[36], Stack::of(3, 5), "inventory slot 0 is menu slot 36");
        let body = encode_set_content(PLAYER_CONTAINER_ID, 0, &menu, &Stack::EMPTY);
        // [container id][state id][46][45 empty stacks][1 four-byte stack][carried]
        assert_eq!(&body[..2], &[0x00, 0x00]);
        assert_eq!(body[2], 46);
        assert_eq!(body.len(), 3 + 45 + 4 + 1);
        assert_eq!(body[3 + 36], 0x05, "count of the dirt stack at menu slot 36");

        let slot = encode_set_slot(PLAYER_CONTAINER_ID, 1, 36, &Stack::of(3, 5));
        // [container 0][state 1][short slot = 0x0024][count 5][holder][0][0]
        assert_eq!(&slot[..2], &[0x00, 0x01]);
        assert_eq!(&slot[2..4], &[0x00, 36], "slot is a BE short");
        assert_eq!(slot[4], 0x05);
    }

    #[test]
    fn held_slot_packets_are_short_and_varint() {
        assert_eq!(encode_set_held_slot(3), vec![3]);
        assert_eq!(decode_set_carried_item(&[0, 3]), Some(3));
        assert_eq!(decode_set_carried_item(&[0xFF, 0xFF]), None, "negative slot");
        assert_eq!(decode_set_carried_item(&[0]), None, "truncated");
    }
}

#[cfg(test)]
mod official_component_patch_tests {
    use super::*;
    #[test]
    fn official_damage_and_repair_stack_framing() {
        let rows: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/component_patch_26_3.json")).unwrap();
        for row in rows.as_array().unwrap() {
            let name = row["name"].as_str().unwrap();
            if !["damage_only","repair_only","legacy_safe"].contains(&name) { continue; }
            let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
            let mut stack = Stack::of(row["item_id"].as_u64().unwrap() as u32,1);
            if name != "repair_only" { stack.set_damage(120); }
            if name == "repair_only" { stack.set_repair_cost(300); }
            if name == "legacy_safe" { stack.set_repair_cost(5);stack.set_custom_name(ItemName::from_anvil_request("Rope😀").unwrap()); }
            let mut encoded=Vec::new();write_stack(&mut encoded,&stack);
            assert_eq!(encoded,wire,"official {name} framing");
            let mut off=0;assert_eq!(read_stack(&wire,&mut off),Some(stack));assert_eq!(off,wire.len());
        }
    }
}

#[cfg(test)]
mod official_air_tests {
    #[test]
    fn raw_air_item_decodes_as_empty_like_the_official_optional_codec() {
        let mut off=0;assert_eq!(super::read_stack(&[1,0,0,0],&mut off),Some(super::Stack::EMPTY));assert_eq!(off,4);
        let mut encoded=Vec::new();super::write_stack(&mut encoded,&super::Stack::of(0,1));assert_eq!(encoded,[0]);
    }
}
