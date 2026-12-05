//! Decorative display entities (`net.minecraft.world.entity.Display`) and the
//! `Interaction` hitbox entity (`net.minecraft.world.entity.Interaction`),
//! server-26.3.jar.
//!
//! This module owns the state vanilla stores in the synched entity data and in
//! the entity NBT for the three `Display` subtypes (`BlockDisplay`,
//! `ItemDisplay`, `TextDisplay`) plus `Interaction`:
//!
//! * the `Display` base accessors (transformation, billboard, brightness,
//!   view range, shadow, width/height, glow override, interpolation timers),
//! * the per-subtype accessors (block state / item stack + item display /
//!   text + line width + background + opacity + style flags),
//! * the `Interaction` width / height / response accessors and its
//!   `PlayerAction` (player UUID + game time) compounds,
//! * the native `addAdditionalSaveData` / `readAdditionalSaveData` shapes and
//!   the CB 1 / CB 101 wire payloads.
//!
//! ## Source pins (fixed server-26.3.jar, jadx dump under
//! `work/jadx-out/sources`)
//! - `Display.java:47-95` — the 15 base accessors, declared in this order, so
//!   with `Entity` occupying indices 0..7 they land on 8..22. `noPhysics` is
//!   true and `getPistonPushReaction` is `IGNORE_ENTITY`.
//! - `Display.java:100-126` — `BillboardConstraints`: FIXED 0, VERTICAL 1,
//!   HORIZONTAL 2, CENTER 3.
//! - `Display.java:207-224` — `defineSynchedData` defaults: translation
//!   (0,0,0), scale (1,1,1), rotations identity, billboard FIXED, brightness
//!   override -1, view range 1.0, shadow radius 0.0, shadow strength 1.0,
//!   width/height 0.0, glow override -1.
//! - `Display.java:226-263` — `readAdditionalSaveData` / `addAdditionalSaveData`
//!   field names: `transformation`, `billboard`, `interpolation_duration`,
//!   `teleport_duration`, `view_range`, `shadow_radius`, `shadow_strength`,
//!   `width`, `height`, `glow_color_override`, `brightness`.
//! - `Display.java:496-608` — `ItemDisplay`: `DATA_ITEM_STACK_ID` then
//!   `DATA_ITEM_DISPLAY_ID` (indices 23, 24); NBT `item` + `item_display`.
//! - `Display.java:610-690` — `BlockDisplay`: `DATA_BLOCK_STATE_ID` (index
//!   23); NBT `block_state`.
//! - `Display.java:692-900` — `TextDisplay`: `DATA_TEXT_ID` (23),
//!   `DATA_LINE_WIDTH_ID` (24), `DATA_BACKGROUND_COLOR_ID` (25),
//!   `DATA_TEXT_OPACITY_ID` (26), `DATA_STYLE_FLAGS_ID` (27); flag bits
//!   `SHADOW` 1 / `SEE_THROUGH` 2 / `USE_DEFAULT_BACKGROUND` 4 /
//!   `ALIGN_LEFT` 8 / `ALIGN_RIGHT` 16; NBT `text`, `line_width`,
//!   `background`, `text_opacity`, `shadow`, `see_through`,
//!   `default_background`, `alignment`.
//! - `Interaction.java:28-39` — `DATA_WIDTH_ID` / `DATA_HEIGHT_ID` /
//!   `DATA_RESPONSE_ID` (indices 8, 9, 10); defaults 1.0 / 1.0 / false.
//! - `Interaction.java:99-115` — NBT `width`, `height`, `attack`,
//!   `interaction`, `response`.
//! - `Interaction.java:160-171` — `hurtServer` always returns false;
//!   `interact` records a `PlayerAction` and returns `CONSUME`.
//! - `Transformation.java:35-44` — the record codec fields `translation`,
//!   `left_rotation`, `scale`, `right_rotation`.
//!
//! ## Boundaries
//! - `brightness` is persisted as the packed override integer rather than the
//!   native `Brightness.CODEC` compound; it is still carried on the wire
//!   exactly as the packed int the accessor stores.
//! - Display interpolation is a client-side render concern; the server keeps
//!   the timer fields and ships them, but does not advance a render state.
//! - Entities live in a world sidecar (`displays.dat` / `interactions.dat`),
//!   not in the chunk `Entities` list; see `block_interaction.rs`.

use crate::inventory::Stack;

// ── EntityDataSerializers registration ids ─────────────────────────────────

pub const SER_BYTE: u32 = 0;
pub const SER_INT: u32 = 1;
pub const SER_FLOAT: u32 = 3;
pub const SER_COMPONENT: u32 = 5;
pub const SER_ITEM_STACK: u32 = 7;
pub const SER_BOOLEAN: u32 = 8;
pub const SER_BLOCK_STATE: u32 = 14;
pub const SER_VECTOR3: u32 = 39;
pub const SER_QUATERNION: u32 = 40;

// ── Display synched data indices (Entity 0..7, then Display 8..22) ────────

pub const DATA_POS_ROT_INTERPOLATION_DURATION: u8 = 8;
pub const DATA_TRANSFORMATION_INTERPOLATION_START: u8 = 9;
pub const DATA_TRANSFORMATION_INTERPOLATION_DURATION: u8 = 10;
pub const DATA_TRANSLATION: u8 = 11;
pub const DATA_SCALE: u8 = 12;
pub const DATA_RIGHT_ROTATION: u8 = 13;
pub const DATA_LEFT_ROTATION: u8 = 14;
pub const DATA_BILLBOARD: u8 = 15;
pub const DATA_BRIGHTNESS_OVERRIDE: u8 = 16;
pub const DATA_VIEW_RANGE: u8 = 17;
pub const DATA_SHADOW_RADIUS: u8 = 18;
pub const DATA_SHADOW_STRENGTH: u8 = 19;
pub const DATA_WIDTH: u8 = 20;
pub const DATA_HEIGHT: u8 = 21;
pub const DATA_GLOW_COLOR_OVERRIDE: u8 = 22;

// Subtype accessors (each subtype starts at 23).
pub const DATA_BLOCK_STATE: u8 = 23;
pub const DATA_ITEM_STACK: u8 = 23;
pub const DATA_ITEM_DISPLAY: u8 = 24;
pub const DATA_TEXT: u8 = 23;
pub const DATA_LINE_WIDTH: u8 = 24;
pub const DATA_BACKGROUND_COLOR: u8 = 25;
pub const DATA_TEXT_OPACITY: u8 = 26;
pub const DATA_STYLE_FLAGS: u8 = 27;

// ── Interaction synched data indices (Entity 0..7, then 8..10) ────────────

pub const DATA_INTERACTION_WIDTH: u8 = 8;
pub const DATA_INTERACTION_HEIGHT: u8 = 9;
pub const DATA_INTERACTION_RESPONSE: u8 = 10;

// ── Display defaults ──────────────────────────────────────────────────────

pub const NO_BRIGHTNESS_OVERRIDE: i32 = -1;
pub const NO_GLOW_COLOR_OVERRIDE: i32 = -1;
pub const INITIAL_VIEW_RANGE: f32 = 1.0;
pub const INITIAL_SHADOW_RADIUS: f32 = 0.0;
pub const INITIAL_SHADOW_STRENGTH: f32 = 1.0;
pub const INITIAL_WIDTH: f32 = 0.0;
pub const INITIAL_HEIGHT: f32 = 0.0;
pub const INITIAL_BACKGROUND: i32 = 1073741824;
pub const INITIAL_TEXT_OPACITY: i8 = -1;
pub const DEFAULT_LINE_WIDTH: i32 = 200;

// ── TextDisplay style flags ──────────────────────────────────────────────

pub const FLAG_SHADOW: u8 = 1;
pub const FLAG_SEE_THROUGH: u8 = 2;
pub const FLAG_USE_DEFAULT_BACKGROUND: u8 = 4;
pub const FLAG_ALIGN_LEFT: u8 = 8;
pub const FLAG_ALIGN_RIGHT: u8 = 16;

// ── Enums ─────────────────────────────────────────────────────────────────

/// `Display.BillboardConstraints` (`Display.java:100-126`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillboardConstraints {
    Fixed,
    Vertical,
    Horizontal,
    Center,
}

impl BillboardConstraints {
    pub const ALL: [BillboardConstraints; 4] = [
        BillboardConstraints::Fixed,
        BillboardConstraints::Vertical,
        BillboardConstraints::Horizontal,
        BillboardConstraints::Center,
    ];

    pub fn id(self) -> u8 {
        match self {
            BillboardConstraints::Fixed => 0,
            BillboardConstraints::Vertical => 1,
            BillboardConstraints::Horizontal => 2,
            BillboardConstraints::Center => 3,
        }
    }

    pub fn from_id(value: u8) -> Self {
        BillboardConstraints::ALL
            .into_iter()
            .find(|c| c.id() == value)
            .unwrap_or(BillboardConstraints::Fixed)
    }

    pub fn name(self) -> &'static str {
        match self {
            BillboardConstraints::Fixed => "fixed",
            BillboardConstraints::Vertical => "vertical",
            BillboardConstraints::Horizontal => "horizontal",
            BillboardConstraints::Center => "center",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        BillboardConstraints::ALL
            .into_iter()
            .find(|c| c.name() == name)
    }
}

/// `ItemDisplayContext` (`ItemDisplayContext.java`), the byte the
/// `DATA_ITEM_DISPLAY_ID` accessor carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemDisplayContext {
    None,
    ThreeD,
    TwoD,
    Head,
    FireworkRocket,
    BannerBase,
    MapCenter,
    Map,
}

impl ItemDisplayContext {
    pub const ALL: [ItemDisplayContext; 8] = [
        ItemDisplayContext::None,
        ItemDisplayContext::ThreeD,
        ItemDisplayContext::TwoD,
        ItemDisplayContext::Head,
        ItemDisplayContext::FireworkRocket,
        ItemDisplayContext::BannerBase,
        ItemDisplayContext::MapCenter,
        ItemDisplayContext::Map,
    ];

    pub fn id(self) -> u8 {
        ItemDisplayContext::ALL
            .iter()
            .position(|c| *c == self)
            .unwrap_or(0) as u8
    }

    pub fn from_id(value: u8) -> Self {
        ItemDisplayContext::ALL
            .into_iter()
            .find(|c| c.id() == value)
            .unwrap_or(ItemDisplayContext::None)
    }

    pub fn name(self) -> &'static str {
        match self {
            ItemDisplayContext::None => "none",
            ItemDisplayContext::ThreeD => "three_d",
            ItemDisplayContext::TwoD => "two_d",
            ItemDisplayContext::Head => "head",
            ItemDisplayContext::FireworkRocket => "firework_rocket",
            ItemDisplayContext::BannerBase => "banner_base",
            ItemDisplayContext::MapCenter => "map_center",
            ItemDisplayContext::Map => "map",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        ItemDisplayContext::ALL
            .into_iter()
            .find(|c| c.name() == name)
    }
}

/// `Display.TextDisplay.Align` (`Display.java:726-742`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Center,
    Left,
    Right,
}

impl TextAlign {
    pub fn name(self) -> &'static str {
        match self {
            TextAlign::Center => "center",
            TextAlign::Left => "left",
            TextAlign::Right => "right",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "center" => Some(TextAlign::Center),
            "left" => Some(TextAlign::Left),
            "right" => Some(TextAlign::Right),
            _ => None,
        }
    }

    /// The flag bit this alignment sets (`Display.java:822-839`).
    pub fn flag(self) -> u8 {
        match self {
            TextAlign::Center => 0,
            TextAlign::Left => FLAG_ALIGN_LEFT,
            TextAlign::Right => FLAG_ALIGN_RIGHT,
        }
    }

    /// Recover the alignment from a style-flag byte.
    pub fn from_flags(flags: u8) -> Self {
        if flags & FLAG_ALIGN_RIGHT != 0 {
            TextAlign::Right
        } else if flags & FLAG_ALIGN_LEFT != 0 {
            TextAlign::Left
        } else {
            TextAlign::Center
        }
    }
}

/// `Display.DisplayKind` — which of the three concrete subtypes this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayKind {
    Block,
    Item,
    Text,
}

impl DisplayKind {
    pub fn entity_type(self) -> &'static str {
        match self {
            DisplayKind::Block => "block_display",
            DisplayKind::Item => "item_display",
            DisplayKind::Text => "text_display",
        }
    }

    pub fn nbt_id(self) -> &'static str {
        match self {
            DisplayKind::Block => "minecraft:block_display",
            DisplayKind::Item => "minecraft:item_display",
            DisplayKind::Text => "minecraft:text_display",
        }
    }

    pub fn from_nbt_id(id: &str) -> Option<Self> {
        match id {
            "minecraft:block_display" => Some(DisplayKind::Block),
            "minecraft:item_display" => Some(DisplayKind::Item),
            "minecraft:text_display" => Some(DisplayKind::Text),
            _ => None,
        }
    }
}

/// `com.mojang.math.Transformation` — the four decomposed components
/// (`Transformation.java:35-44`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transformation {
    pub translation: (f32, f32, f32),
    pub left_rotation: (f32, f32, f32, f32),
    pub scale: (f32, f32, f32),
    pub right_rotation: (f32, f32, f32, f32),
}

impl Transformation {
    pub const IDENTITY: Transformation = Transformation {
        translation: (0.0, 0.0, 0.0),
        left_rotation: (0.0, 0.0, 0.0, 1.0),
        scale: (1.0, 1.0, 1.0),
        right_rotation: (0.0, 0.0, 0.0, 1.0),
    };

    pub fn is_identity(&self) -> bool {
        *self == Transformation::IDENTITY
    }
}

// ── Display entity ────────────────────────────────────────────────────────

/// One `Display` entity. Runtime ids are reassigned on load, like every other
/// entity in this server.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayEntity {
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub yaw: f32,
    pub x_rot: f32,
    pub kind: DisplayKind,
    pub transformation: Transformation,
    pub billboard: BillboardConstraints,
    pub brightness_override: i32,
    pub view_range: f32,
    pub shadow_radius: f32,
    pub shadow_strength: f32,
    pub width: f32,
    pub height: f32,
    pub glow_color_override: i32,
    pub pos_rot_interpolation_duration: i32,
    pub transformation_interpolation_duration: i32,
    pub transformation_interpolation_start: i32,
    /// `BlockDisplay.DATA_BLOCK_STATE_ID` — the packed block-state id.
    pub block_state: u32,
    /// `ItemDisplay.DATA_ITEM_STACK_ID`.
    pub item: Stack,
    /// `ItemDisplay.DATA_ITEM_DISPLAY_ID`.
    pub item_display: ItemDisplayContext,
    /// `TextDisplay.DATA_TEXT_ID` — the raw text component literal.
    pub text: String,
    /// `TextDisplay.DATA_LINE_WIDTH_ID`.
    pub line_width: i32,
    /// `TextDisplay.DATA_BACKGROUND_COLOR_ID`.
    pub background_color: i32,
    /// `TextDisplay.DATA_TEXT_OPACITY_ID`.
    pub text_opacity: i8,
    /// `TextDisplay.DATA_STYLE_FLAGS_ID`.
    pub style_flags: u8,
}

impl DisplayEntity {
    pub fn new(id: u32, pos: (f64, f64, f64), yaw: f32, kind: DisplayKind) -> Self {
        DisplayEntity {
            id,
            pos,
            yaw,
            x_rot: 0.0,
            kind,
            transformation: Transformation::IDENTITY,
            billboard: BillboardConstraints::Fixed,
            brightness_override: NO_BRIGHTNESS_OVERRIDE,
            view_range: INITIAL_VIEW_RANGE,
            shadow_radius: INITIAL_SHADOW_RADIUS,
            shadow_strength: INITIAL_SHADOW_STRENGTH,
            width: INITIAL_WIDTH,
            height: INITIAL_HEIGHT,
            glow_color_override: NO_GLOW_COLOR_OVERRIDE,
            pos_rot_interpolation_duration: 0,
            transformation_interpolation_duration: 0,
            transformation_interpolation_start: 0,
            block_state: 0,
            item: Stack::EMPTY,
            item_display: ItemDisplayContext::None,
            text: String::new(),
            line_width: DEFAULT_LINE_WIDTH,
            background_color: INITIAL_BACKGROUND,
            text_opacity: INITIAL_TEXT_OPACITY,
            style_flags: 0,
        }
    }

    pub fn validate(&self) -> bool {
        self.pos.0.is_finite()
            && self.pos.1.is_finite()
            && self.pos.2.is_finite()
            && self.pos.0.abs() <= 30_000_000.0
            && self.pos.2.abs() <= 30_000_000.0
            && self.pos.1.abs() <= 20_000_000.0
            && self.yaw.is_finite()
            && self.x_rot.is_finite()
            && self.transformation.translation.0.is_finite()
            && self.transformation.translation.1.is_finite()
            && self.transformation.translation.2.is_finite()
            && self.transformation.scale.0.is_finite()
            && self.transformation.scale.1.is_finite()
            && self.transformation.scale.2.is_finite()
            && self.transformation.left_rotation.0.is_finite()
            && self.transformation.left_rotation.1.is_finite()
            && self.transformation.left_rotation.2.is_finite()
            && self.transformation.left_rotation.3.is_finite()
            && self.transformation.right_rotation.0.is_finite()
            && self.transformation.right_rotation.1.is_finite()
            && self.transformation.right_rotation.2.is_finite()
            && self.transformation.right_rotation.3.is_finite()
    }

    /// `Display.updateCulling` — the width/height box centred on the position.
    pub fn bounds(&self) -> crate::core::Aabb {
        let half = self.width as f64 / 2.0;
        crate::core::Aabb::new(
            self.pos.0 - half,
            self.pos.1,
            self.pos.2 - half,
            self.pos.0 + half,
            self.pos.1 + self.height as f64,
            self.pos.2 + half,
        )
    }

    /// CB 1 `add_entity`.
    pub fn add_packet(&self) -> Vec<u8> {
        let kind = crate::entity_types::ENTITY_TYPES
            .id_of(self.kind.entity_type())
            .expect("built-in display entity type");
        let mut uuid = [0u8; 16];
        uuid[0..4].copy_from_slice(&self.id.to_be_bytes());
        uuid[4] = 0x44;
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
        if self.pos_rot_interpolation_duration != 0 {
            items.push((
                DATA_POS_ROT_INTERPOLATION_DURATION,
                SER_INT,
                varint_value(self.pos_rot_interpolation_duration as u32),
            ));
        }
        if self.transformation_interpolation_start != 0 {
            items.push((
                DATA_TRANSFORMATION_INTERPOLATION_START,
                SER_INT,
                varint_value(self.transformation_interpolation_start as u32),
            ));
        }
        if self.transformation_interpolation_duration != 0 {
            items.push((
                DATA_TRANSFORMATION_INTERPOLATION_DURATION,
                SER_INT,
                varint_value(self.transformation_interpolation_duration as u32),
            ));
        }
        if self.transformation.translation != (0.0, 0.0, 0.0) {
            items.push((
                DATA_TRANSLATION,
                SER_VECTOR3,
                vector3_value(self.transformation.translation),
            ));
        }
        if self.transformation.scale != (1.0, 1.0, 1.0) {
            items.push((
                DATA_SCALE,
                SER_VECTOR3,
                vector3_value(self.transformation.scale),
            ));
        }
        if self.transformation.right_rotation != (0.0, 0.0, 0.0, 1.0) {
            items.push((
                DATA_RIGHT_ROTATION,
                SER_QUATERNION,
                quaternion_value(self.transformation.right_rotation),
            ));
        }
        if self.transformation.left_rotation != (0.0, 0.0, 0.0, 1.0) {
            items.push((
                DATA_LEFT_ROTATION,
                SER_QUATERNION,
                quaternion_value(self.transformation.left_rotation),
            ));
        }
        if self.billboard != BillboardConstraints::Fixed {
            items.push((DATA_BILLBOARD, SER_BYTE, vec![self.billboard.id()]));
        }
        if self.brightness_override != NO_BRIGHTNESS_OVERRIDE {
            items.push((
                DATA_BRIGHTNESS_OVERRIDE,
                SER_INT,
                varint_value(self.brightness_override as u32),
            ));
        }
        if self.view_range != INITIAL_VIEW_RANGE {
            items.push((DATA_VIEW_RANGE, SER_FLOAT, float_value(self.view_range)));
        }
        if self.shadow_radius != INITIAL_SHADOW_RADIUS {
            items.push((DATA_SHADOW_RADIUS, SER_FLOAT, float_value(self.shadow_radius)));
        }
        if self.shadow_strength != INITIAL_SHADOW_STRENGTH {
            items.push((
                DATA_SHADOW_STRENGTH,
                SER_FLOAT,
                float_value(self.shadow_strength),
            ));
        }
        if self.width != INITIAL_WIDTH {
            items.push((DATA_WIDTH, SER_FLOAT, float_value(self.width)));
        }
        if self.height != INITIAL_HEIGHT {
            items.push((DATA_HEIGHT, SER_FLOAT, float_value(self.height)));
        }
        if self.glow_color_override != NO_GLOW_COLOR_OVERRIDE {
            items.push((
                DATA_GLOW_COLOR_OVERRIDE,
                SER_INT,
                varint_value(self.glow_color_override as u32),
            ));
        }
        match self.kind {
            DisplayKind::Block => {
                if self.block_state != 0 {
                    items.push((
                        DATA_BLOCK_STATE,
                        SER_BLOCK_STATE,
                        varint_value(self.block_state),
                    ));
                }
            }
            DisplayKind::Item => {
                if !self.item.is_empty() {
                    let mut value = Vec::new();
                    crate::inventory::write_stack(&mut value, &self.item);
                    items.push((DATA_ITEM_STACK, SER_ITEM_STACK, value));
                }
                if self.item_display != ItemDisplayContext::None {
                    items.push((DATA_ITEM_DISPLAY, SER_BYTE, vec![self.item_display.id()]));
                }
            }
            DisplayKind::Text => {
                if !self.text.is_empty() {
                    items.push((DATA_TEXT, SER_COMPONENT, component_value(&self.text)));
                }
                if self.line_width != DEFAULT_LINE_WIDTH {
                    items.push((
                        DATA_LINE_WIDTH,
                        SER_INT,
                        varint_value(self.line_width as u32),
                    ));
                }
                if self.background_color != INITIAL_BACKGROUND {
                    items.push((
                        DATA_BACKGROUND_COLOR,
                        SER_INT,
                        varint_value(self.background_color as u32),
                    ));
                }
                if self.text_opacity != INITIAL_TEXT_OPACITY {
                    items.push((DATA_TEXT_OPACITY, SER_BYTE, vec![self.text_opacity as u8]));
                }
                if self.style_flags != 0 {
                    items.push((DATA_STYLE_FLAGS, SER_BYTE, vec![self.style_flags]));
                }
            }
        }
        (!items.is_empty()).then(|| crate::e127::encode_metadata(self.id, &items))
    }

    /// `Display.addAdditionalSaveData` plus the entity base fields this runtime
    /// owns (`id`, `Pos`, `Rotation`).
    pub fn to_nbt(
        &self,
        context: &impl component_core::value_hash::RegistryNames,
    ) -> Result<crate::nbt::Compound, String> {
        use crate::nbt::{Compound, Tag};
        if !self.validate() {
            return Err("display entity has non-finite or out-of-range coordinates".into());
        }
        let mut tag = Compound::new();
        tag.put_string("id", self.kind.nbt_id());
        tag.put_list("Pos", vec![
            Tag::Double(self.pos.0),
            Tag::Double(self.pos.1),
            Tag::Double(self.pos.2),
        ]);
        tag.put_list("Rotation", vec![Tag::Float(self.yaw), Tag::Float(self.x_rot)]);

        let mut transformation = Compound::new();
        transformation.put_list(
            "translation",
            vec![
                Tag::Float(self.transformation.translation.0),
                Tag::Float(self.transformation.translation.1),
                Tag::Float(self.transformation.translation.2),
            ],
        );
        transformation.put_list(
            "left_rotation",
            vec![
                Tag::Float(self.transformation.left_rotation.0),
                Tag::Float(self.transformation.left_rotation.1),
                Tag::Float(self.transformation.left_rotation.2),
                Tag::Float(self.transformation.left_rotation.3),
            ],
        );
        transformation.put_list(
            "scale",
            vec![
                Tag::Float(self.transformation.scale.0),
                Tag::Float(self.transformation.scale.1),
                Tag::Float(self.transformation.scale.2),
            ],
        );
        transformation.put_list(
            "right_rotation",
            vec![
                Tag::Float(self.transformation.right_rotation.0),
                Tag::Float(self.transformation.right_rotation.1),
                Tag::Float(self.transformation.right_rotation.2),
                Tag::Float(self.transformation.right_rotation.3),
            ],
        );
        tag.put_compound("transformation", transformation);
        tag.put_string("billboard", self.billboard.name());
        tag.put_int("interpolation_duration", self.transformation_interpolation_duration);
        tag.put_int("teleport_duration", self.pos_rot_interpolation_duration);
        tag.put_float("view_range", self.view_range);
        tag.put_float("shadow_radius", self.shadow_radius);
        tag.put_float("shadow_strength", self.shadow_strength);
        tag.put_float("width", self.width);
        tag.put_float("height", self.height);
        tag.put_int("glow_color_override", self.glow_color_override);
        if self.brightness_override != NO_BRIGHTNESS_OVERRIDE {
            tag.put_int("brightness", self.brightness_override);
        }

        match self.kind {
            DisplayKind::Block => {
                tag.put_int("block_state", self.block_state as i32);
            }
            DisplayKind::Item => {
                if !self.item.is_empty() {
                    let mut item_tag = Compound::new();
                    let item = self
                        .item
                        .item
                        .ok_or("display item stack has no item")? as usize;
                    let name = crate::items::item_registry()
                        .name_of(item)
                        .ok_or_else(|| format!("unknown display item id {item}"))?;
                    item_tag.put_string("id", &format!("minecraft:{name}"));
                    item_tag.put_int("count", self.item.count as i32);
                    if let Some(components) =
                        crate::inventory::components_to_nbt(&self.item, context)?
                    {
                        item_tag.put_compound("components", components);
                    }
                    tag.put_compound("item", item_tag);
                }
                tag.put_string("item_display", self.item_display.name());
            }
            DisplayKind::Text => {
                if !self.text.is_empty() {
                    tag.put_string("text", &self.text);
                }
                tag.put_int("line_width", self.line_width);
                tag.put_int("background", self.background_color);
                tag.put_byte("text_opacity", self.text_opacity);
                tag.put_bool("shadow", self.style_flags & FLAG_SHADOW != 0);
                tag.put_bool("see_through", self.style_flags & FLAG_SEE_THROUGH != 0);
                tag.put_bool(
                    "default_background",
                    self.style_flags & FLAG_USE_DEFAULT_BACKGROUND != 0,
                );
                tag.put_string("alignment", TextAlign::from_flags(self.style_flags).name());
            }
        }
        Ok(tag)
    }

    /// `Display.readAdditionalSaveData`. Missing optionals fall back to the
    /// native defaults; malformed coordinates are rejected.
    pub fn from_nbt(
        tag: &crate::nbt::Compound,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Self, String> {
        use crate::nbt::Tag;
        let id = tag.get_string("id").ok_or("display entity is missing id")?;
        let Some(kind) = DisplayKind::from_nbt_id(&id) else {
            return Err(format!("display entity id must be a minecraft:*_display (got {id})"));
        };
        let position = tag.get_list("Pos").ok_or("display entity is missing Pos")?;
        if position.len() != 3 {
            return Err("display entity Pos must have three coordinates".into());
        }
        let coordinate = |index: usize| match position[index] {
            Tag::Double(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let pos = match (coordinate(0), coordinate(1), coordinate(2)) {
            (Some(x), Some(y), Some(z)) => (x, y, z),
            _ => return Err("display entity Pos must contain finite doubles".into()),
        };
        let mut yaw = 0.0f32;
        let mut x_rot = 0.0f32;
        if let Some(rotation) = tag.get_list("Rotation") {
            if rotation.len() != 2 {
                return Err("display entity Rotation must have two floats".into());
            }
            let angle = |index: usize| match rotation[index] {
                Tag::Float(value) if value.is_finite() => Some(value),
                _ => None,
            };
            yaw = angle(0).ok_or("display entity Rotation yaw must be finite")?;
            x_rot = angle(1).ok_or("display entity Rotation pitch must be finite")?;
        }
        let mut entity = DisplayEntity::new(0, pos, yaw, kind);
        entity.x_rot = x_rot;

        if let Some(transformation) = tag.get_compound("transformation") {
            entity.transformation.translation = read_vector3(transformation, "translation")?;
            entity.transformation.left_rotation =
                read_quaternion(transformation, "left_rotation")?;
            entity.transformation.scale = read_vector3(transformation, "scale")?;
            entity.transformation.right_rotation =
                read_quaternion(transformation, "right_rotation")?;
        }
        if let Some(name) = tag.get_string("billboard") {
            entity.billboard = BillboardConstraints::from_name(name)
                .ok_or_else(|| format!("unknown billboard constraint {name}"))?;
        }
        entity.transformation_interpolation_duration =
            tag.get_int("interpolation_duration").unwrap_or(0);
        // `Display.readAdditionalSaveData` clamps the teleport duration to 0..59.
        entity.pos_rot_interpolation_duration =
            tag.get_int("teleport_duration").unwrap_or(0).clamp(0, 59);
        entity.view_range = tag.get_float("view_range").unwrap_or(INITIAL_VIEW_RANGE);
        entity.shadow_radius = tag.get_float("shadow_radius").unwrap_or(INITIAL_SHADOW_RADIUS);
        entity.shadow_strength =
            tag.get_float("shadow_strength").unwrap_or(INITIAL_SHADOW_STRENGTH);
        entity.width = tag.get_float("width").unwrap_or(INITIAL_WIDTH);
        entity.height = tag.get_float("height").unwrap_or(INITIAL_HEIGHT);
        entity.glow_color_override =
            tag.get_int("glow_color_override").unwrap_or(NO_GLOW_COLOR_OVERRIDE);
        entity.brightness_override =
            tag.get_int("brightness").unwrap_or(NO_BRIGHTNESS_OVERRIDE);

        match kind {
            DisplayKind::Block => {
                entity.block_state = tag.get_int("block_state").unwrap_or(0) as u32;
            }
            DisplayKind::Item => {
                if let Some(item) = tag.get_compound("item") {
                    entity.item = display_stack_from_nbt(item, context)?;
                }
                if let Some(name) = tag.get_string("item_display") {
                    entity.item_display = ItemDisplayContext::from_name(name)
                        .ok_or_else(|| format!("unknown item display context {name}"))?;
                }
            }
            DisplayKind::Text => {
                if let Some(text) = tag.get_string("text") {
                    entity.text = text.to_string();
                }
                entity.line_width = tag.get_int("line_width").unwrap_or(DEFAULT_LINE_WIDTH);
                entity.background_color =
                    tag.get_int("background").unwrap_or(INITIAL_BACKGROUND);
                entity.text_opacity = tag.get_byte("text_opacity").unwrap_or(INITIAL_TEXT_OPACITY);
                let mut flags = 0u8;
                if tag.get_bool("shadow").unwrap_or(false) {
                    flags |= FLAG_SHADOW;
                }
                if tag.get_bool("see_through").unwrap_or(false) {
                    flags |= FLAG_SEE_THROUGH;
                }
                if tag.get_bool("default_background").unwrap_or(false) {
                    flags |= FLAG_USE_DEFAULT_BACKGROUND;
                }
                if let Some(align) = tag.get_string("alignment").and_then(TextAlign::from_name) {
                    flags |= align.flag();
                }
                entity.style_flags = flags;
            }
        }
        entity.validate().then_some(entity).ok_or_else(|| "display entity is out of range".into())
    }
}

// ── Interaction entity ────────────────────────────────────────────────────

/// `Interaction.PlayerAction` — the player UUID plus the game time at which the
/// action happened (`Interaction.java:44-84`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerAction {
    pub player: [u8; 16],
    pub timestamp: i64,
}

/// One `Interaction` hitbox entity.
#[derive(Debug, Clone, PartialEq)]
pub struct Interaction {
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub yaw: f32,
    pub x_rot: f32,
    pub width: f32,
    pub height: f32,
    pub response: bool,
    pub attack: Option<PlayerAction>,
    pub interaction: Option<PlayerAction>,
}

impl Interaction {
    pub const DEFAULT_WIDTH: f32 = 1.0;
    pub const DEFAULT_HEIGHT: f32 = 1.0;

    pub fn new(id: u32, pos: (f64, f64, f64), yaw: f32) -> Self {
        Interaction {
            id,
            pos,
            yaw,
            x_rot: 0.0,
            width: Self::DEFAULT_WIDTH,
            height: Self::DEFAULT_HEIGHT,
            response: false,
            attack: None,
            interaction: None,
        }
    }

    pub fn validate(&self) -> bool {
        self.pos.0.is_finite()
            && self.pos.1.is_finite()
            && self.pos.2.is_finite()
            && self.pos.0.abs() <= 30_000_000.0
            && self.pos.2.abs() <= 30_000_000.0
            && self.pos.1.abs() <= 20_000_000.0
            && self.yaw.is_finite()
            && self.x_rot.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
    }

    /// `Interaction.makeBoundingBox` — `EntityDimensions.scalable(w, h)`.
    pub fn bounds(&self) -> crate::core::Aabb {
        let half = self.width as f64 / 2.0;
        crate::core::Aabb::new(
            self.pos.0 - half,
            self.pos.1,
            self.pos.2 - half,
            self.pos.0 + half,
            self.pos.1 + self.height as f64,
            self.pos.2 + half,
        )
    }

    /// CB 1 `add_entity`.
    pub fn add_packet(&self) -> Vec<u8> {
        let kind = crate::entity_types::ENTITY_TYPES
            .id_of("interaction")
            .expect("built-in interaction entity type");
        let mut uuid = [0u8; 16];
        uuid[0..4].copy_from_slice(&self.id.to_be_bytes());
        uuid[4] = 0x49;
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

    /// CB 101 `set_entity_data`: only non-default width / height / response.
    pub fn metadata_packet(&self) -> Option<Vec<u8>> {
        let mut items: Vec<(u8, u32, Vec<u8>)> = Vec::new();
        if self.width != Self::DEFAULT_WIDTH {
            items.push((DATA_INTERACTION_WIDTH, SER_FLOAT, float_value(self.width)));
        }
        if self.height != Self::DEFAULT_HEIGHT {
            items.push((DATA_INTERACTION_HEIGHT, SER_FLOAT, float_value(self.height)));
        }
        if self.response {
            items.push((DATA_INTERACTION_RESPONSE, SER_BOOLEAN, vec![1]));
        }
        (!items.is_empty()).then(|| crate::e127::encode_metadata(self.id, &items))
    }

    /// `Interaction.addAdditionalSaveData` plus the entity base fields.
    pub fn to_nbt(&self) -> Result<crate::nbt::Compound, String> {
        use crate::nbt::Compound;
        if !self.validate() {
            return Err("interaction entity has non-finite or out-of-range coordinates".into());
        }
        let mut tag = Compound::new();
        tag.put_string("id", "minecraft:interaction");
        tag.put_list("Pos", vec![
            crate::nbt::Tag::Double(self.pos.0),
            crate::nbt::Tag::Double(self.pos.1),
            crate::nbt::Tag::Double(self.pos.2),
        ]);
        tag.put_list("Rotation", vec![
            crate::nbt::Tag::Float(self.yaw),
            crate::nbt::Tag::Float(self.x_rot),
        ]);
        tag.put_float("width", self.width);
        tag.put_float("height", self.height);
        if let Some(action) = &self.attack {
            tag.put_compound("attack", player_action_nbt(action));
        }
        if let Some(action) = &self.interaction {
            tag.put_compound("interaction", player_action_nbt(action));
        }
        tag.put_bool("response", self.response);
        Ok(tag)
    }

    /// `Interaction.readAdditionalSaveData`.
    pub fn from_nbt(tag: &crate::nbt::Compound) -> Result<Self, String> {
        use crate::nbt::Tag;
        let id = tag.get_string("id").ok_or("interaction entity is missing id")?;
        if id != "minecraft:interaction" {
            return Err(format!("interaction entity id must be minecraft:interaction (got {id})"));
        }
        let position = tag.get_list("Pos").ok_or("interaction entity is missing Pos")?;
        if position.len() != 3 {
            return Err("interaction entity Pos must have three coordinates".into());
        }
        let coordinate = |index: usize| match position[index] {
            Tag::Double(value) if value.is_finite() => Some(value),
            _ => None,
        };
        let pos = match (coordinate(0), coordinate(1), coordinate(2)) {
            (Some(x), Some(y), Some(z)) => (x, y, z),
            _ => return Err("interaction entity Pos must contain finite doubles".into()),
        };
        let mut yaw = 0.0f32;
        let mut x_rot = 0.0f32;
        if let Some(rotation) = tag.get_list("Rotation") {
            if rotation.len() != 2 {
                return Err("interaction entity Rotation must have two floats".into());
            }
            let angle = |index: usize| match rotation[index] {
                Tag::Float(value) if value.is_finite() => Some(value),
                _ => None,
            };
            yaw = angle(0).ok_or("interaction entity Rotation yaw must be finite")?;
            x_rot = angle(1).ok_or("interaction entity Rotation pitch must be finite")?;
        }
        let mut entity = Interaction::new(0, pos, yaw);
        entity.x_rot = x_rot;
        entity.width = tag.get_float("width").unwrap_or(Self::DEFAULT_WIDTH);
        entity.height = tag.get_float("height").unwrap_or(Self::DEFAULT_HEIGHT);
        entity.attack = match tag.get_compound("attack") {
            Some(compound) => Some(player_action_from_nbt(compound)?),
            None => None,
        };
        entity.interaction = match tag.get_compound("interaction") {
            Some(compound) => Some(player_action_from_nbt(compound)?),
            None => None,
        };
        entity.response = tag.get_bool("response").unwrap_or(false);
        entity.validate().then_some(entity).ok_or_else(|| "interaction entity is out of range".into())
    }
}

// ── wire value helpers ────────────────────────────────────────────────────

fn varint_value(value: u32) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, value);
    out
}

fn float_value(value: f32) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

fn vector3_value(value: (f32, f32, f32)) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&float_value(value.0));
    out.extend_from_slice(&float_value(value.1));
    out.extend_from_slice(&float_value(value.2));
    out
}

fn quaternion_value(value: (f32, f32, f32, f32)) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&float_value(value.0));
    out.extend_from_slice(&float_value(value.1));
    out.extend_from_slice(&float_value(value.2));
    out.extend_from_slice(&float_value(value.3));
    out
}

/// `ComponentSerialization.CODEC` accepts a bare string, so the shortest legal
/// text component is a `TAG_String` (`client_info.rs` records the same shape).
fn component_value(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(crate::nbt::TAG_STRING);
    crate::nbt::write_java_utf(&mut out, text);
    out
}

fn read_vector3(
    parent: &crate::nbt::Compound,
    key: &str,
) -> Result<(f32, f32, f32), String> {
    use crate::nbt::Tag;
    let values = parent
        .get_list(key)
        .ok_or_else(|| format!("transformation is missing {key}"))?;
    if values.len() != 3 {
        return Err(format!("transformation.{key} must have three floats"));
    }
    let get = |index: usize| match values[index] {
        Tag::Float(value) if value.is_finite() => Some(value),
        _ => None,
    };
    match (get(0), get(1), get(2)) {
        (Some(x), Some(y), Some(z)) => Ok((x, y, z)),
        _ => Err(format!("transformation.{key} must contain finite floats")),
    }
}

fn read_quaternion(
    parent: &crate::nbt::Compound,
    key: &str,
) -> Result<(f32, f32, f32, f32), String> {
    use crate::nbt::Tag;
    let values = parent
        .get_list(key)
        .ok_or_else(|| format!("transformation is missing {key}"))?;
    if values.len() != 4 {
        return Err(format!("transformation.{key} must have four floats"));
    }
    let get = |index: usize| match values[index] {
        Tag::Float(value) if value.is_finite() => Some(value),
        _ => None,
    };
    match (get(0), get(1), get(2), get(3)) {
        (Some(x), Some(y), Some(z), Some(w)) => Ok((x, y, z, w)),
        _ => Err(format!("transformation.{key} must contain finite floats")),
    }
}

fn display_stack_from_nbt(
    item: &crate::nbt::Compound,
    context: &impl component_core::persistent::RegistryIds,
) -> Result<Stack, String> {
    let name = item.get_string("id").ok_or("display item is missing id")?;
    let item_id = crate::items::item_registry()
        .id_of_persisted(name)
        .ok_or_else(|| format!("unknown display item {name}"))?;
    let count = item.get_int("count").unwrap_or(1);
    if !(1..=99).contains(&count) {
        return Err(format!("invalid display item count {count}"));
    }
    let mut stack = Stack::of(item_id as u32, count as u32);
    if let Some(components) = item.get_compound("components") {
        crate::inventory::apply_components_nbt(&mut stack, components, context)?;
    }
    crate::inventory::validate_persistent_stack(&stack)?;
    Ok(stack)
}

fn player_action_nbt(action: &PlayerAction) -> crate::nbt::Compound {
    let mut tag = crate::nbt::Compound::new();
    tag.put_list("player", action.player.iter().map(|b| crate::nbt::Tag::Int(*b as i32)).collect());
    tag.put_long("timestamp", action.timestamp);
    tag
}

fn player_action_from_nbt(tag: &crate::nbt::Compound) -> Result<PlayerAction, String> {
    use crate::nbt::Tag;
    let values = tag
        .get_list("player")
        .ok_or("player action is missing player")?;
    if values.len() != 16 {
        return Err("player action player must have sixteen bytes".into());
    }
    let mut player = [0u8; 16];
    for (index, value) in values.iter().enumerate() {
        match value {
            Tag::Int(byte) if (0..=255).contains(byte) => player[index] = *byte as u8,
            _ => return Err("player action player must contain byte ints".into()),
        }
    }
    let timestamp = tag
        .get_long("timestamp")
        .ok_or("player action is missing timestamp")?;
    Ok(PlayerAction { player, timestamp })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn billboard_and_item_display_ids_match_the_native_order() {
        assert_eq!(BillboardConstraints::Fixed.id(), 0);
        assert_eq!(BillboardConstraints::Vertical.id(), 1);
        assert_eq!(BillboardConstraints::Horizontal.id(), 2);
        assert_eq!(BillboardConstraints::Center.id(), 3);
        assert_eq!(BillboardConstraints::from_id(3), BillboardConstraints::Center);
        assert_eq!(BillboardConstraints::from_id(9), BillboardConstraints::Fixed);
        assert_eq!(BillboardConstraints::from_name("horizontal"), Some(BillboardConstraints::Horizontal));

        assert_eq!(ItemDisplayContext::None.id(), 0);
        assert_eq!(ItemDisplayContext::ThreeD.id(), 1);
        assert_eq!(ItemDisplayContext::TwoD.id(), 2);
        assert_eq!(ItemDisplayContext::Head.id(), 3);
        assert_eq!(ItemDisplayContext::FireworkRocket.id(), 4);
        assert_eq!(ItemDisplayContext::BannerBase.id(), 5);
        assert_eq!(ItemDisplayContext::MapCenter.id(), 6);
        assert_eq!(ItemDisplayContext::Map.id(), 7);
        assert_eq!(ItemDisplayContext::from_id(7), ItemDisplayContext::Map);
        assert_eq!(ItemDisplayContext::from_id(8), ItemDisplayContext::None);
    }

    #[test]
    fn accessor_indices_follow_the_declaration_order() {
        // Entity 0..7, Display base 8..22, subtype 23..27.
        assert_eq!(DATA_POS_ROT_INTERPOLATION_DURATION, 8);
        assert_eq!(DATA_TRANSFORMATION_INTERPOLATION_START, 9);
        assert_eq!(DATA_TRANSFORMATION_INTERPOLATION_DURATION, 10);
        assert_eq!(DATA_TRANSLATION, 11);
        assert_eq!(DATA_SCALE, 12);
        assert_eq!(DATA_RIGHT_ROTATION, 13);
        assert_eq!(DATA_LEFT_ROTATION, 14);
        assert_eq!(DATA_BILLBOARD, 15);
        assert_eq!(DATA_BRIGHTNESS_OVERRIDE, 16);
        assert_eq!(DATA_VIEW_RANGE, 17);
        assert_eq!(DATA_SHADOW_RADIUS, 18);
        assert_eq!(DATA_SHADOW_STRENGTH, 19);
        assert_eq!(DATA_WIDTH, 20);
        assert_eq!(DATA_HEIGHT, 21);
        assert_eq!(DATA_GLOW_COLOR_OVERRIDE, 22);
        assert_eq!(DATA_BLOCK_STATE, 23);
        assert_eq!(DATA_ITEM_STACK, 23);
        assert_eq!(DATA_ITEM_DISPLAY, 24);
        assert_eq!(DATA_TEXT, 23);
        assert_eq!(DATA_LINE_WIDTH, 24);
        assert_eq!(DATA_BACKGROUND_COLOR, 25);
        assert_eq!(DATA_TEXT_OPACITY, 26);
        assert_eq!(DATA_STYLE_FLAGS, 27);
        // Interaction: Entity 0..7 then its three accessors.
        assert_eq!(DATA_INTERACTION_WIDTH, 8);
        assert_eq!(DATA_INTERACTION_HEIGHT, 9);
        assert_eq!(DATA_INTERACTION_RESPONSE, 10);
    }

    #[test]
    fn a_fresh_display_sends_no_metadata_and_has_identity_defaults() {
        let entity = DisplayEntity::new(4, (0.5, 64.0, 0.5), 0.0, DisplayKind::Block);
        assert!(entity.metadata_packet().is_none(), "all values are defaults");
        assert!(entity.transformation.is_identity());
        assert_eq!(entity.billboard, BillboardConstraints::Fixed);
        assert_eq!(entity.brightness_override, NO_BRIGHTNESS_OVERRIDE);
        assert_eq!(entity.view_range, INITIAL_VIEW_RANGE);
        assert_eq!(entity.shadow_radius, INITIAL_SHADOW_RADIUS);
        assert_eq!(entity.shadow_strength, INITIAL_SHADOW_STRENGTH);
        assert_eq!((entity.width, entity.height), (0.0, 0.0));
        assert_eq!(entity.glow_color_override, NO_GLOW_COLOR_OVERRIDE);
        assert!(entity.validate());
    }

    #[test]
    fn non_default_display_values_are_encoded_with_the_right_serializers() {
        let mut entity = DisplayEntity::new(9, (0.5, 64.0, 0.5), 0.0, DisplayKind::Text);
        entity.transformation = Transformation {
            translation: (1.0, 2.0, 3.0),
            left_rotation: (0.0, 0.0, 0.0, 1.0),
            scale: (2.0, 2.0, 2.0),
            right_rotation: (0.0, 0.0, 0.0, 1.0),
        };
        entity.billboard = BillboardConstraints::Center;
        entity.brightness_override = 7;
        entity.view_range = 3.5;
        entity.shadow_radius = 0.25;
        entity.shadow_strength = 0.5;
        entity.width = 1.0;
        entity.height = 2.0;
        entity.glow_color_override = 0xFF00FF;
        entity.pos_rot_interpolation_duration = 12;
        entity.transformation_interpolation_duration = 4;
        entity.transformation_interpolation_start = 2;
        entity.text = "Hello".to_string();
        entity.line_width = 64;
        entity.background_color = 0x112233;
        entity.text_opacity = 100;
        entity.style_flags = FLAG_SHADOW | FLAG_ALIGN_LEFT;

        let packet = entity.metadata_packet().expect("non-default values are sent");
        let mut off = 0usize;
        let read_varint = |off: &mut usize| crate::protocol::read_varint(&packet, off);
        assert_eq!(read_varint(&mut off), 9, "entity id");
        // The base accessors are emitted in declaration order, so the three
        // interpolation timers come before the transformation.
        // DATA_POS_ROT_INTERPOLATION_DURATION (8), INT.
        assert_eq!(packet[off], DATA_POS_ROT_INTERPOLATION_DURATION);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_INT);
        assert_eq!(read_varint(&mut off), 12);
        // DATA_TRANSFORMATION_INTERPOLATION_START (9), INT.
        assert_eq!(packet[off], DATA_TRANSFORMATION_INTERPOLATION_START);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_INT);
        assert_eq!(read_varint(&mut off), 2);
        // DATA_TRANSFORMATION_INTERPOLATION_DURATION (10), INT.
        assert_eq!(packet[off], DATA_TRANSFORMATION_INTERPOLATION_DURATION);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_INT);
        assert_eq!(read_varint(&mut off), 4);
        // Transformation translation: index 11, VECTOR3 = 39, three big-endian floats.
        assert_eq!(packet[off], DATA_TRANSLATION);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_VECTOR3);
        assert_eq!(f32::from_be_bytes(packet[off..off + 4].try_into().unwrap()), 1.0);
        off += 12;
        // Scale: index 12, VECTOR3.
        assert_eq!(packet[off], DATA_SCALE);
        off += 1 + 1 + 12;
        // Billboard: index 15, BYTE, CENTER = 3.
        assert_eq!(packet[off], DATA_BILLBOARD);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BYTE);
        assert_eq!(packet[off], 3);
        off += 1;
        // Brightness override: index 16, INT.
        assert_eq!(packet[off], DATA_BRIGHTNESS_OVERRIDE);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_INT);
        assert_eq!(read_varint(&mut off), 7);
        // View range: index 17, FLOAT.
        assert_eq!(packet[off], DATA_VIEW_RANGE);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_FLOAT);
        assert_eq!(f32::from_be_bytes(packet[off..off + 4].try_into().unwrap()), 3.5);
        off += 4;
        // Shadow radius / strength: indices 18, 19, FLOAT.
        assert_eq!(packet[off], DATA_SHADOW_RADIUS);
        off += 1 + 1 + 4;
        assert_eq!(packet[off], DATA_SHADOW_STRENGTH);
        off += 1 + 1 + 4;
        // Width / height: indices 20, 21, FLOAT.
        assert_eq!(packet[off], DATA_WIDTH);
        off += 1 + 1 + 4;
        assert_eq!(packet[off], DATA_HEIGHT);
        off += 1 + 1 + 4;
        // Glow override: index 22, INT.
        assert_eq!(packet[off], DATA_GLOW_COLOR_OVERRIDE);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_INT);
        assert_eq!(read_varint(&mut off), 0xFF00FF);
        // Text: index 23, COMPONENT = 5, TAG_String + java utf.
        assert_eq!(packet[off], DATA_TEXT);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_COMPONENT);
        assert_eq!(packet[off], crate::nbt::TAG_STRING);
        off += 1;
        let len = u16::from_be_bytes([packet[off], packet[off + 1]]) as usize;
        off += 2;
        assert_eq!(&packet[off..off + len], b"Hello");
        off += len;
        // Line width: index 24, INT.
        assert_eq!(packet[off], DATA_LINE_WIDTH);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_INT);
        assert_eq!(read_varint(&mut off), 64);
        // Background: index 25, INT.
        assert_eq!(packet[off], DATA_BACKGROUND_COLOR);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_INT);
        assert_eq!(read_varint(&mut off), 0x112233);
        // Text opacity: index 26, BYTE.
        assert_eq!(packet[off], DATA_TEXT_OPACITY);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BYTE);
        assert_eq!(packet[off], 100);
        off += 1;
        // Style flags: index 27, BYTE.
        assert_eq!(packet[off], DATA_STYLE_FLAGS);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BYTE);
        assert_eq!(packet[off], FLAG_SHADOW | FLAG_ALIGN_LEFT);
        off += 1;
        assert_eq!(packet[off], 0xFF, "EOF marker");
        assert_eq!(off + 1, packet.len());
    }

    #[test]
    fn block_display_metadata_uses_the_block_state_serializer() {
        let mut entity = DisplayEntity::new(3, (0.5, 64.0, 0.5), 0.0, DisplayKind::Block);
        entity.block_state = 42;
        let packet = entity.metadata_packet().expect("block state is non-default");
        let mut off = 0usize;
        let read_varint = |off: &mut usize| crate::protocol::read_varint(&packet, off);
        assert_eq!(read_varint(&mut off), 3);
        assert_eq!(packet[off], DATA_BLOCK_STATE);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BLOCK_STATE);
        assert_eq!(read_varint(&mut off), 42);
        assert_eq!(packet[off], 0xFF);
    }

    #[test]
    fn item_display_metadata_carries_the_stack_and_context() {
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;
        let mut entity = DisplayEntity::new(5, (0.5, 64.0, 0.5), 0.0, DisplayKind::Item);
        entity.item = Stack::of(stone, 3);
        entity.item_display = ItemDisplayContext::Head;
        let packet = entity.metadata_packet().expect("item data is non-default");
        let mut off = 0usize;
        let read_varint = |off: &mut usize| crate::protocol::read_varint(&packet, off);
        assert_eq!(read_varint(&mut off), 5);
        assert_eq!(packet[off], DATA_ITEM_STACK);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_ITEM_STACK);
        let stack = crate::inventory::read_stack(&packet, &mut off).expect("item stack");
        assert_eq!(stack.item, Some(stone));
        assert_eq!(stack.count, 3);
        assert_eq!(packet[off], DATA_ITEM_DISPLAY);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BYTE);
        assert_eq!(packet[off], ItemDisplayContext::Head.id());
        off += 1;
        assert_eq!(packet[off], 0xFF);
    }

    #[test]
    fn interaction_metadata_only_sends_non_default_dimensions() {
        let entity = Interaction::new(7, (0.5, 64.0, 0.5), 0.0);
        assert!(entity.metadata_packet().is_none(), "all values are defaults");
        let mut entity = Interaction::new(7, (0.5, 64.0, 0.5), 0.0);
        entity.width = 2.5;
        entity.height = 0.5;
        entity.response = true;
        let packet = entity.metadata_packet().expect("non-default values are sent");
        let mut off = 0usize;
        let read_varint = |off: &mut usize| crate::protocol::read_varint(&packet, off);
        assert_eq!(read_varint(&mut off), 7);
        assert_eq!(packet[off], DATA_INTERACTION_WIDTH);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_FLOAT);
        assert_eq!(f32::from_be_bytes(packet[off..off + 4].try_into().unwrap()), 2.5);
        off += 4;
        assert_eq!(packet[off], DATA_INTERACTION_HEIGHT);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_FLOAT);
        assert_eq!(f32::from_be_bytes(packet[off..off + 4].try_into().unwrap()), 0.5);
        off += 4;
        assert_eq!(packet[off], DATA_INTERACTION_RESPONSE);
        off += 1;
        assert_eq!(read_varint(&mut off), SER_BOOLEAN);
        assert_eq!(packet[off], 1);
        off += 1;
        assert_eq!(packet[off], 0xFF);
    }

    #[test]
    fn display_nbt_round_trips_all_three_subtypes() {
        let context = component_core::registry_context::RegistryContext::default();
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;

        let mut block = DisplayEntity::new(1, (12.5, 64.0, -3.5), 90.0, DisplayKind::Block);
        block.x_rot = 5.0;
        block.transformation = Transformation {
            translation: (1.0, 2.0, 3.0),
            left_rotation: (0.1, 0.2, 0.3, 0.9),
            scale: (0.5, 0.5, 0.5),
            right_rotation: (0.0, 0.0, 0.0, 1.0),
        };
        block.billboard = BillboardConstraints::Vertical;
        block.brightness_override = 11;
        block.view_range = 2.0;
        block.shadow_radius = 0.5;
        block.shadow_strength = 0.25;
        block.width = 1.0;
        block.height = 2.0;
        block.glow_color_override = 0x123456;
        block.pos_rot_interpolation_duration = 10;
        block.transformation_interpolation_duration = 6;
        block.block_state = 77;
        let tag = block.to_nbt(&context).expect("serialise");
        assert_eq!(tag.get_string("id"), Some("minecraft:block_display"));
        assert_eq!(tag.get_int("block_state"), Some(77));
        let restored = DisplayEntity::from_nbt(&tag, &context).expect("deserialise");
        assert_eq!(restored.pos, block.pos);
        assert_eq!(restored.yaw, 90.0);
        assert_eq!(restored.x_rot, 5.0);
        assert_eq!(restored.kind, DisplayKind::Block);
        assert_eq!(restored.transformation, block.transformation);
        assert_eq!(restored.billboard, BillboardConstraints::Vertical);
        assert_eq!(restored.brightness_override, 11);
        assert_eq!(restored.view_range, 2.0);
        assert_eq!(restored.shadow_radius, 0.5);
        assert_eq!(restored.shadow_strength, 0.25);
        assert_eq!((restored.width, restored.height), (1.0, 2.0));
        assert_eq!(restored.glow_color_override, 0x123456);
        assert_eq!(restored.pos_rot_interpolation_duration, 10);
        assert_eq!(restored.transformation_interpolation_duration, 6);
        assert_eq!(restored.block_state, 77);
        assert_eq!(restored.id, 0, "runtime ids are reassigned on load");

        let mut item = DisplayEntity::new(2, (0.5, 70.0, 0.5), 0.0, DisplayKind::Item);
        item.item = Stack::of(stone, 4);
        item.item_display = ItemDisplayContext::TwoD;
        let tag = item.to_nbt(&context).expect("serialise");
        assert_eq!(tag.get_string("item_display"), Some("two_d"));
        let restored = DisplayEntity::from_nbt(&tag, &context).expect("deserialise");
        assert_eq!(restored.kind, DisplayKind::Item);
        assert_eq!(restored.item.item, Some(stone));
        assert_eq!(restored.item.count, 4);
        assert_eq!(restored.item_display, ItemDisplayContext::TwoD);

        let mut text = DisplayEntity::new(3, (0.5, 80.0, 0.5), 0.0, DisplayKind::Text);
        text.text = "Hello display".to_string();
        text.line_width = 64;
        text.background_color = 0x00FF00;
        text.text_opacity = 42;
        text.style_flags = FLAG_SHADOW | FLAG_SEE_THROUGH | FLAG_ALIGN_RIGHT;
        let tag = text.to_nbt(&context).expect("serialise");
        assert_eq!(tag.get_string("text"), Some("Hello display"));
        let restored = DisplayEntity::from_nbt(&tag, &context).expect("deserialise");
        assert_eq!(restored.kind, DisplayKind::Text);
        assert_eq!(restored.text, "Hello display");
        assert_eq!(restored.line_width, 64);
        assert_eq!(restored.background_color, 0x00FF00);
        assert_eq!(restored.text_opacity, 42);
        assert_eq!(
            restored.style_flags,
            FLAG_SHADOW | FLAG_SEE_THROUGH | FLAG_ALIGN_RIGHT
        );
        assert_eq!(TextAlign::from_flags(restored.style_flags), TextAlign::Right);
    }

    #[test]
    fn display_nbt_rejects_wrong_ids_and_malformed_values() {
        let context = component_core::registry_context::RegistryContext::default();
        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:pig");
        assert!(DisplayEntity::from_nbt(&tag, &context).is_err());

        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:text_display");
        tag.put_list("Pos", vec![crate::nbt::Tag::Double(0.0), crate::nbt::Tag::Double(0.0)]);
        assert!(DisplayEntity::from_nbt(&tag, &context).is_err());

        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:block_display");
        tag.put_list("Pos", vec![
            crate::nbt::Tag::Double(f64::NAN),
            crate::nbt::Tag::Double(0.0),
            crate::nbt::Tag::Double(0.0),
        ]);
        assert!(DisplayEntity::from_nbt(&tag, &context).is_err());

        // A teleport duration beyond the native 0..59 clamp is folded back.
        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:block_display");
        tag.put_list("Pos", vec![
            crate::nbt::Tag::Double(0.0),
            crate::nbt::Tag::Double(64.0),
            crate::nbt::Tag::Double(0.0),
        ]);
        tag.put_int("teleport_duration", 500);
        let restored = DisplayEntity::from_nbt(&tag, &context).expect("deserialise");
        assert_eq!(restored.pos_rot_interpolation_duration, 59);
    }

    #[test]
    fn interaction_nbt_round_trips_dimensions_and_actions() {
        let mut entity = Interaction::new(8, (4.5, 64.0, 6.5), 45.0);
        entity.x_rot = 1.0;
        entity.width = 3.0;
        entity.height = 0.5;
        entity.response = true;
        entity.attack = Some(PlayerAction { player: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16], timestamp: 1234 });
        entity.interaction = Some(PlayerAction { player: [0; 16], timestamp: -5 });
        let tag = entity.to_nbt().expect("serialise");
        assert_eq!(tag.get_string("id"), Some("minecraft:interaction"));
        assert_eq!(tag.get_float("width"), Some(3.0));
        assert_eq!(tag.get_bool("response"), Some(true));
        let restored = Interaction::from_nbt(&tag).expect("deserialise");
        assert_eq!(restored.pos, entity.pos);
        assert_eq!(restored.yaw, 45.0);
        assert_eq!(restored.x_rot, 1.0);
        assert_eq!((restored.width, restored.height), (3.0, 0.5));
        assert!(restored.response);
        assert_eq!(restored.attack, entity.attack);
        assert_eq!(restored.interaction, entity.interaction);
        assert_eq!(restored.id, 0, "runtime ids are reassigned on load");

        let mut tag = crate::nbt::Compound::new();
        tag.put_string("id", "minecraft:interaction");
        assert!(Interaction::from_nbt(&tag).is_err(), "missing Pos is rejected");
    }

    #[test]
    fn display_and_interaction_bounds_follow_their_dimensions() {
        let mut display = DisplayEntity::new(1, (10.5, 64.0, 10.5), 0.0, DisplayKind::Block);
        display.width = 2.0;
        display.height = 4.0;
        let bounds = display.bounds();
        assert_eq!((bounds.min_x, bounds.min_z), (9.5, 9.5));
        assert_eq!((bounds.max_x, bounds.max_z), (11.5, 11.5));
        assert_eq!((bounds.min_y, bounds.max_y), (64.0, 68.0));

        let mut interaction = Interaction::new(2, (0.5, 64.0, 0.5), 0.0);
        interaction.width = 2.0;
        interaction.height = 2.0;
        let bounds = interaction.bounds();
        assert_eq!((bounds.min_x, bounds.min_z), (-0.5, -0.5));
        assert_eq!((bounds.max_x, bounds.max_z), (1.5, 1.5));
        assert_eq!((bounds.min_y, bounds.max_y), (64.0, 66.0));
    }
}
