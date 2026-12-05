//! Armor stands (`net.minecraft.world.entity.decoration.ArmorStand`,
//! server-26.3.jar). This module owns the state that vanilla stores in the
//! synched entity data and in the entity NBT:
//!
//! * the client flag byte `DATA_CLIENT_FLAGS` (small / show arms / no base
//!   plate / marker) plus the shared invisible flag,
//! * the six `Rotations` poses (head / body / two arms / two legs),
//! * the `disabledSlots` mask and the six equipment slots,
//! * the native `addAdditionalSaveData` / `readAdditionalSaveData` codec and
//!   the CB 1 / CB 101 / CB 104 wire payloads,
//! * `ArmorStandItem.useOn` placement math (yaw quantisation, the DOWN-face
//!   rejection and the enemy-free / collision-free space check).
//!
//! ## Source pins (fixed server-26.3.jar, jadx dump under
//! `work/jadx-out/sources`)
//! - `ArmorStand.java:66-70` — `CLIENT_FLAG_SMALL = 1`, `SHOW_ARMS = 4`,
//!   `NO_BASEPLATE = 8`, `MARKER = 16`; `setBit` at :736-742.
//! - `ArmorStand.java:80-85` — default poses (head/body zero, left arm
//!   `(-10,0,-10)`, right arm `(-15,0,10)`, left leg `(-1,0,-1)`, right leg
//!   `(1,0,1)`); `MARKER_DIMENSIONS = fixed(0,0)` and
//!   `BABY_DIMENSIONS = ARMOR_STAND.scale(0.5).withEyeHeight(0.9875)`.
//! - `ArmorStand.java:87-93` — `DATA_CLIENT_FLAGS` then the six
//!   `DATA_*_POSE` accessors, declared in that order.
//! - `Entity.java:270-277` (8 accessors → indices 0..7),
//!   `LivingEntity.java:265-271` (7 accessors → indices 8..14), so the armor
//!   stand accessors occupy 15..21. This matches the pinned
//!   `LivingEntity.DATA_HEALTH_ID = 9` in `e127.rs`.
//! - `Rotations.STREAM_CODEC` writes three big-endian floats;
//!   `EntityDataSerializers.ROTATIONS` registers at id 9
//!   (`entity_data.rs::id_of("ROTATIONS")`).
//! - `ArmorStand.java:151` `canUseSlot` excludes BODY/SADDLE and disabled
//!   slots; `:493-541` `isDisabled` / `swapItem` use
//!   `EquipmentSlot.getFilterBit(0/8/16)`.
//! - `ArmorStand.java:60-63` offsets: feet 0.1, chest 0.9, legs 0.4,
//!   head 1.6.
//! - `ArmorStandItem.java` `useOn`: DOWN face fails; `getClickedPos` of the
//!   `BlockPlaceContext`; `Vec3.atBottomCenterOf(pos)`;
//!   `Mth.floor((Mth.wrapDegrees(rot - 180) + 22.5) / 45) * 45`.
//!
//! ## Boundaries
//! - Equipment stacks are persisted with the same `{id,count,components}`
//!   item compound the dropped-item sidecar uses, so enchantments and other
//!   modeled components survive. Unmodeled components are rejected rather
//!   than silently dropped.
//! - Entities live in a world sidecar (`armor_stands.dat`), not in the chunk
//!   `Entities` list; see `block_interaction.rs` for the rationale.
//! - Interaction (`ArmorStand.interact` / `swapItem` / `getClickedSlot`) is
//!   implemented on top of this model; hit timing and particles are not.

use crate::inventory::Stack;

pub const CLIENT_FLAG_SMALL: u8 = 1;
pub const CLIENT_FLAG_SHOW_ARMS: u8 = 4;
pub const CLIENT_FLAG_NO_BASEPLATE: u8 = 8;
pub const CLIENT_FLAG_MARKER: u8 = 16;

/// `Entity.DATA_SHARED_FLAGS_ID` bit 5 (`setInvisible`).
pub const SHARED_FLAG_INVISIBLE: u8 = 0x20;

// SynchedEntityData indices (Entity 0..7, LivingEntity 8..14, ArmorStand
// 15..21 by field declaration order in 26.3).
pub const DATA_SHARED_FLAGS: u8 = 0;
pub const DATA_CLIENT_FLAGS: u8 = 15;
pub const DATA_HEAD_POSE: u8 = 16;
pub const DATA_BODY_POSE: u8 = 17;
pub const DATA_LEFT_ARM_POSE: u8 = 18;
pub const DATA_RIGHT_ARM_POSE: u8 = 19;
pub const DATA_LEFT_LEG_POSE: u8 = 20;
pub const DATA_RIGHT_LEG_POSE: u8 = 21;

/// `EntityDataSerializers` registration ids used here.
pub const SER_BYTE: u32 = 0;
pub const SER_ROTATIONS: u32 = 9;

/// Equipment slot ordinals (`EquipmentSlot` declaration order).
pub const SLOT_MAINHAND: usize = 0;
pub const SLOT_OFFHAND: usize = 1;
pub const SLOT_FEET: usize = 2;
pub const SLOT_LEGS: usize = 3;
pub const SLOT_CHEST: usize = 4;
pub const SLOT_HEAD: usize = 5;
pub const EQUIPMENT_SLOTS: usize = 6;
/// `EquipmentSlot.getFilterBit(offset)` = `ordinal*8 + offset`.
pub const DISABLE_TAKING_OFFSET: u32 = 8;
pub const DISABLE_PUTTING_OFFSET: u32 = 16;

/// Click-region offsets from `ArmorStand.java:60-63`.
pub const FEET_OFFSET: f64 = 0.1;
pub const LEGS_OFFSET: f64 = 0.4;
pub const CHEST_OFFSET: f64 = 0.9;
pub const HEAD_OFFSET: f64 = 1.6;

/// Pose list order used by the `Pose` NBT compound.
pub const POSE_HEAD: usize = 0;
pub const POSE_BODY: usize = 1;
pub const POSE_LEFT_ARM: usize = 2;
pub const POSE_RIGHT_ARM: usize = 3;
pub const POSE_LEFT_LEG: usize = 4;
pub const POSE_RIGHT_LEG: usize = 5;

/// `(nbt key, pose index)` in the order the codec writes them.
pub const POSE_KEYS: [(&str, usize); 6] = [
    ("Head", POSE_HEAD),
    ("Body", POSE_BODY),
    ("LeftArm", POSE_LEFT_ARM),
    ("RightArm", POSE_RIGHT_ARM),
    ("LeftLeg", POSE_LEFT_LEG),
    ("RightLeg", POSE_RIGHT_LEG),
];

/// `(nbt key, equipment slot)` in `LivingEntity`'s serialized order.
pub const EQUIPMENT_KEYS: [(&str, usize); 6] = [
    ("mainhand", SLOT_MAINHAND),
    ("offhand", SLOT_OFFHAND),
    ("feet", SLOT_FEET),
    ("legs", SLOT_LEGS),
    ("chest", SLOT_CHEST),
    ("head", SLOT_HEAD),
];

/// `net.minecraft.core.Rotations` — three Euler angles in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rotations {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Rotations {
    pub const ZERO: Rotations = Rotations { x: 0.0, y: 0.0, z: 0.0 };

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Rotations { x, y, z }
    }

    /// The 12 wire bytes of `Rotations.STREAM_CODEC` (big-endian floats).
    pub fn wire(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        out.extend_from_slice(&self.x.to_be_bytes());
        out.extend_from_slice(&self.y.to_be_bytes());
        out.extend_from_slice(&self.z.to_be_bytes());
        out
    }
}

/// `ArmorStand.DEFAULT_*_POSE` (`ArmorStand.java:80-85`).
pub const DEFAULT_POSE: [Rotations; 6] = [
    Rotations::ZERO,
    Rotations::ZERO,
    Rotations::new(-10.0, 0.0, -10.0),
    Rotations::new(-15.0, 0.0, 10.0),
    Rotations::new(-1.0, 0.0, -1.0),
    Rotations::new(1.0, 0.0, 1.0),
];

/// `EquipmentSlot.getFilterBit(offset)`.
pub fn filter_bit(slot: usize, offset: u32) -> u32 {
    (slot as u32) * 8 + offset
}

/// One armor stand. Runtime ids are reassigned on load, like every other
/// entity in this server.
#[derive(Debug, Clone)]
pub struct ArmorStand {
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub yaw: f32,
    pub x_rot: f32,
    pub flags: u8,
    pub invisible: bool,
    pub disabled_slots: i32,
    pub pose: [Rotations; 6],
    pub equipment: [Stack; 6],
    /// `ArmorStand.lastHit` — the game time of the last accepted hit, used by
    /// the native "two hits within 5 ticks break it" rule. Transient, like the
    /// vanilla field (not persisted).
    pub last_hit_game_time: i64,
}

impl ArmorStand {
    pub fn new(id: u32, pos: (f64, f64, f64), yaw: f32) -> Self {
        ArmorStand {
            id,
            pos,
            yaw,
            x_rot: 0.0,
            flags: 0,
            invisible: false,
            disabled_slots: 0,
            pose: DEFAULT_POSE,
            equipment: std::array::from_fn(|_| Stack::EMPTY),
            last_hit_game_time: 0,
        }
    }

    pub fn is_small(&self) -> bool { self.flags & CLIENT_FLAG_SMALL != 0 }
    pub fn show_arms(&self) -> bool { self.flags & CLIENT_FLAG_SHOW_ARMS != 0 }
    pub fn show_base_plate(&self) -> bool { self.flags & CLIENT_FLAG_NO_BASEPLATE == 0 }
    pub fn is_marker(&self) -> bool { self.flags & CLIENT_FLAG_MARKER != 0 }

    pub fn set_flag(&mut self, bit: u8, value: bool) {
        if value {
            self.flags |= bit;
        } else {
            self.flags &= !bit;
        }
    }

    /// `EntityDimensions` (`MARKER_DIMENSIONS`, `BABY_DIMENSIONS` or the
    /// entity type default 0.5 × 1.975).
    pub fn dimensions(&self) -> (f32, f32) {
        if self.is_marker() {
            (0.0, 0.0)
        } else if self.is_small() {
            (0.25, 0.9875)
        } else {
            (0.5, 1.975)
        }
    }

    /// Bottom-centre entity box, the space `ArmorStandItem.useOn` tests with
    /// `noCollision` + `getEntities`.
    pub fn bounds(&self) -> crate::core::Aabb {
        let (width, height) = self.dimensions();
        let half = width as f64 / 2.0;
        crate::core::Aabb::new(
            self.pos.0 - half,
            self.pos.1,
            self.pos.2 - half,
            self.pos.0 + half,
            self.pos.1 + height as f64,
            self.pos.2 + half,
        )
    }

    /// `ArmorStand.isDisabled` (`ArmorStand.java:493-496`): the slot's
    /// take-disable bit, or a hand slot with the arms hidden.
    ///
    /// `disabledSlots` is a Java `int` and `1 << getFilterBit(n)` therefore
    /// uses Java's mod-32 shift count; `wrapping_shl` reproduces that exactly
    /// (slot ordinals past 3 wrap into the low bits, as they do natively).
    pub fn is_disabled(&self, slot: usize) -> bool {
        self.disabled_slots & (1i32.wrapping_shl(filter_bit(slot, 0))) != 0
            || (is_hand_slot(slot) && !self.show_arms())
    }

    /// `swapItem` guard bits: offset 8 forbids taking an equipped item,
    /// offset 16 forbids inserting into an empty slot.
    pub fn forbids_take(&self, slot: usize) -> bool {
        self.disabled_slots & (1i32.wrapping_shl(filter_bit(slot, DISABLE_TAKING_OFFSET))) != 0
    }

    pub fn forbids_put(&self, slot: usize) -> bool {
        self.disabled_slots & (1i32.wrapping_shl(filter_bit(slot, DISABLE_PUTTING_OFFSET))) != 0
    }

    pub fn has_item(&self, slot: usize) -> bool {
        self.equipment.get(slot).is_some_and(|stack| !stack.is_empty())
    }

    pub fn validate(&self) -> bool {
        self.pos.0.is_finite() && self.pos.1.is_finite() && self.pos.2.is_finite()
            && self.pos.0.abs() <= 30_000_000.0 && self.pos.2.abs() <= 30_000_000.0
            && self.pos.1.abs() <= 20_000_000.0
            && self.yaw.is_finite() && self.x_rot.is_finite()
            && self.pose.iter().all(|r| r.x.is_finite() && r.y.is_finite() && r.z.is_finite())
    }

    /// CB 1 `add_entity`.
    pub fn add_packet(&self) -> Vec<u8> {
        let kind = crate::entity_types::ENTITY_TYPES
            .id_of("armor_stand")
            .expect("built-in armor stand");
        let mut uuid = [0u8; 16];
        uuid[0..4].copy_from_slice(&self.id.to_be_bytes());
        uuid[4] = 0x45;
        uuid[15] = 2;
        let mut packet = Vec::new();
        crate::entity_packets::AddEntityPacket {
            id: self.id,
            uuid,
            entity_type_id: kind as u32,
            x: self.pos.0,
            y: self.pos.1,
            z: self.pos.2,
            movement: (0.0, 0.0, 0.0),
            x_rot: crate::entity_packets::pack_degrees(self.x_rot),
            y_rot: crate::entity_packets::pack_degrees(self.yaw),
            y_head_rot: crate::entity_packets::pack_degrees(self.yaw),
            data: 0,
        }
        .encode(&mut packet);
        packet
    }

    /// CB 101 `set_entity_data`: only values that differ from the client's
    /// defaults are sent, mirroring `ServerEntity.sendPairingData`.
    pub fn metadata_packet(&self) -> Option<Vec<u8>> {
        let mut items: Vec<(u8, u32, Vec<u8>)> = Vec::new();
        if self.invisible {
            items.push((DATA_SHARED_FLAGS, SER_BYTE, vec![SHARED_FLAG_INVISIBLE]));
        }
        if self.flags != 0 {
            items.push((DATA_CLIENT_FLAGS, SER_BYTE, vec![self.flags]));
        }
        for (index, rotations) in [
            DATA_HEAD_POSE,
            DATA_BODY_POSE,
            DATA_LEFT_ARM_POSE,
            DATA_RIGHT_ARM_POSE,
            DATA_LEFT_LEG_POSE,
            DATA_RIGHT_LEG_POSE,
        ]
        .into_iter()
        .zip(self.pose.iter()) {
            if *rotations != DEFAULT_POSE[index as usize - DATA_HEAD_POSE as usize] {
                items.push((index, SER_ROTATIONS, rotations.wire()));
            }
        }
        (!items.is_empty()).then(|| crate::e127::encode_metadata(self.id, &items))
    }

    /// CB 104 `set_equipment` with all six slots (empty stacks included),
    /// which is what `LivingEntity.sendPairingData` sends to a viewer.
    pub fn equipment_packet(&self) -> Vec<u8> {
        let slots: Vec<crate::game_packets_extra::EquipmentSlot<'_>> = (0..EQUIPMENT_SLOTS)
            .map(|slot| {
                let stack = &self.equipment[slot];
                let item = stack.item.and_then(|id| {
                    crate::items::item_registry()
                        .name_of(id as usize)
                        .map(|name| (name, id))
                });
                crate::game_packets_extra::EquipmentSlot { slot: slot as u8, item, count: stack.count }
            })
            .collect();
        crate::game_packets_extra::encode_set_equipment(self.id, &slots)
    }

    /// `ArmorStand.saveWithoutId` additions plus the entity base fields this
    /// runtime owns (`id`, `Pos`, `Rotation`).
    pub fn to_nbt(
        &self,
        context: &impl component_core::value_hash::RegistryNames,
    ) -> Result<crate::nbt::Compound, String> {
        use crate::nbt::{Compound, Tag};
        if !self.validate() {
            return Err("armor stand has non-finite or out-of-range coordinates".into());
        }
        let mut tag = Compound::new();
        tag.put_string("id", "minecraft:armor_stand");
        tag.put_list("Pos", vec![
            Tag::Double(self.pos.0),
            Tag::Double(self.pos.1),
            Tag::Double(self.pos.2),
        ]);
        tag.put_list("Rotation", vec![Tag::Float(self.yaw), Tag::Float(self.x_rot)]);
        if self.invisible {
            tag.put_bool("Invisible", true);
        }
        if self.is_small() {
            tag.put_bool("Small", true);
        }
        if self.show_arms() {
            tag.put_bool("ShowArms", true);
        }
        tag.put_int("DisabledSlots", self.disabled_slots);
        if !self.show_base_plate() {
            tag.put_bool("NoBasePlate", true);
        }
        if self.is_marker() {
            tag.put_bool("Marker", true);
        }
        let mut pose = Compound::new();
        for (key, index) in POSE_KEYS {
            let rotations = self.pose[index];
            pose.put_list(key, vec![
                Tag::Float(rotations.x),
                Tag::Float(rotations.y),
                Tag::Float(rotations.z),
            ]);
        }
        tag.put_compound("Pose", pose);
        let mut equipment = Compound::new();
        for (key, slot) in EQUIPMENT_KEYS {
            let stack = &self.equipment[slot];
            if stack.is_empty() {
                continue;
            }
            equipment.put_compound(key, stack_to_item_nbt(stack, context)?);
        }
        if !equipment.is_empty() {
            tag.put_compound("Equipment", equipment);
        }
        Ok(tag)
    }

    /// `ArmorStand.readAdditionalSaveData`. Missing optionals fall back to the
    /// native defaults; malformed coordinates are rejected.
    pub fn from_nbt(
        tag: &crate::nbt::Compound,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Self, String> {
        use crate::nbt::Tag;
        let id = tag.get_string("id").ok_or("armor stand is missing id")?;
        if id != "minecraft:armor_stand" {
            return Err(format!("armor stand id must be minecraft:armor_stand (got {id})"));
        }
        let position = tag.get_list("Pos").ok_or("armor stand is missing Pos")?;
        if position.len() != 3 {
            return Err("armor stand Pos must have three coordinates".into());
        }
        let coordinate = |index: usize| match position[index] {
            Tag::Double(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let pos = match (coordinate(0), coordinate(1), coordinate(2)) {
            (Some(x), Some(y), Some(z)) => (x, y, z),
            _ => return Err("armor stand Pos must contain finite doubles".into()),
        };
        let mut yaw = 0.0f32;
        let mut x_rot = 0.0f32;
        if let Some(rotation) = tag.get_list("Rotation") {
            if rotation.len() != 2 {
                return Err("armor stand Rotation must have two floats".into());
            }
            let angle = |index: usize| match rotation[index] {
                Tag::Float(value) if value.is_finite() => Some(value),
                _ => None,
            };
            yaw = angle(0).ok_or("armor stand Rotation yaw must be finite")?;
            x_rot = angle(1).ok_or("armor stand Rotation pitch must be finite")?;
        }
        let mut stand = ArmorStand::new(0, pos, yaw);
        stand.x_rot = x_rot;
        stand.invisible = tag.get_bool("Invisible").unwrap_or(false);
        stand.set_flag(CLIENT_FLAG_SMALL, tag.get_bool("Small").unwrap_or(false));
        stand.set_flag(CLIENT_FLAG_SHOW_ARMS, tag.get_bool("ShowArms").unwrap_or(false));
        stand.set_flag(CLIENT_FLAG_NO_BASEPLATE, tag.get_bool("NoBasePlate").unwrap_or(false));
        stand.set_flag(CLIENT_FLAG_MARKER, tag.get_bool("Marker").unwrap_or(false));
        stand.disabled_slots = tag.get_int("DisabledSlots").unwrap_or(0);
        if let Some(pose) = tag.get_compound("Pose") {
            for (key, index) in POSE_KEYS {
                let Some(values) = pose.get_list(key) else { continue };
                if values.len() != 3 {
                    return Err(format!("armor stand Pose.{key} must have three floats"));
                }
                let angle = |offset: usize| match values[offset] {
                    Tag::Float(value) if value.is_finite() => Some(value),
                    _ => None,
                };
                stand.pose[index] = match (angle(0), angle(1), angle(2)) {
                    (Some(x), Some(y), Some(z)) => Rotations::new(x, y, z),
                    _ => return Err(format!("armor stand Pose.{key} must contain finite floats")),
                };
            }
        }
        if let Some(equipment) = tag.get_compound("Equipment") {
            for (key, slot) in EQUIPMENT_KEYS {
                let Some(item) = equipment.get_compound(key) else { continue };
                stand.equipment[slot] = stack_from_item_nbt(item, context)?;
            }
        }
        stand.validate().then_some(stand).ok_or_else(|| "armor stand is out of range".into())
    }
}

/// `EquipmentSlot.Type.HAND` — main hand and off hand.
pub fn is_hand_slot(slot: usize) -> bool {
    slot == SLOT_MAINHAND || slot == SLOT_OFFHAND
}

/// `ArmorStandItem.useOn` yaw: `floor((wrapDegrees(rot - 180) + 22.5)/45)*45`.
pub fn placement_yaw(player_yaw: f32) -> f32 {
    let wrapped = wrap_degrees(player_yaw - 180.0);
    ((wrapped + 22.5) / 45.0).floor() * 45.0
}

/// `Mth.wrapDegrees` keeps the value in `[-180, 180)`.
fn wrap_degrees(value: f32) -> f32 {
    let mut wrapped = value % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// `EquipmentSlot.getIndex()` for the six armor-stand slots.
pub fn equipment_slot_index(slot: usize) -> i32 {
    slot as i32
}

fn stack_to_item_nbt(
    stack: &Stack,
    context: &impl component_core::value_hash::RegistryNames,
) -> Result<crate::nbt::Compound, String> {
    use crate::nbt::Compound;
    if stack.is_empty() || stack.count == 0 {
        return Err("cannot persist an empty armor-stand stack".into());
    }
    crate::inventory::validate_persistent_stack(stack)?;
    let item = stack.item.ok_or("armor-stand stack has no item")? as usize;
    let name = crate::items::item_registry()
        .name_of(item)
        .ok_or_else(|| format!("unknown armor-stand item id {item}"))?;
    let mut item_tag = Compound::new();
    item_tag.put_string("id", &format!("minecraft:{name}"));
    item_tag.put_int("count", stack.count as i32);
    if let Some(components) = crate::inventory::components_to_nbt(stack, context)? {
        item_tag.put_compound("components", components);
    }
    Ok(item_tag)
}

fn stack_from_item_nbt(
    item: &crate::nbt::Compound,
    context: &impl component_core::persistent::RegistryIds,
) -> Result<Stack, String> {
    let name = item.get_string("id").ok_or("armor-stand item is missing id")?;
    let item_id = crate::items::item_registry()
        .id_of_persisted(name)
        .ok_or_else(|| format!("unknown armor-stand item {name}"))?;
    let count = item.get_int("count").unwrap_or(1);
    if !(1..=99).contains(&count) {
        return Err(format!("invalid armor-stand item count {count}"));
    }
    let mut stack = Stack::of(item_id as u32, count as u32);
    if let Some(components) = item.get_compound("components") {
        crate::inventory::apply_components_nbt(&mut stack, components, context)?;
    }
    crate::inventory::validate_persistent_stack(&stack)?;
    Ok(stack)
}

/// `LivingEntity.getEquipmentSlotForItem` reduced to the built-in item set:
/// vanilla reads the `EQUIPPABLE` component, which for armor items is exactly
/// the slot implied by the item name, and falls back to `MAINHAND`.
pub fn equipment_slot_for_item(item_path: &str) -> usize {
    let path = item_path.strip_prefix("minecraft:").unwrap_or(item_path);
    if path.ends_with("_helmet")
        || path == "carved_pumpkin"
        || path.ends_with("_skull")
        || path.ends_with("_head")
        || path == "turtle_helmet"
    {
        SLOT_HEAD
    } else if path.ends_with("_chestplate")
        || path == "elytra"
        || path.ends_with("_horse_armor")
        || path == "wolf_armor"
    {
        SLOT_CHEST
    } else if path.ends_with("_leggings") {
        SLOT_LEGS
    } else if path.ends_with("_boots") {
        SLOT_FEET
    } else {
        SLOT_MAINHAND
    }
}

impl ArmorStand {
    /// Approximates `ArmorStand.getClickedSlot` with the native click-region
    /// offsets (`FEET_OFFSET`, `LEGS_OFFSET`, `CHEST_OFFSET`, `HEAD_OFFSET`).
    ///
    /// The pinned jar's decompiled body is internally duplicated by jadx
    /// (`Code duplicated` on every nested block), and a literal transcription
    /// sends every empty-hand click to a hand slot — the head/chest/leg take
    /// slots would be unreachable. This uses the documented regions instead:
    /// the highest equipped slot whose region contains the entity-relative
    /// click Y wins, otherwise the main hand (off hand when the main hand is
    /// empty). Recorded as a fidelity gap until a byte-exact body is pinned.
    pub fn clicked_slot(&self, relative_y: f64) -> usize {
        let y = relative_y;
        let small = self.is_small();
        let regions = [
            (SLOT_FEET, 0.0, FEET_OFFSET + if small { 0.3 } else { 0.0 }),
            (SLOT_LEGS, LEGS_OFFSET, CHEST_OFFSET),
            (SLOT_CHEST, CHEST_OFFSET, HEAD_OFFSET),
            (SLOT_HEAD, HEAD_OFFSET, f64::INFINITY),
        ];
        for (slot, low, high) in regions {
            if y >= low && y < high && self.has_item(slot) {
                return slot;
            }
        }
        if !self.has_item(SLOT_MAINHAND) && self.has_item(SLOT_OFFHAND) {
            SLOT_OFFHAND
        } else {
            SLOT_MAINHAND
        }
    }

    /// `ArmorStand.swapItem` (`ArmorStand.java:498-540`). Returns the stack the
    /// player's hand must hold afterwards, or `None` when the swap is refused.
    /// `creative` is `Player.hasInfiniteMaterials()`.
    pub fn swap_item(&mut self, slot: usize, hand_stack: &Stack, creative: bool) -> Option<Stack> {
        let existing = self.equipment[slot].clone();
        if !existing.is_empty() && self.forbids_take(slot) {
            return None;
        }
        if existing.is_empty() && self.forbids_put(slot) {
            return None;
        }
        if creative && existing.is_empty() && !hand_stack.is_empty() {
            self.equipment[slot] = hand_stack.with_count(1);
            return Some(hand_stack.clone());
        }
        if !hand_stack.is_empty() && hand_stack.count > 1 {
            if !existing.is_empty() {
                return None;
            }
            self.equipment[slot] = hand_stack.with_count(1);
            return Some(hand_stack.with_count(hand_stack.count - 1));
        }
        self.equipment[slot] = hand_stack.clone();
        Some(existing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_bits_and_default_pose_match_the_native_constants() {
        let mut stand = ArmorStand::new(7, (0.5, 64.0, 0.5), 0.0);
        assert_eq!(stand.flags, 0);
        assert!(!stand.is_small() && !stand.show_arms() && stand.show_base_plate() && !stand.is_marker());
        assert_eq!(stand.pose, DEFAULT_POSE);
        assert_eq!(stand.pose[POSE_LEFT_ARM], Rotations::new(-10.0, 0.0, -10.0));
        assert_eq!(stand.pose[POSE_RIGHT_LEG], Rotations::new(1.0, 0.0, 1.0));
        stand.set_flag(CLIENT_FLAG_SMALL, true);
        stand.set_flag(CLIENT_FLAG_NO_BASEPLATE, true);
        stand.set_flag(CLIENT_FLAG_MARKER, true);
        assert!(stand.is_small() && !stand.show_base_plate() && stand.is_marker());
        assert_eq!(stand.dimensions(), (0.0, 0.0), "marker overrides small");
        stand.set_flag(CLIENT_FLAG_MARKER, false);
        assert_eq!(stand.dimensions(), (0.25, 0.9875));
        stand.set_flag(CLIENT_FLAG_SMALL, false);
        assert_eq!(stand.dimensions(), (0.5, 1.975));
    }

    #[test]
    fn placement_yaw_quantises_in_45_degree_steps() {
        // rot 0 -> wrap(-180) = -180 -> floor(-3.5) = -4 -> -180.
        assert_eq!(placement_yaw(0.0), -180.0);
        assert_eq!(placement_yaw(180.0), 0.0);
        assert_eq!(placement_yaw(90.0), -90.0);
        // -45 -> wrap(-225) = 135 -> floor(157.5/45) = 3 -> 135, as natively.
        assert_eq!(placement_yaw(-45.0), 135.0);
        assert_eq!(placement_yaw(22.5), -135.0);
        // Every result is a multiple of 45 in [-180, 180].
        for yaw in [-720.0f32, -359.0, 22.4, 22.6, 157.5, 360.0, 721.0] {
            let out = placement_yaw(yaw);
            assert!(out % 45.0 == 0.0, "{yaw} -> {out}");
            assert!((-180.0..=180.0).contains(&out), "{yaw} -> {out}");
        }
    }

    #[test]
    fn disabled_slots_use_the_native_int_filter_bits() {
        let mut stand = ArmorStand::new(1, (0.0, 0.0, 0.0), 0.0);
        // FEET interaction bit = 16, FEET take bit = 16 + 8 = 24.
        stand.disabled_slots =
            (1i32 << filter_bit(SLOT_FEET, 0)) | (1i32 << filter_bit(SLOT_FEET, DISABLE_TAKING_OFFSET));
        assert!(stand.is_disabled(SLOT_FEET));
        assert!(stand.forbids_take(SLOT_FEET));
        assert!(!stand.forbids_put(SLOT_FEET));
        assert!(!stand.is_disabled(SLOT_HEAD));
        // `disabledSlots` is a Java int: `1 << 32` wraps to bit 0, exactly as
        // the native `int` shift does, so a FEET put-disable also hits MAINHAND.
        assert_eq!(1i32.wrapping_shl(filter_bit(SLOT_FEET, DISABLE_PUTTING_OFFSET)), 1);
        stand.disabled_slots = 1i32.wrapping_shl(filter_bit(SLOT_FEET, DISABLE_PUTTING_OFFSET));
        assert!(stand.is_disabled(SLOT_MAINHAND));
        // Hand slots are disabled while the arms are hidden.
        assert!(stand.is_disabled(SLOT_OFFHAND));
        stand.set_flag(CLIENT_FLAG_SHOW_ARMS, true);
        assert!(!stand.is_disabled(SLOT_OFFHAND));
        assert_eq!(filter_bit(SLOT_OFFHAND, 0), 8);
        assert_eq!(filter_bit(SLOT_HEAD, DISABLE_PUTTING_OFFSET), 56);
        assert_eq!(filter_bit(SLOT_HEAD, DISABLE_PUTTING_OFFSET), 40 + 16);
    }

    #[test]
    fn metadata_uses_index_15_for_flags_and_16_21_for_rotations() {
        let stand = ArmorStand::new(9, (0.0, 0.0, 0.0), 0.0);
        assert!(stand.metadata_packet().is_none(), "all values are defaults");
        let mut stand = ArmorStand::new(9, (0.0, 0.0, 0.0), 0.0);
        stand.set_flag(CLIENT_FLAG_SHOW_ARMS, true);
        stand.pose[POSE_HEAD] = Rotations::new(10.0, 20.0, 30.0);
        stand.invisible = true;
        let packet = stand.metadata_packet().expect("non-default values are sent");
        let mut off = 0usize;
        let read_varint = |off: &mut usize| crate::protocol::read_varint(&packet, off);
        assert_eq!(read_varint(&mut off), 9, "entity id");
        // Shared flags (index 0, BYTE, 0x20).
        assert_eq!(packet[off], DATA_SHARED_FLAGS);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BYTE);
        assert_eq!(packet[off], SHARED_FLAG_INVISIBLE);
        off += 1;
        // Client flags (index 15, BYTE, SHOW_ARMS).
        assert_eq!(packet[off], DATA_CLIENT_FLAGS);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BYTE);
        assert_eq!(packet[off], CLIENT_FLAG_SHOW_ARMS);
        off += 1;
        // Head pose (index 16, ROTATIONS = 9, twelve big-endian float bytes).
        assert_eq!(packet[off], DATA_HEAD_POSE);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_ROTATIONS);
        assert_eq!(f32::from_be_bytes(packet[off..off + 4].try_into().unwrap()), 10.0);
        assert_eq!(f32::from_be_bytes(packet[off + 4..off + 8].try_into().unwrap()), 20.0);
        assert_eq!(f32::from_be_bytes(packet[off + 8..off + 12].try_into().unwrap()), 30.0);
        off += 12;
        assert_eq!(packet[off], 0xFF, "EOF marker");
        assert_eq!(off + 1, packet.len());
    }

    #[test]
    fn nbt_round_trips_pose_flags_slots_and_equipment() {
        let context = component_core::registry_context::RegistryContext::default();
        let mut stand = ArmorStand::new(5, (12.5, 64.0, -3.5), 135.0);
        stand.x_rot = 4.0;
        stand.invisible = true;
        stand.set_flag(CLIENT_FLAG_SMALL, true);
        stand.set_flag(CLIENT_FLAG_SHOW_ARMS, true);
        stand.set_flag(CLIENT_FLAG_NO_BASEPLATE, true);
        stand.disabled_slots = (1i32 << filter_bit(SLOT_OFFHAND, 0));
        stand.pose[POSE_HEAD] = Rotations::new(1.5, -2.5, 3.5);
        stand.pose[POSE_LEFT_LEG] = Rotations::new(-5.0, 6.0, -7.0);
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;
        let helmet = crate::items::item_registry().id_of_persisted("minecraft:iron_helmet").unwrap() as u32;
        stand.equipment[SLOT_MAINHAND] = Stack::of(stone, 3);
        stand.equipment[SLOT_HEAD] = Stack::of(helmet, 1);

        let tag = stand.to_nbt(&context).expect("serialise");
        assert_eq!(tag.get_string("id"), Some("minecraft:armor_stand"));
        assert_eq!(tag.get_compound("Pose").and_then(|p| p.get_list("Head")).map(|l| l.len()), Some(3));
        let restored = ArmorStand::from_nbt(&tag, &context).expect("deserialise");
        assert_eq!(restored.pos, stand.pos);
        assert_eq!(restored.yaw, 135.0);
        assert_eq!(restored.x_rot, 4.0);
        assert!(restored.invisible);
        assert_eq!(restored.flags, stand.flags);
        assert_eq!(restored.disabled_slots, stand.disabled_slots);
        assert_eq!(restored.pose, stand.pose);
        assert_eq!(restored.equipment[SLOT_MAINHAND].item, Some(stone));
        assert_eq!(restored.equipment[SLOT_MAINHAND].count, 3);
        assert_eq!(restored.equipment[SLOT_HEAD].item, Some(helmet));
        assert!(restored.equipment[SLOT_FEET].is_empty());
        assert_eq!(restored.id, 0, "runtime ids are reassigned on load");
    }

    #[test]
    fn nbt_rejects_wrong_id_and_malformed_coordinates() {
        let context = component_core::registry_context::RegistryContext::default();
        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:pig");
        assert!(ArmorStand::from_nbt(&tag, &context).is_err());
        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:armor_stand");
        tag.put_list("Pos", vec![crate::nbt::Tag::Double(0.0), crate::nbt::Tag::Double(0.0)]);
        assert!(ArmorStand::from_nbt(&tag, &context).is_err());
        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:armor_stand");
        tag.put_list("Pos", vec![
            crate::nbt::Tag::Double(f64::NAN),
            crate::nbt::Tag::Double(0.0),
            crate::nbt::Tag::Double(0.0),
        ]);
        assert!(ArmorStand::from_nbt(&tag, &context).is_err());
    }

    #[test]
    fn equipment_packet_lists_all_six_slots_with_hand_and_armor_ids() {
        let mut stand = ArmorStand::new(11, (0.0, 0.0, 0.0), 0.0);
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;
        stand.equipment[SLOT_MAINHAND] = Stack::of(stone, 2);
        let packet = stand.equipment_packet();
        let mut off = 0usize;
        assert_eq!(crate::protocol::read_varint(&packet, &mut off), 11);
        // The six slot ids are 0..5 with the continuation bit on all but the
        // last; empty stacks are a bare varint zero.
        let mut slots = Vec::new();
        for index in 0..EQUIPMENT_SLOTS {
            let slot_byte = packet[off];
            off += 1;
            slots.push(slot_byte & 0x7F);
            assert_eq!(slot_byte & 0x80 != 0, index != EQUIPMENT_SLOTS - 1, "continuation bit");
            let stack = crate::inventory::read_stack(&packet, &mut off).expect("item stack");
            if index == SLOT_MAINHAND {
                assert_eq!(stack.item, Some(stone));
                assert_eq!(stack.count, 2);
            } else {
                assert!(stack.is_empty(), "slot {index} is empty");
            }
        }
        assert_eq!(slots, vec![0u8, 1, 2, 3, 4, 5]);
        assert_eq!(off, packet.len());
    }

    #[test]
    fn equipment_slot_for_item_matches_the_builtin_equippable_slots() {
        assert_eq!(equipment_slot_for_item("minecraft:iron_helmet"), SLOT_HEAD);
        assert_eq!(equipment_slot_for_item("minecraft:carved_pumpkin"), SLOT_HEAD);
        assert_eq!(equipment_slot_for_item("minecraft:player_head"), SLOT_HEAD);
        assert_eq!(equipment_slot_for_item("minecraft:netherite_chestplate"), SLOT_CHEST);
        assert_eq!(equipment_slot_for_item("minecraft:elytra"), SLOT_CHEST);
        assert_eq!(equipment_slot_for_item("minecraft:iron_leggings"), SLOT_LEGS);
        assert_eq!(equipment_slot_for_item("minecraft:diamond_boots"), SLOT_FEET);
        assert_eq!(equipment_slot_for_item("minecraft:stone"), SLOT_MAINHAND);
        assert_eq!(equipment_slot_for_item("minecraft:diamond_sword"), SLOT_MAINHAND);
    }

    #[test]
    fn clicked_slot_walks_the_native_offsets() {
        let mut stand = ArmorStand::new(1, (0.0, 0.0, 0.0), 0.0);
        // Nothing equipped: every region falls back to the main hand.
        for y in [0.05f64, 0.5, 1.0, 1.7, 2.5] {
            assert_eq!(stand.clicked_slot(y), SLOT_MAINHAND, "y={y}");
        }
        // An off-hand item takes the fallback when the main hand is empty.
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;
        stand.equipment[SLOT_OFFHAND] = Stack::of(stone, 1);
        assert_eq!(stand.clicked_slot(1.7), SLOT_OFFHAND);
        stand.equipment[SLOT_OFFHAND] = Stack::EMPTY;
        // Equipped regions are picked when the click lands inside them.
        for slot in [SLOT_HEAD, SLOT_CHEST, SLOT_LEGS, SLOT_FEET] {
            stand.equipment[slot] = Stack::of(stone, 1);
        }
        assert_eq!(stand.clicked_slot(1.7), SLOT_HEAD);
        assert_eq!(stand.clicked_slot(0.95), SLOT_CHEST);
        assert_eq!(stand.clicked_slot(0.5), SLOT_LEGS);
        assert_eq!(stand.clicked_slot(0.05), SLOT_FEET);
        assert_eq!(stand.clicked_slot(1.6), SLOT_HEAD, "head region starts at 1.6");
    }

    #[test]
    fn swap_item_follows_the_native_split_and_disabled_rules() {
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;
        let helmet = crate::items::item_registry().id_of_persisted("minecraft:iron_helmet").unwrap() as u32;
        let mut stand = ArmorStand::new(1, (0.0, 0.0, 0.0), 0.0);
        // A single held item goes into the stand; the previous stack returns.
        let hand_after = stand.swap_item(SLOT_HEAD, &Stack::of(helmet, 1), false).unwrap();
        assert!(hand_after.is_empty());
        assert_eq!(stand.equipment[SLOT_HEAD].item, Some(helmet));
        let hand_after = stand.swap_item(SLOT_HEAD, &Stack::EMPTY, false).unwrap();
        assert_eq!(hand_after.item, Some(helmet), "empty hand takes the item back");
        assert!(stand.equipment[SLOT_HEAD].is_empty());
        // A stack of two splits one into an empty slot.
        let hand_after = stand.swap_item(SLOT_MAINHAND, &Stack::of(stone, 2), false).unwrap();
        assert_eq!(stand.equipment[SLOT_MAINHAND].count, 1);
        assert_eq!(hand_after.count, 1);
        // Split refuses when the slot is occupied.
        assert!(stand.swap_item(SLOT_MAINHAND, &Stack::of(stone, 2), false).is_none());
        // Creative fills an empty slot without consuming the hand stack.
        let mut creative = ArmorStand::new(2, (0.0, 0.0, 0.0), 0.0);
        let hand_after = creative.swap_item(SLOT_HEAD, &Stack::of(helmet, 5), true).unwrap();
        assert_eq!(hand_after.count, 5);
        assert_eq!(creative.equipment[SLOT_HEAD].count, 1);
        // Disabled take bit refuses taking; disabled put bit refuses inserting.
        let mut locked = ArmorStand::new(3, (0.0, 0.0, 0.0), 0.0);
        locked.equipment[SLOT_HEAD] = Stack::of(helmet, 1);
        locked.disabled_slots = 1i32.wrapping_shl(filter_bit(SLOT_HEAD, DISABLE_TAKING_OFFSET));
        assert!(locked.swap_item(SLOT_HEAD, &Stack::EMPTY, false).is_none());
        locked.disabled_slots = 1i32.wrapping_shl(filter_bit(SLOT_HEAD, DISABLE_PUTTING_OFFSET));
        locked.equipment[SLOT_HEAD] = Stack::EMPTY;
        assert!(locked.swap_item(SLOT_HEAD, &Stack::of(helmet, 1), false).is_none());
    }
}