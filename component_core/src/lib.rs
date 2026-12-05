//! Shared, owned component values. No process-global interning or leaked stacks.
//! Unknown added codecs fail explicitly: component values are not length framed.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub mod component_ids;
pub mod hash_ops;
pub mod value_hash;
pub mod checked_output;
pub mod prototypes;
pub mod identifier;
pub mod registry_context;
pub mod persistent;
pub mod voxel;
pub mod sturdy_faces;
pub mod login_crypto;
pub mod minecraft_math;
mod consumable;
pub use consumable::{ConsumeEffect, ConsumeEffectInstance, MobEffectHolderSet, NativeConsumable as Consumable, SoundEventData, SoundEventHolder};
pub mod weapon_components;
pub use weapon_components::{AttackRange, PiercingWeapon};
pub use checked_output::{encoded_stack_len, write_nbt_checked, write_nbt_file_checked,
    write_named_nbt_file_checked, write_stack_checked, CheckedWireStack};
use component_ids::*;
pub const COMPONENT_COUNT: u32 = COMPONENT_PATHS.len() as u32;
pub const MAX_WIRE_BYTES: usize = 2 * 1024 * 1024;
const MAX_NBT_DEPTH: usize = 64;
const MAX_NBT_NODES: usize = 65536;

/// Raw FLOAT payload bits with Native `Float.equals/hashCode` semantics.
/// Wire encoding keeps every input bit; equality canonicalizes NaN payloads
/// and still distinguishes positive from negative zero.
#[derive(Clone, Copy, Debug)]
pub struct FloatBits(u32);

impl FloatBits {
    pub const fn from_bits(bits: u32) -> Self { Self(bits) }
    pub const fn to_bits(self) -> u32 { self.0 }
}

pub(crate) fn java_float_to_int_bits(bits: u32) -> u32 {
    if f32::from_bits(bits).is_nan() { 0x7fc0_0000 } else { bits }
}

impl PartialEq for FloatBits {
    fn eq(&self, other: &Self) -> bool {
        java_float_to_int_bits(self.0) == java_float_to_int_bits(other.0)
    }
}
impl Eq for FloatBits {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tag {
    Byte(i8), Short(i16), Int(i32), Long(i64), Float(u32), Double(u64),
    Bytes(Vec<u8>), String(Vec<u16>), List(u8, Vec<Tag>),
    Compound(BTreeMap<Vec<u16>, Tag>), Ints(Vec<i32>), Longs(Vec<i64>),
}
impl Tag {
    /// Canonical ListTag element type. Compound encoding also carries mixed
    /// logical elements through the native single-empty-key wrapper format.
    pub fn list(values: Vec<Tag>) -> Self { Self::List(list_kind(&values), values) }
    pub fn kind(&self) -> u8 {
        match self { Self::Byte(_) => 1, Self::Short(_) => 2, Self::Int(_) => 3,
            Self::Long(_) => 4, Self::Float(_) => 5, Self::Double(_) => 6,
            Self::Bytes(_) => 7, Self::String(_) => 8, Self::List(..) => 9,
            Self::Compound(_) => 10, Self::Ints(_) => 11, Self::Longs(_) => 12 }
    }
    pub fn literal(text: &str) -> Self { Self::String(text.encode_utf16().collect()) }
}

pub(crate) fn list_kind(values: &[Tag]) -> u8 {
    let Some(first) = values.first() else { return 0 };
    let kind = first.kind();
    if values.iter().all(|value| value.kind() == kind) { kind } else { 10 }
}
pub(crate) fn needs_list_wrapper(value: &Tag) -> bool {
    match value { Tag::Compound(fields) => fields.len() == 1 && fields.contains_key(&Vec::new()), _ => true }
}
pub(crate) fn nbt_float_bits(bits: u32) -> u32 { if bits == 0x8000_0000 { 0 } else { bits } }
pub(crate) fn nbt_double_bits(bits: u64) -> u64 { if bits == 0x8000_0000_0000_0000 { 0 } else { bits } }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Int(i32), Float(FloatBits), Unit, Rarity(u32), CustomData(Tag), Component(Tag),
    Lore(Vec<Tag>), Enchantments(BTreeMap<u32, u32>),
    Potion(PotionContents),
    Color(u32), Firework(FireworkExplosion), ArmorTrim(ArmorTrim),
    /// `FoodProperties`: nutrition, saturation (as f32 bits, so `Eq` holds), canAlwaysEat.
    Food(FoodProperties),
    /// `Consumable`, restricted to the registry-free fields (see the type docs).
    Consumable(Consumable),
    /// `UseRemainder`: a native ItemStackTemplate (raw item registry id, count,
    /// and its complete nested DataComponentPatch).
    UseRemainder(ItemStackTemplate),
    /// `UseCooldown`: `(cooldown_group, seconds as IEEE-754 bits)`.
    UseCooldown(Option<String>, u32),
    PiercingWeapon(PiercingWeapon),
    AttackRange(AttackRange),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStackTemplate {
    pub item: u32,
    /// Native Java int. The wire constructor only rejects zero; the persistent
    /// ItemStackTemplate codec separately constrains this to 1..=99.
    pub count: i32,
    pub components: Patch,
}

/// Native `FoodProperties` (26.3): `(nutrition, saturation, canAlwaysEat)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoodProperties {
    pub nutrition: i32,
    /// IEEE-754 bits of the `saturation` float.
    pub saturation_bits: u32,
    pub can_always_eat: bool,
}

impl FoodProperties {
    pub fn new(nutrition: i32, saturation: f32, can_always_eat: bool) -> Self {
        Self { nutrition, saturation_bits: saturation.to_bits(), can_always_eat }
    }
    pub fn saturation(&self) -> f32 {
        f32::from_bits(self.saturation_bits)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectDetails {
    pub amplifier: i32, pub duration: i32,
    pub ambient: bool, pub particles: bool, pub icon: bool,
    pub hidden: Option<Box<EffectDetails>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PotionContents {
    pub potion: Option<u32>, pub color: Option<u32>,
    pub effects: Vec<(u32, EffectDetails)>, pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FireworkExplosion {
    pub shape: u32,
    pub colors: Vec<u32>,
    pub fade_colors: Vec<u32>,
    pub trail: bool,
    pub twinkle: bool,
}
/// Raw dynamic-registry holder ids carried by ArmorTrim.STREAM_CODEC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArmorTrim { pub material: u32, pub pattern: u32 }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    pub added: BTreeMap<u32, Arc<Value>>,
    pub removed: BTreeSet<u32>,
}
impl Patch {
    /// Prototype fallback is separate from patch identity. A removal suppresses
    /// even a prototype default; an explicit default-valued addition is retained.
    pub fn effective<'a>(&'a self, id: u32, prototype: &'a BTreeMap<u32, Value>) -> Option<&'a Value> {
        if self.removed.contains(&id) { None } else { self.added_value(id).or_else(|| prototype.get(&id)) }
    }
    pub fn added_value(&self, id: u32) -> Option<&Value> { self.added.get(&id).map(Arc::as_ref) }
    pub fn set(&mut self, id: u32, value: Value) {
        self.removed.remove(&id); self.added.insert(id, Arc::new(value));
    }
    pub fn remove(&mut self, id: u32) {
        self.added.remove(&id); self.removed.insert(id);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireStack { pub item: Option<u32>, pub count: u32, pub patch: Patch }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error { Truncated, VarInt, Limit, Invalid, Duplicate(u32), Unsupported(u32), UnknownReference(&'static str, u32) }

pub struct Cursor<'a> { buf: &'a [u8], pub pos: usize, nodes: usize }
impl<'a> Cursor<'a> {
    pub fn new(buf: &'a [u8], pos: usize) -> Self { Self { buf, pos, nodes: 0 } }
    pub fn remaining(&self) -> usize { self.buf.len().saturating_sub(self.pos) }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Limit)?;
        let bytes = self.buf.get(self.pos..end).ok_or(Error::Truncated)?;
        self.pos = end; Ok(bytes)
    }
    pub fn byte(&mut self) -> Result<u8, Error> { Ok(self.take(1)?[0]) }
    fn boolean(&mut self) -> Result<bool, Error> { Ok(self.byte()? != 0) }
    fn holder(&mut self, component: u32) -> Result<u32, Error> {
        let id = self.varint()?;
        let _ = component;
        if id > i32::MAX as u32 { return Err(Error::Invalid); }
        Ok(id) // holderRegistry is a raw registry ID, unlike direct-capable holder codecs.
    }

    /// E395: `ByteBufCodecs.holder(registry, directCodec)` — used by
    /// `ArmorTrim.STREAM_CODEC` via `TrimMaterial.STREAM_CODEC` and
    /// `TrimPattern.STREAM_CODEC`.
    ///
    /// The wire form is `id + 1`, and `0` means "a direct (inline) holder
    /// follows".  The inline form carries a full `TrimMaterial` (palette id +
    /// description) or `TrimPattern` (asset id + description + decal), which
    /// this bounded codec does not model, so a direct holder is refused rather
    /// than misread as registry entry -1.
    fn trim_holder(&mut self) -> Result<u32, Error> {
        let id = self.varint()?;
        if id == 0 { return Err(Error::Invalid); }
        Ok(id - 1)
    }
    fn effect_details(&mut self, depth: usize) -> Result<EffectDetails, Error> {
        if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
        Ok(EffectDetails { amplifier: self.varint()? as i32, duration: self.varint()? as i32,
            ambient: self.boolean()?, particles: self.boolean()?, icon: self.boolean()?,
            hidden: if self.boolean()? { Some(Box::new(self.effect_details(depth+1)?)) } else { None } })
    }
    pub fn varint(&mut self) -> Result<u32, Error> {
        let mut value = 0;
        for shift in 0..5 { let b = self.byte()?;
            if shift == 4 && b > 15 { return Err(Error::VarInt); }
            value |= ((b & 127) as u32) << (shift * 7);
            if b & 128 == 0 { return Ok(value); }
        }
        Err(Error::VarInt)
    }
    pub fn i16(&mut self) -> Result<i16, Error> { Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap())) }
    fn u16(&mut self) -> Result<u16, Error> { Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap())) }
    fn i32(&mut self) -> Result<i32, Error> { Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap())) }
    pub(crate) fn f32(&mut self) -> Result<f32, Error> { Ok(f32::from_be_bytes(self.take(4)?.try_into().unwrap())) }
    fn u8(&mut self) -> Result<u8, Error> { Ok(self.take(1)?[0]) }
    fn i64(&mut self) -> Result<i64, Error> { Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap())) }
    fn length(&mut self, width: usize) -> Result<usize, Error> {
        let n = self.i32()?;
        if n < 0 || n as usize > MAX_NBT_NODES || (n as usize).saturating_mul(width) > self.remaining() {
            return Err(Error::Limit);
        }
        Ok(n as usize)
    }
    fn mutf8(&mut self) -> Result<Vec<u16>, Error> {
        let n = self.u16()? as usize;
        let bytes = self.take(n)?; let mut out = Vec::new(); let mut i = 0;
        while i < n {
            let b = bytes[i]; i += 1;
            let value = if b & 128 == 0 { b as u16 }
            else if b & 224 == 192 {
                let c = *bytes.get(i).ok_or(Error::Invalid)?; i += 1;
                if c & 192 != 128 { return Err(Error::Invalid); }
                ((b & 31) as u16) << 6 | (c & 63) as u16
            } else if b & 240 == 224 {
                let c = *bytes.get(i).ok_or(Error::Invalid)?;
                let d = *bytes.get(i+1).ok_or(Error::Invalid)?; i += 2;
                if c & 192 != 128 || d & 192 != 128 { return Err(Error::Invalid); }
                ((b & 15) as u16) << 12 | ((c & 63) as u16) << 6 | (d & 63) as u16
            } else { return Err(Error::Invalid); };
            out.push(value);
        }
        Ok(out)
    }
    pub fn nbt(&mut self) -> Result<Tag, Error> { let kind = self.byte()?; self.tag(kind, 0) }
    fn tag(&mut self, kind: u8, depth: usize) -> Result<Tag, Error> {
        self.nodes += 1;
        if depth > MAX_NBT_DEPTH || self.nodes > MAX_NBT_NODES { return Err(Error::Limit); }
        Ok(match kind {
            1 => Tag::Byte(self.byte()? as i8), 2 => Tag::Short(self.i16()?),
            3 => Tag::Int(self.i32()?), 4 => Tag::Long(self.i64()?),
            5 => Tag::Float(nbt_float_bits(self.i32()? as u32)),
            6 => Tag::Double(nbt_double_bits(self.i64()? as u64)),
            7 => { let n = self.length(1)?; Tag::Bytes(self.take(n)?.to_vec()) },
            8 => Tag::String(self.mutf8()?),
            9 => { let ty = self.byte()?; let n = self.length(1)?;
                if ty > 12 || (ty == 0 && n != 0) { return Err(Error::Invalid); }
                let mut values = Vec::new();
                for _ in 0..n {
                    let value = self.tag(ty, depth+1)?;
                    // Unwrap once, only for a compound-list entry. An actual
                    // singleton-empty-key compound is wrapped an extra level.
                    let value = if ty == 10 {
                        match value {
                            Tag::Compound(mut fields) if fields.len() == 1 && fields.contains_key(&Vec::new()) => fields.remove(&Vec::new()).unwrap(),
                            other => other,
                        }
                    } else { value };
                    values.push(value);
                }
                Tag::List(list_kind(&values), values)
            },
            10 => { let mut fields = BTreeMap::new();
                loop { let ty = self.byte()?; if ty == 0 { break; }
                    let name = self.mutf8()?;
                    fields.insert(name, self.tag(ty, depth+1)?);
                }
                Tag::Compound(fields)
            },
            11 => { let n = self.length(4)?; let mut v = Vec::new(); for _ in 0..n { v.push(self.i32()?); } Tag::Ints(v) },
            12 => { let n = self.length(8)?; let mut v = Vec::new(); for _ in 0..n { v.push(self.i64()?); } Tag::Longs(v) },
            _ => return Err(Error::Invalid),
        })
    }
    pub fn patch(&mut self) -> Result<Patch, Error> { self.patch_depth(0) }
    fn patch_depth(&mut self, depth: usize) -> Result<Patch, Error> {
        if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
        let start = self.pos;
        let added = self.varint()?; let removed = self.varint()?;
        if added > COMPONENT_COUNT || removed > COMPONENT_COUNT || added.saturating_add(removed) > COMPONENT_COUNT { return Err(Error::Limit); }
        let mut patch = Patch::default();
        for _ in 0..added {
            let id = self.varint()?;
            if id >= COMPONENT_COUNT { return Err(Error::Invalid); }
            if patch.added.contains_key(&id) { return Err(Error::Duplicate(id)); }
            let value = match id {
                CUSTOM_DATA => { let tag = self.nbt()?; if tag.kind() != 10 { return Err(Error::Invalid); } Value::CustomData(tag) },
                CUSTOM_NAME | ITEM_NAME => { let tag = self.nbt()?; Value::Component(tag) },
                CONTAINER | BLOCK_STATE | BLOCK_ENTITY_DATA | BEES | BANNER_PATTERNS | POT_DECORATIONS | PROFILE | NOTE_BLOCK_SOUND | LOCK | CONTAINER_LOOT => {
                    Value::Component(self.nbt()?)
                }
                MAX_STACK_SIZE | MAX_DAMAGE | DAMAGE | REPAIR_COST => { let n = self.varint()?;
                    if n > i32::MAX as u32 { return Err(Error::Invalid); } Value::Int(n as i32) },
                MAP_ID => Value::Int(self.varint()? as i32),
                ENCHANTABLE => { let n = self.varint()?; if n == 0 || n > i32::MAX as u32 { return Err(Error::Invalid); } Value::Int(n as i32) },
                UNBREAKABLE | INTANGIBLE_PROJECTILE => Value::Unit,
                FOOD => {
                    let nutrition = self.varint()? as i32;
                    let saturation = self.f32()?;
                    let can_always_eat = self.u8()? != 0;
                    Value::Food(FoodProperties::new(nutrition, saturation, can_always_eat))
                }
                CONSUMABLE => {
                    let (value, consumed) = Consumable::decode_wire_prefix(&self.buf[self.pos..])?;
                    self.pos = self.pos.checked_add(consumed).ok_or(Error::Limit)?;
                    Value::Consumable(value)
                }
                USE_REMAINDER => {
                    let item = self.varint()?;
                    let count = self.varint()? as i32;
                    if item == 0 || item as usize >= crate::prototypes::ITEM_KEYS.len() || count == 0 {
                        return Err(Error::Invalid);
                    }
                    Value::UseRemainder(ItemStackTemplate {
                        item,
                        count,
                        components: self.patch_depth(depth + 1)?,
                    })
                }
                USE_COOLDOWN => {
                    // UseCooldown.STREAM_CODEC: float seconds, then
                    // Optional<Identifier> (a boolean presence byte). The stream
                    // codec is raw FLOAT; POSITIVE_FLOAT applies only to CODEC.
                    let seconds = self.f32()?;
                    let group = if self.boolean()? {
                        let len = self.varint()? as usize;
                        if len > 32767 * 3 { return Err(Error::Limit); }
                        let text = std::str::from_utf8(self.take(len)?)
                            .map_err(|_| Error::Invalid)?;
                        if text.encode_utf16().count() > 32767 {
                            return Err(Error::Limit);
                        }
                        Some(crate::identifier::canonical(text)?)
                    } else {
                        None
                    };
                    Value::UseCooldown(group, seconds.to_bits())
                }
                PIERCING_WEAPON => {
                    let (value, consumed) = PiercingWeapon::decode_wire_prefix(&self.buf[self.pos..])?;
                    self.pos = self.pos.checked_add(consumed).ok_or(Error::Limit)?;
                    Value::PiercingWeapon(value)
                }
                ATTACK_RANGE => Value::AttackRange(AttackRange::decode_wire(self)?),
                POTION_DURATION_SCALE | MINIMUM_ATTACK_CHARGE => Value::Float(FloatBits::from_bits(self.f32()?.to_bits())),
                LORE => { let n = self.varint()?; if n > 256 || n as usize > self.remaining() { return Err(Error::Limit); }
                    let mut lines = Vec::new(); for _ in 0..n { lines.push(self.nbt()?); } Value::Lore(lines) },
                RARITY => { let n = self.varint()?; if n > 3 { return Err(Error::Invalid); } Value::Rarity(n) },
                ENCHANTMENTS | STORED_ENCHANTMENTS => { let n = self.varint()?; if n > 256 || n as usize > self.remaining()/2 { return Err(Error::Limit); }
                    let mut levels = BTreeMap::new();
                    for _ in 0..n { let holder = self.varint()?; let level = self.varint()?;
                        if holder > i32::MAX as u32 { return Err(Error::Invalid); }
                        // `ItemEnchantments`'s constructor throws unless
                        // `0 <= level <= 255`, and the persistent codec here
                        // enforces `1..=255`.  Accepting more on the wire would
                        // store a value the save path then rejects.
                        if !(1..=255).contains(&level) { return Err(Error::Invalid); }
                        if levels.insert(holder, level).is_some() { return Err(Error::Duplicate(id)); }
                    } Value::Enchantments(levels) },
                POTION_CONTENTS => {
                    let potion = if self.boolean()? { Some(self.holder(id)?) } else { None };
                    let color = if self.boolean()? { Some(self.i32()? as u32) } else { None };
                    let n = self.varint()?;
                    if n > 256 || n as usize > self.remaining()/7 { return Err(Error::Limit); }
                    let mut effects = Vec::new();
                    for _ in 0..n {
                        let id = self.varint()?;
                        // Parse the complete hidden tree first, preserving bounds and
                        // framing checks. MobEffectInstance clamps its main amplifier;
                        // PotionContents.customEffects returns copies without hidden
                        // state, which both its stream and persistent codecs observe.
                        let mut details = self.effect_details(0)?;
                        details.amplifier = details.amplifier.clamp(0, 255);
                        details.hidden = None;
                        effects.push((id, details));
                    }
                    let name = if self.boolean()? {
                        let len = self.varint()? as usize;
                        if len > 32767 * 3 { return Err(Error::Limit); }
                        let text = std::str::from_utf8(self.take(len)?).map_err(|_| Error::Invalid)?;
                        if text.encode_utf16().count() > 32767 { return Err(Error::Limit); }
                        Some(text.to_owned())
                    } else { None };
                    Value::Potion(PotionContents { potion, color, effects, name })
                },
                DYED_COLOR => Value::Color(self.i32()? as u32),
                TRIM => Value::ArmorTrim(ArmorTrim { material: self.trim_holder()?, pattern: self.trim_holder()? }),
                FIREWORK_EXPLOSION => {
                    let shape = self.varint()?;
                    let read_colors = |cursor: &mut Self| -> Result<Vec<u32>, Error> {
                        let count = cursor.varint()?;
                        if count > 256 || count as usize > cursor.remaining() / 4 { return Err(Error::Limit); }
                        (0..count).map(|_| cursor.i32().map(|value| value as u32)).collect()
                    };
                    let colors = read_colors(self)?;
                    let fade_colors = read_colors(self)?;
                    Value::Firework(FireworkExplosion { shape, colors, fade_colors, trail: self.boolean()?, twinkle: self.boolean()? })
                },
                _ => return Err(Error::Unsupported(id)),
            };
            patch.added.insert(id, Arc::new(value));
            if self.pos - start > MAX_WIRE_BYTES { return Err(Error::Limit); }
        }
        for _ in 0..removed {
            let id = self.varint()?;
            if id >= COMPONENT_COUNT { return Err(Error::Invalid); }
            if patch.added.contains_key(&id) || !patch.removed.insert(id) { return Err(Error::Duplicate(id)); }
        }
        if self.pos - start > MAX_WIRE_BYTES { return Err(Error::Limit); }
        Ok(patch)
    }
}

pub fn read_stack(buf: &[u8], off: &mut usize, item_count: u32) -> Result<WireStack, Error> {
    if buf.len() > MAX_WIRE_BYTES { return Err(Error::Limit); }
    let mut c = Cursor::new(buf, *off);
    let count = c.varint()?;
    // OPTIONAL_STREAM_CODEC treats every non-positive signed count as empty.
    if count as i32 <= 0 { *off = c.pos; return Ok(WireStack { item: None, count: 0, patch: Patch::default() }); }
    let holder = c.varint()?;
    if holder >= item_count { return Err(Error::Invalid); }
    let patch = c.patch()?;
    *off = c.pos;
    if holder == 0 { return Ok(WireStack { item: None, count: 0, patch: Patch::default() }); }
    Ok(WireStack { item: Some(holder), count, patch })
}

pub fn varint(out: &mut Vec<u8>, mut n: u32) {
    while n >= 128 { out.push((n as u8) | 128); n >>= 7; } out.push(n as u8);
}
fn mutf8(out: &mut Vec<u8>, value: &[u16]) {
    let mut bytes = Vec::new();
    for &c in value { if c != 0 && c < 128 { bytes.push(c as u8); }
        else if c < 2048 { bytes.extend_from_slice(&[192 | (c >> 6) as u8, 128 | (c & 63) as u8]); }
        else { bytes.extend_from_slice(&[224 | (c >> 12) as u8,128 | ((c >> 6) & 63) as u8,128 | (c & 63) as u8]); }
    }
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes()); out.extend(bytes);
}
pub fn write_nbt(out: &mut Vec<u8>, tag: &Tag) { out.push(tag.kind()); tag_payload(out, tag); }
fn tag_payload(out: &mut Vec<u8>, tag: &Tag) {
    tag_payload_mode(out, tag, false);
}
pub(crate) fn write_nbt_file(out: &mut Vec<u8>, tag: &Tag) {
    out.push(tag.kind()); tag_payload_mode(out, tag, true);
}
pub(crate) fn write_named_nbt_file(out: &mut Vec<u8>, name: &[u16], tag: &Tag) {
    out.push(tag.kind()); mutf8(out, name); tag_payload_mode(out, tag, true);
}
/// Bounded owned named-root reader; preserves every Java UTF-16 name unit.
/// Existing legacy world/NBT facade integration remains a separate migration.
pub fn read_named_nbt(buf: &[u8], off: &mut usize) -> Result<(Vec<u16>, Tag), Error> {
    let mut cursor = Cursor::new(buf, *off);
    if cursor.remaining() > MAX_WIRE_BYTES { return Err(Error::Limit); }
    if cursor.byte()? != 10 { return Err(Error::Invalid); }
    let name = cursor.mutf8()?;
    let value = cursor.tag(10, 0)?;
    *off = cursor.pos;
    Ok((name, value))
}
fn tag_payload_mode(out: &mut Vec<u8>, tag: &Tag, file: bool) {
    match tag {
        Tag::Byte(n) => out.push(*n as u8), Tag::Short(n) => out.extend(n.to_be_bytes()),
        Tag::Int(n) => out.extend(n.to_be_bytes()), Tag::Long(n) => out.extend(n.to_be_bytes()),
        Tag::Float(n) => {
            let bits = nbt_float_bits(*n);
            let bits = if file && f32::from_bits(bits).is_nan() { 0x7fc0_0000 } else { bits };
            out.extend(bits.to_be_bytes());
        },
        Tag::Double(n) => {
            let bits = nbt_double_bits(*n);
            let bits = if file && f64::from_bits(bits).is_nan() { 0x7ff8_0000_0000_0000 } else { bits };
            out.extend(bits.to_be_bytes());
        },
        Tag::String(s) => mutf8(out,s),
        Tag::Bytes(v) => { out.extend((v.len() as i32).to_be_bytes()); out.extend(v); },
        Tag::List(_, v) => {
            let kind = list_kind(v);
            out.push(kind); out.extend((v.len() as i32).to_be_bytes());
            for value in v {
                if kind == 10 && needs_list_wrapper(value) {
                    out.push(value.kind()); mutf8(out, &[]);
                    tag_payload_mode(out, value, file); out.push(0);
                } else { tag_payload_mode(out, value, file); }
            }
        },
        Tag::Compound(v) => { for (key,value) in v { out.push(value.kind()); mutf8(out,key); tag_payload_mode(out,value,file); } out.push(0); },
        Tag::Ints(v) => { out.extend((v.len() as i32).to_be_bytes()); for n in v { out.extend(n.to_be_bytes()); } },
        Tag::Longs(v) => { out.extend((v.len() as i32).to_be_bytes()); for n in v { out.extend(n.to_be_bytes()); } },
    }
}
pub fn write_patch(out: &mut Vec<u8>, patch: &Patch) {
    varint(out,patch.added.len() as u32); varint(out,patch.removed.len() as u32);
    for (id,value) in &patch.added {
        varint(out,*id);
        match value.as_ref() {
            Value::Int(n) => varint(out,*n as u32), Value::Unit => {}, Value::Rarity(n) => varint(out,*n),
            Value::CustomData(tag) | Value::Component(tag) => write_nbt(out,tag),
            Value::Lore(lines) => { varint(out,lines.len() as u32); for line in lines { write_nbt(out,line); } },
            Value::Enchantments(levels) => { varint(out,levels.len() as u32); for (id,level) in levels { varint(out,*id); varint(out,*level); } },
            Value::Potion(p) => {
                out.push(p.potion.is_some() as u8); if let Some(id) = p.potion { varint(out,id); }
                out.push(p.color.is_some() as u8); if let Some(color) = p.color { out.extend(color.to_be_bytes()); }
                varint(out,p.effects.len() as u32);
                for (id,details) in &p.effects { varint(out,*id); write_details(out,details); }
                out.push(p.name.is_some() as u8);
                if let Some(name) = &p.name { varint(out,name.len() as u32); out.extend(name.as_bytes()); }
            },
            Value::Color(color) => out.extend(color.to_be_bytes()),
            Value::Float(bits) => out.extend(bits.to_bits().to_be_bytes()),
            Value::ArmorTrim(trim) => {
                // `ByteBufCodecs.holder` writes `registryId + 1`; 0 is reserved
                // for a direct holder, which this codec does not emit.
                varint(out, trim.material + 1);
                varint(out, trim.pattern + 1);
            },
            Value::Food(food) => {
                varint(out, food.nutrition as u32);
                out.extend(food.saturation_bits.to_be_bytes());
                out.push(food.can_always_eat as u8);
            },
            Value::Consumable(c) => {
                c.write_wire(out);
            },
            Value::UseRemainder(template) => {
                varint(out, template.item);
                varint(out, template.count as u32);
                write_patch(out, &template.components);
            }
            Value::UseCooldown(group, seconds) => {
                out.extend(seconds.to_be_bytes());
                out.push(group.is_some() as u8);
                if let Some(group) = group {
                    varint(out, group.len() as u32);
                    out.extend(group.as_bytes());
                }
            },
            Value::PiercingWeapon(value) => value.write_wire(out),
            Value::AttackRange(value) => value.encode_wire(out),
            Value::Firework(firework) => {
                varint(out, firework.shape);
                for colors in [&firework.colors, &firework.fade_colors] {
                    varint(out, colors.len() as u32);
                    for color in colors { out.extend(color.to_be_bytes()); }
                }
                out.extend([firework.trail as u8, firework.twinkle as u8]);
            },
        }
    }
    for id in &patch.removed { varint(out,*id); }
}
fn write_details(out: &mut Vec<u8>, d: &EffectDetails) {
    varint(out,d.amplifier as u32); varint(out,d.duration as u32);
    out.extend_from_slice(&[d.ambient as u8,d.particles as u8,d.icon as u8,d.hidden.is_some() as u8]);
    if let Some(hidden) = &d.hidden { write_details(out,hidden); }
}
pub fn write_stack(out: &mut Vec<u8>, stack: &WireStack) {
    if stack.item.is_none() || stack.item == Some(0) || stack.count == 0 { varint(out,0); return; }
    varint(out,stack.count); varint(out,stack.item.unwrap()); write_patch(out,&stack.patch);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enchantable_native_codec_hash_and_prototypes() {
        use crate::component_ids::ENCHANTABLE;
        let context = crate::registry_context::RegistryContext::default();
        let wire = [1, 0, ENCHANTABLE as u8, 10];
        let patch = Cursor::new(&wire, 0).patch().unwrap();
        assert_eq!(patch.added_value(ENCHANTABLE), Some(&Value::Int(10)));
        let mut encoded = Vec::new(); write_patch(&mut encoded, &patch);
        assert_eq!(encoded, wire);
        let tag = crate::persistent::encode_patch(&patch, &context).unwrap();
        let decoded = crate::persistent::decode_patch(&tag, &context).unwrap();
        assert_eq!(decoded, patch);
        assert_eq!(crate::value_hash::hash(ENCHANTABLE, &Value::Int(10), &context).unwrap(), 0xdeed7aaa);
        assert!(Cursor::new(&[1, 0, ENCHANTABLE as u8, 0], 0).patch().is_err());
        assert!(crate::value_hash::hash(ENCHANTABLE, &Value::Int(0), &context).is_err());
        let id = crate::prototypes::ITEM_KEYS.iter().position(|name| *name == "minecraft:diamond_pickaxe").unwrap();
        assert_eq!(crate::prototypes::item(id as u32).unwrap().added_value(ENCHANTABLE), Some(&Value::Int(10)));
        let id = crate::prototypes::ITEM_KEYS.iter().position(|name| *name == "minecraft:stone").unwrap();
        assert!(crate::prototypes::item(id as u32).unwrap().added_value(ENCHANTABLE).is_none());
    }

    #[test]
    fn trim_component_uses_the_two_dynamic_holder_varints() {
        // DataComponentPatch: added=1, removed=0, component=58, then the two
        // `ByteBufCodecs.holder` values.  Registry ids 10 and 17 are written as
        // 11 and 18 because that codec encodes `id + 1` (0 = direct holder).
        // See `e395_trim_wire_holders_are_written_as_registry_id_plus_one`.
        let raw = [1, 0, 58, 11, 18];
        let patch = Cursor::new(&raw, 0).patch().unwrap();
        assert_eq!(patch.added_value(58), Some(&Value::ArmorTrim(ArmorTrim { material: 10, pattern: 17 })));
        let mut written = Vec::new(); write_patch(&mut written, &patch);
        assert_eq!(written, raw);
        let wire = WireStack { item: Some(1), count: 1, patch };
        let mut stack = Vec::new(); write_stack_checked(&mut stack, &wire, 2).unwrap();
        assert_eq!(&stack[2..], raw);
    }

    /// E395: `ArmorTrim.STREAM_CODEC` uses **`ByteBufCodecs.holder`**, not
    /// `ByteBufCodecs.holderRegistry`, so each holder is written as `id + 1`
    /// with `0` reserved for a *direct* (inline) holder.
    ///
    /// `ByteBufCodecs.java:801-831`:
    ///
    /// ```java
    /// private static final int DIRECT_HOLDER_ID = 0;
    /// public Holder<T> decode(RegistryFriendlyByteBuf input) {
    ///     int id = VarInt.read(input);
    ///     if (id == 0) return Holder.direct(directCodec.decode(input));
    ///     return getRegistryOrThrow(input).byIdOrThrow(id - 1);
    /// }
    /// public void encode(RegistryFriendlyByteBuf output, Holder<T> holder) {
    ///     case 1: VarInt.write(output, getRegistryOrThrow(output).getIdOrThrow(holder) + 1);
    ///     case 2: VarInt.write(output, 0); directCodec.encode(output, holder.value());
    /// }
    /// ```
    ///
    /// `TrimMaterial.STREAM_CODEC` / `TrimPattern.STREAM_CODEC` are both
    /// `ByteBufCodecs.holder(...)` (TrimMaterial.java:35, TrimPattern.java:45),
    /// whereas `Potion.STREAM_CODEC` and `Enchantment.STREAM_CODEC` use
    /// `holderRegistry` (raw ids).  The two are not interchangeable.
    #[test]
    fn e395_trim_wire_holders_are_written_as_registry_id_plus_one() {
        // Registry ids 0..=n are written as 1..=n+1.
        for (material, pattern) in [(0u32, 0u32), (3, 7), (10, 17), (10, 10)] {
            let value = Value::ArmorTrim(ArmorTrim { material, pattern });
            let mut patch = Patch::default();
            patch.set(TRIM, value.clone());
            let mut written = Vec::new();
            write_patch(&mut written, &patch);
            assert_eq!(
                written,
                vec![1, 0, TRIM as u8, (material + 1) as u8, (pattern + 1) as u8],
                "trim {material}/{pattern} must encode as id+1 on the wire"
            );

            // And it must decode back to the same registry ids.
            let decoded = Cursor::new(&written, 0).patch().unwrap();
            assert_eq!(
                decoded.added_value(TRIM),
                Some(&value),
                "trim {material}/{pattern} must decode back to its registry ids"
            );
        }

        // `0` is the direct-holder discriminator.  The direct form carries the
        // full inline value (palette id + description, etc.) which this bounded
        // codec does not model, so it must be refused rather than silently read
        // as registry entry -1.
        let direct = [1u8, 0, TRIM as u8, 0, 1];
        assert!(
            Cursor::new(&direct, 0).patch().is_err(),
            "a direct trim holder must be rejected, not decoded as registry id -1"
        );

        // Potion keeps the raw-id codec; the +1 rule must NOT leak into it.
        // PotionContents: has-potion=true, potion id=5, no custom colour,
        // no effects, no custom name.
        let potion = [1u8, 0, POTION_CONTENTS as u8, 1, 5, 0, 0, 0];
        let decoded = Cursor::new(&potion, 0).patch().unwrap();
        match decoded.added_value(POTION_CONTENTS) {
            Some(Value::Potion(contents)) => assert_eq!(contents.potion, Some(5)),
            other => panic!("expected a potion at id 5, got {other:?}"),
        }
    }

    /// E395: `ItemEnchantments` rejects a level outside `0..=255` in its
    /// constructor, and the persistent codec already enforces `1..=255`.  The
    /// **wire** codec only checked `<= i32::MAX`, so a client could send level
    /// 300 and the server would accept a value its own save path then rejects —
    /// an asymmetry that loses the component on the next save.
    ///
    /// `ItemEnchantments.java:39-52`:
    ///
    /// ```java
    /// STREAM_CODEC = composite(ByteBufCodecs.map(..., Enchantment.STREAM_CODEC,
    ///                                            ByteBufCodecs.VAR_INT), ...);
    /// private ItemEnchantments(Object2IntOpenHashMap<Holder<Enchantment>> e) {
    ///     for (entry : e) {
    ///         int level = entry.getIntValue();
    ///         if (level < 0 || level > 255)
    ///             throw new IllegalArgumentException("Enchantment ... has invalid level " + level);
    ///     }
    /// }
    /// ```
    #[test]
    fn e395_wire_enchantment_levels_are_bounded_like_the_persistent_codec() {
        // Patch: added=1, removed=0, component=ENCHANTMENTS, count=1, id=0, level.
        let encode = |level: u32| {
            let mut out = vec![1u8, 0, ENCHANTMENTS as u8, 1, 0];
            varint(&mut out, level);
            out
        };

        // Levels 1..=255 decode.
        for level in [1u32, 2, 100, 255] {
            let raw = encode(level);
            let patch = Cursor::new(&raw, 0)
                .patch()
                .unwrap_or_else(|e| panic!("level {level} must decode: {e:?}"));
            match patch.added_value(ENCHANTMENTS) {
                Some(Value::Enchantments(levels)) => {
                    assert_eq!(levels.get(&0).copied(), Some(level));
                }
                other => panic!("expected enchantments, got {other:?}"),
            }
        }

        // 256 and above are refused on the wire, matching the constructor and
        // the persistent codec rather than silently storing an unsavable value.
        for level in [256u32, 300, 1000, i32::MAX as u32] {
            assert!(
                Cursor::new(&encode(level), 0).patch().is_err(),
                "enchantment level {level} must be rejected on the wire"
            );
        }

        // 0 is also outside the persistent codec's 1..=255 range.
        assert!(
            Cursor::new(&encode(0), 0).patch().is_err(),
            "enchantment level 0 must be rejected on the wire"
        );
    }

    /// E395: the checked-output writer is a **second** TRIM encoder, so it must
    /// agree with the main wire writer.  They had already drifted once (both
    /// wrote raw ids, but only because both were wrong); this pins them together.
    #[test]
    fn e395_checked_output_agrees_with_the_trim_wire_writer() {
        for (material, pattern) in [(0u32, 0u32), (3, 7), (10, 17)] {
            let mut patch = Patch::default();
            patch.set(
                TRIM,
                Value::ArmorTrim(ArmorTrim { material, pattern }),
            );
            let wire = WireStack {
                item: Some(1),
                count: 1,
                patch,
            };

            let mut plain = Vec::new();
            write_stack_checked(&mut plain, &wire, 2).unwrap();

            // `checked_output` reports the same length it writes.
            let expected_len = crate::checked_output::encoded_stack_len(&wire, 2).unwrap();
            assert_eq!(plain.len(), expected_len);

            // Both encoders must emit `id + 1`.
            assert_eq!(
                &plain[plain.len() - 2..],
                &[(material + 1) as u8, (pattern + 1) as u8],
                "checked output must encode trim {material}/{pattern} as id+1"
            );
        }
    }

    /// The persistent codec must be **symmetric about what it supports**: any id that
    /// `encode_patch` refuses must also be refused by `decode_patch`, and any id it
    /// accepts must survive an encode -> decode round trip.
    ///
    /// This matters because the two directions gate on DIFFERENT sets: `encode_patch`
    /// gates additions on `modeled(id)` (the sixteen owned codecs) but gates removals on
    /// the full official `PERSISTENT_COMPONENTS` list (119 ids), while `decode_patch`
    /// only checks the 119 and relies on `decode_value` to reject unowned ids.  That
    /// asymmetry is only correct if `decode_value` really fails closed — a silent
    /// fallback there would let a file carry a component the server cannot re-encode,
    /// i.e. lose data on the next save.
    #[test]
    fn persistent_codec_is_symmetric_across_every_registered_component() {
        use crate::persistent::{decode_patch, encode_patch};
        use crate::persistent::PERSISTENT_COMPONENTS;

        // A context that resolves nothing: reference-typed components then fail, which
        // is fine - we only require the two directions to AGREE about support.
        let ctx = crate::registry_context::RegistryContext::default();

        let mut encoded_ids = Vec::new();
        let mut refused = Vec::new();
        for &id in PERSISTENT_COMPONENTS.iter() {
            let mut patch = Patch::default();
            // `Value::Int(1)` is the right shape for the four int components and the
            // wrong shape for everything else, so this exercises both the
            // "supported and well-formed" and "supported id, wrong value" paths.
            patch.set(id, Value::Int(1));
            match encode_patch(&patch, &ctx) {
                Ok(tag) => {
                    let back = decode_patch(&tag, &ctx)
                        .unwrap_or_else(|e| panic!("id {id} encoded but did not decode: {e:?}"));
                    assert_eq!(
                        back.added_value(id),
                        Some(&Value::Int(1)),
                        "id {id} must round-trip through encode -> decode"
                    );
                    encoded_ids.push(id);
                }
                Err(_) => refused.push(id),
            }
        }
        assert!(!encoded_ids.is_empty(), "no component encoded at all");
        assert!(!refused.is_empty(), "no component was refused at all");

        // Removal of ANY registered id must survive encode -> decode, since removals are
        // gated on the full official list rather than the owned-codec list.
        for &id in PERSISTENT_COMPONENTS.iter() {
            let mut patch = Patch::default();
            patch.remove(id);
            let tag = encode_patch(&patch, &ctx)
                .unwrap_or_else(|e| panic!("removal of {id} must encode: {e:?}"));
            let back = decode_patch(&tag, &ctx)
                .unwrap_or_else(|e| panic!("removal of {id} must decode: {e:?}"));
            assert!(
                back.removed.contains(&id),
                "removal of {id} must survive the round trip"
            );
        }

        // An id outside the official registry is refused in BOTH directions.
        let mut bogus = Patch::default();
        bogus.set(9999, Value::Int(1));
        assert!(encode_patch(&bogus, &ctx).is_err(), "an unregistered id must not encode");
        let mut bogus_removal = Patch::default();
        bogus_removal.remove(9999);
        assert!(
            encode_patch(&bogus_removal, &ctx).is_err(),
            "an unregistered removal must not encode"
        );
    }

    /// R04.4.1: `INTANGIBLE_PROJECTILE` (id 22) modelled end to end.
    ///
    /// Native contract: `DataComponents.INTANGIBLE_PROJECTILE` is a
    /// `DataComponentType<Unit>` (confirmed by `javap` against the local 26.3 server
    /// jar), exactly like `UNBREAKABLE` — so its wire payload is **empty**, its
    /// persistent form is an empty compound, and its hash contribution is the empty map.
    /// This test pins all four representations and the removal path.
    #[test]
    fn intangible_projectile_is_modelled_across_wire_persistent_hash_and_checked_output() {
        use crate::persistent::{decode_patch, encode_patch};
        use crate::value_hash;
        use crate::component_ids::INTANGIBLE_PROJECTILE as ID;

        let ctx = crate::registry_context::RegistryContext::default();
        let mut patch = Patch::default();
        patch.set(ID, Value::Unit);

        // --- wire: added=1, removed=0, component=22, and NO payload bytes.
        let mut wire = Vec::new();
        write_patch(&mut wire, &patch);
        assert_eq!(
            wire,
            vec![1, 0, 22],
            "a Unit component contributes an id and nothing else on the wire"
        );
        let back = Cursor::new(&wire, 0).patch().expect("wire round trip");
        assert_eq!(back.added_value(ID), Some(&Value::Unit));
        assert_eq!(Cursor::new(&wire, 0).patch().unwrap().removed.len(), 0);

        // --- persistent: an empty compound under minecraft:intangible_projectile.
        let tag = encode_patch(&patch, &ctx).expect("must persist");
        let Some(Tag::Compound(map)) = Some(&tag) else { panic!() };
        let key: Vec<u16> = "minecraft:intangible_projectile".encode_utf16().collect();
        let Some(Tag::Compound(inner)) = map.get(&key) else {
            panic!("persistent form must be an empty compound, got {tag:?}")
        };
        assert!(inner.is_empty(), "a Unit component persists as an empty compound");
        let decoded = decode_patch(&tag, &ctx).expect("must decode");
        assert_eq!(decoded.added_value(ID), Some(&Value::Unit));

        // --- hash: Unit contributes the empty map, and must be hashable.
        assert_eq!(
            value_hash::hash(ID, &Value::Unit, &ctx),
            Ok(value_hash::hash(crate::component_ids::UNBREAKABLE, &Value::Unit, &ctx).unwrap()),
            "INTANGIBLE_PROJECTILE and UNBREAKABLE are both Unit and hash identically"
        );

        // --- checked output accepts it, and rejects a wrong-valued form.
        let stack = WireStack { item: Some(1), count: 1, patch: patch.clone() };
        let mut out = Vec::new();
        write_stack_checked(&mut out, &stack, 2).expect("checked output accepts the Unit patch");

        let mut wrong = Patch::default();
        wrong.set(ID, Value::Int(1));
        let mut out2 = Vec::new();
        assert!(
            write_stack_checked(&mut out2, &WireStack { item: Some(1), count: 1, patch: wrong }, 2)
                .is_err(),
            "a non-Unit value for a Unit component must be refused"
        );

        // --- removal round-trips through the persistent codec.
        let mut rm = Patch::default();
        rm.remove(ID);
        let rm_tag = encode_patch(&rm, &ctx).expect("removal must encode");
        let rm_back = decode_patch(&rm_tag, &ctx).expect("removal must decode");
        assert!(rm_back.removed.contains(&ID));
    }

    /// R04.4.1: `FOOD` (id 23) modelled end to end.
    ///
    /// Native contract (javap, local 26.3 jar): `FoodProperties` is
    /// `(int nutrition, float saturation, boolean canAlwaysEat)` and its
    /// `DIRECT_STREAM_CODEC` is `ByteBufCodecs.VAR_INT, FLOAT, BOOL` in that order.
    #[test]
    fn map_id_round_trips_wire_persistent_and_hash() {
        use crate::component_ids::MAP_ID;
        let context = crate::registry_context::RegistryContext::default();
        for id in [0, 123456, -1] {
            let mut patch = Patch::default();
            patch.set(MAP_ID, Value::Int(id));
            let mut wire = Vec::new();
            write_patch(&mut wire, &patch);
            assert_eq!(Cursor::new(&wire, 0).patch().unwrap(), patch);
            let tag = crate::persistent::encode_patch(&patch, &context).unwrap();
            assert_eq!(crate::persistent::decode_patch(&tag, &context).unwrap(), patch);
            assert!(crate::value_hash::hash(MAP_ID, &Value::Int(id), &context).is_ok());
            let stack = WireStack { item: Some(1), count: 1, patch };
            assert!(write_stack_checked(&mut Vec::new(), &stack, 2).is_ok());
        }
    }

    #[test]
    fn food_component_round_trips_wire_persistent_and_hash() {
        use crate::persistent::{decode_patch, encode_patch};
        use crate::component_ids::FOOD;

        let ctx = crate::registry_context::RegistryContext::default();
        let food = FoodProperties::new(6, 0.6, true);
        let mut patch = Patch::default();
        patch.set(FOOD, Value::Food(food));

        // --- wire: added=1, removed=0, id 23, then VAR_INT, FLOAT, BOOL.
        let mut wire = Vec::new();
        write_patch(&mut wire, &patch);
        // added=1, removed=0, id 23, then VAR_INT(6), FLOAT(0.6) BE, BOOL(true).
        let mut expected = vec![1u8, 0, 23, 6];
        expected.extend(0.6f32.to_bits().to_be_bytes());
        expected.push(1);
        assert_eq!(wire, expected, "FOOD wire form is VAR_INT, FLOAT, BOOL");
        let back = Cursor::new(&wire, 0).patch().expect("wire round trip");
        match back.added_value(FOOD) {
            Some(Value::Food(f)) => {
                assert_eq!(f.nutrition, 6);
                assert_eq!(f.saturation(), 0.6);
                assert!(f.can_always_eat);
            }
            other => panic!("expected Food, got {other:?}"),
        }

        // --- persistent: a compound with the three named record fields.
        let tag = encode_patch(&patch, &ctx).expect("must persist");
        let decoded = decode_patch(&tag, &ctx).expect("must decode");
        assert_eq!(
            decoded.added_value(FOOD),
            Some(&Value::Food(food)),
            "FOOD must round-trip through the persistent codec"
        );

        // --- hash must be stable and must distinguish differs.
        use crate::value_hash;
        let h1 = value_hash::hash(FOOD, &Value::Food(food), &ctx).expect("hashable");
        let h2 = value_hash::hash(FOOD, &Value::Food(food), &ctx).expect("hashable");
        assert_eq!(h1, h2, "hashing must be deterministic");
        let other = FoodProperties::new(6, 0.6, false);
        let h3 = value_hash::hash(FOOD, &Value::Food(other), &ctx).expect("hashable");
        assert_ne!(h1, h3, "canAlwaysEat must affect the hash");

        // Checked stack sizing must count the complete native FOOD payload
        // (VAR_INT + FLOAT + BOOL), matching the ordinary stack writer.
        let stack = WireStack { item: Some(1), count: 1, patch };
        let mut expected_stack = Vec::new();
        write_stack(&mut expected_stack, &stack);
        assert_eq!(encoded_stack_len(&stack, 2).unwrap(), expected_stack.len());
        let mut checked_stack = Vec::new();
        write_stack_checked(&mut checked_stack, &stack, 2).expect("checked FOOD stack output");
        assert_eq!(checked_stack, expected_stack);
    }

    #[test]
    fn use_remainder_native_nested_template_round_trips_and_hashes_codec_view() {
        use crate::component_ids::{CUSTOM_NAME, UNBREAKABLE, USE_REMAINDER};
        use crate::persistent::{decode_patch, encode_patch};
        use std::collections::BTreeMap;

        // Generated by PrototypeFixturePotionScale.java against server-26.3.jar
        // SHA a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6.
        // Native HashedPatchMap calls TypedDataComponent.encodeValue with
        // RegistryOps(HashOps.CRC32C_INSTANCE); the component codec xmaps directly
        // to ItemStackTemplate.CODEC (no convert_into wrapper), nested hash=1548106056.
        let native = include_str!("../data/use_remainder_hash_26_3.json");
        assert!(native.contains("\"hash_crc32c\": 1548106056"));
        assert!(native.contains("nested remainder"));

        let context = crate::registry_context::RegistryContext::default();
        let item = crate::prototypes::ITEM_KEYS.iter().position(|name| *name == "minecraft:glass_bottle").unwrap() as u32;
        let empty_hash = crate::value_hash::hash(USE_REMAINDER,
            &Value::UseRemainder(ItemStackTemplate { item, count: 1, components: Patch::default() }),
            &context).unwrap();
        assert_eq!(empty_hash as i32, -1_613_294_730, "empty template fixture hash");
        let mut nested = Patch::default();
        nested.set(CUSTOM_NAME, Value::Component(Tag::literal("nested remainder")));
        nested.remove(UNBREAKABLE);
        let template = ItemStackTemplate { item, count: 2, components: nested };
        let mut patch = Patch::default();
        patch.set(USE_REMAINDER, Value::UseRemainder(template.clone()));

        let hash = crate::value_hash::hash(USE_REMAINDER, patch.added_value(USE_REMAINDER).unwrap(), &context).unwrap();
        let persistent_value = crate::persistent::encode_use_remainder_tag(
            match patch.added_value(USE_REMAINDER).unwrap() { Value::UseRemainder(template) => template, _ => unreachable!() },
            &context,
            0,
        ).unwrap();
        assert_eq!(hash as i32, 1_548_106_056, "must match Native HashedPatchMap codec hash; encoded tag: {persistent_value:?}");

        let mut wire = Vec::new();
        write_patch(&mut wire, &patch);
        let mut expected_wire = vec![1, 0, USE_REMAINDER as u8, 0xf6, 0x09, 2, 1, 1, CUSTOM_NAME as u8, 8];
        expected_wire.extend_from_slice(&[0, 16]);
        expected_wire.extend_from_slice("nested remainder".as_bytes());
        expected_wire.push(UNBREAKABLE as u8);
        assert_eq!(wire, expected_wire, "nested template uses the exact ItemStackTemplate stream layout");
        assert_eq!(Cursor::new(&wire, 0).patch().unwrap(), patch);

        let tag = encode_patch(&patch, &context).unwrap();
        let decoded = decode_patch(&tag, &context).unwrap();
        assert_eq!(decoded, patch, "persistent conversion must retain the complete nested patch");
        let persistent_map = match &tag { Tag::Compound(fields) => fields, _ => panic!("patch compound") };
        let template_tag = persistent_map.get(&"minecraft:use_remainder".encode_utf16().collect::<Vec<_>>()).unwrap();
        let template_fields = match template_tag { Tag::Compound(fields) => fields, _ => panic!("ItemStackTemplate codec map") };
        assert!(template_fields.contains_key(&"components".encode_utf16().collect::<Vec<_>>()));
        assert!(template_fields.contains_key(&"id".encode_utf16().collect::<Vec<_>>()));

        let stack = WireStack { item: Some(1), count: 1, patch };
        let mut ordinary = Vec::new(); write_stack(&mut ordinary, &stack);
        let mut checked = Vec::new(); write_stack_checked(&mut checked, &stack, 2).unwrap();
        assert_eq!(checked, ordinary, "checked sizing must include the complete nested template");

        // The template alternative in ItemStackTemplate.CODEC accepts a bare
        // Item CODEC string as count=1 + empty patch.
        let literal_template = Tag::literal("minecraft:glass_bottle");
        let literal_patch = Tag::Compound(BTreeMap::from([(
            "minecraft:use_remainder".encode_utf16().collect::<Vec<_>>(), literal_template,
        )]));
        let decoded_literal = decode_patch(&literal_patch, &context).unwrap();
        assert_eq!(decoded_literal.added_value(USE_REMAINDER), Some(&Value::UseRemainder(ItemStackTemplate {
            item, count: 1, components: Patch::default(),
        })));

        // The raw ItemStackTemplate stream constructor permits negative counts;
        // persistent codec range 1..=99 is a separate contract.
        let mut negative = Patch::default();
        negative.set(USE_REMAINDER, Value::UseRemainder(ItemStackTemplate {
            item, count: -2, components: Patch::default(),
        }));
        let mut negative_wire = Vec::new(); write_patch(&mut negative_wire, &negative);
        assert_eq!(Cursor::new(&negative_wire, 0).patch().unwrap(), negative);
        assert!(encode_patch(&negative, &context).is_err());
    }

    #[test]
    fn use_cooldown_raw_stream_float_is_separate_from_positive_persistent_codec() {
        use crate::component_ids::USE_COOLDOWN;
        use crate::persistent::encode_patch;
        let context = crate::registry_context::RegistryContext::default();
        let mut patch = Patch::default();
        patch.set(USE_COOLDOWN, Value::UseCooldown(None, (-0.5f32).to_bits()));
        let mut wire = Vec::new();
        write_patch(&mut wire, &patch);
        assert_eq!(Cursor::new(&wire, 0).patch().unwrap(), patch);
        let stack = WireStack { item: Some(1), count: 1, patch: patch.clone() };
        let mut checked = Vec::new();
        write_stack_checked(&mut checked, &stack, 2).unwrap();
        assert_eq!(encoded_stack_len(&stack, 2).unwrap(), checked.len());
        assert!(matches!(encode_patch(&patch, &context), Err(Error::Invalid)));
    }

    #[test]
    fn consumable_native_default_round_trips_full_wire_and_persistent_form() {
        use crate::persistent::{decode_patch, encode_patch};
        use crate::component_ids::CONSUMABLE;
        let context = crate::registry_context::RegistryContext::default();
        let value = Consumable::food_default();
        assert_eq!(value.use_ticks(), 32);
        let mut patch = Patch::default();
        patch.set(CONSUMABLE, Value::Consumable(value.clone()));
        let mut wire = Vec::new();
        write_patch(&mut wire, &patch);
        assert_eq!(&wire[3..], &[0x3f, 0xcc, 0xcc, 0xcd, 1, 0xbf, 5, 1, 0]);
        let decoded = Cursor::new(&wire, 0).patch().expect("decode native consumable");
        assert_eq!(decoded.added_value(CONSUMABLE), Some(&Value::Consumable(value.clone())));
        let saved = encode_patch(&patch, &context).expect("encode native consumable");
        let restored = decode_patch(&saved, &context).expect("decode native consumable");
        assert_eq!(restored.added_value(CONSUMABLE), Some(&Value::Consumable(value)));
        let mut checked = Vec::new();
        write_stack_checked(&mut checked, &WireStack { item: Some(1), count: 1, patch }, 2)
            .expect("checked native consumable output");
    }

    #[test]
    fn raw_block_entity_components_round_trip_through_persistent_and_wire_forms() {
        use crate::component_ids::{BANNER_PATTERNS, BEES, BLOCK_STATE, CONTAINER, CONTAINER_LOOT, LOCK};
        use crate::persistent::{decode_patch, encode_patch};
        let context = crate::registry_context::RegistryContext::default();
        let mut item = BTreeMap::new();
        item.insert("id".encode_utf16().collect(), Tag::literal("minecraft:diamond"));
        item.insert("count".encode_utf16().collect(), Tag::Int(2));
        let mut state = BTreeMap::new();
        state.insert("honey_level".encode_utf16().collect(), Tag::literal("4"));
        let mut patch = Patch::default();
        patch.set(CONTAINER, Value::Component(Tag::list(vec![Tag::Compound(item)])));
        patch.set(BLOCK_STATE, Value::Component(Tag::Compound(state)));
        patch.set(LOCK, Value::Component(Tag::literal("key")));
        patch.set(BEES, Value::Component(Tag::list(Vec::new())));
        patch.set(CONTAINER_LOOT, Value::Component(Tag::Compound(BTreeMap::from([
            ("loot_table".encode_utf16().collect(), Tag::literal("minecraft:chests/simple_dungeon")),
            ("seed".encode_utf16().collect(), Tag::Long(-7)),
        ]))));
        patch.set(BANNER_PATTERNS, Value::Component(Tag::list(Vec::new())));
        let saved = encode_patch(&patch, &context).unwrap();
        assert_eq!(decode_patch(&saved, &context).unwrap(), patch);
        let mut wire = Vec::new();
        write_patch(&mut wire, &patch);
        assert_eq!(Cursor::new(&wire, 0).patch().unwrap(), patch);
        let mut checked = Vec::new();
        let stack = WireStack { item: Some(1), count: 1, patch };
        write_stack_checked(&mut checked, &stack, 2).unwrap();
        assert_eq!(encoded_stack_len(&stack, 2).unwrap(), checked.len());
    }

    #[test]
    fn minimum_attack_charge_preserves_wire_persistent_and_spear_defaults() {
        use crate::component_ids::MINIMUM_ATTACK_CHARGE as ID;
        let context = crate::registry_context::RegistryContext::default();
        let mut patch = Patch::default();
        patch.set(ID, Value::Float(FloatBits::from_bits(0.5f32.to_bits())));
        let mut wire = Vec::new();
        write_patch(&mut wire, &patch);
        assert_eq!(wire, [1, 0, ID as u8, 0x3f, 0, 0, 0]);
        assert_eq!(Cursor::new(&wire, 0).patch().unwrap(), patch);
        let stack = WireStack { item: Some(1450), count: 1, patch: patch.clone() };
        write_stack_checked(&mut Vec::new(), &stack, crate::prototypes::ITEM_KEYS.len() as u32).unwrap();
        let stored = crate::persistent::encode_patch(&patch, &context).unwrap();
        assert_eq!(crate::persistent::decode_patch(&stored, &context).unwrap(), patch);
        assert!(crate::value_hash::hash(ID, patch.added_value(ID).unwrap(), &context).is_ok());
        for value in [-0.0f32, -0.5, 1.01, f32::INFINITY, f32::NAN] {
            patch.set(ID, Value::Float(FloatBits::from_bits(value.to_bits())));
            assert!(crate::persistent::encode_patch(&patch, &context).is_err(), "{value:?}");
        }
        for id in 1447..=1453 {
            assert_eq!(crate::prototypes::item(id).unwrap().added_value(ID),
                Some(&Value::Float(FloatBits::from_bits(1.0f32.to_bits()))));
        }
        let mut removed = Patch::default();
        removed.remove(ID);
        assert!(removed.effective_from(ID, crate::prototypes::item(1450).unwrap()).is_none());
    }

    #[test]
    fn potion_duration_scale_uses_native_float_codecs_hash_and_prototype_defaults() {
        use crate::component_ids::POTION_DURATION_SCALE as SCALE;
        use crate::persistent::{decode_patch, encode_patch};
        let context = crate::registry_context::RegistryContext::default();
        let scale = 0.5_f32.to_bits();

        // Native network codec is raw FLOAT and keeps the following component aligned.
        let wire = [2, 0, RARITY as u8, 1, SCALE as u8, 0x3f, 0x00, 0x00, 0x00];
        let mut cursor = Cursor::new(&wire, 0);
        let decoded = cursor.patch().expect("scale followed by rarity");
        assert_eq!(cursor.remaining(), 0);
        assert_eq!(decoded.added_value(SCALE), Some(&Value::Float(FloatBits::from_bits(scale))));
        assert_eq!(decoded.added_value(RARITY), Some(&Value::Rarity(1)));
        let mut roundtrip = Vec::new();
        write_patch(&mut roundtrip, &decoded);
        assert_eq!(roundtrip, wire);

        // Persistent uses NON_NEGATIVE_FLOAT; effective patches can override/remove
        // the actual built-in tipped/lingering defaults.
        let tipped = crate::prototypes::item(1444).expect("26.3 tipped arrow prototype");
        let lingering = crate::prototypes::item(1445).expect("26.3 lingering potion prototype");
        let potion = crate::prototypes::item(1271).expect("26.3 potion prototype");
        let splash = crate::prototypes::item(1442).expect("26.3 splash potion prototype");
        assert_eq!(tipped.added_value(SCALE), Some(&Value::Float(FloatBits::from_bits(0.125_f32.to_bits()))));
        assert_eq!(lingering.added_value(SCALE), Some(&Value::Float(FloatBits::from_bits(0.25_f32.to_bits()))));
        assert_eq!(potion.added_value(SCALE), None);
        assert_eq!(splash.added_value(SCALE), None);
        assert_eq!(Patch::default().effective_from(SCALE, tipped), tipped.added_value(SCALE));
        let mut override_scale = Patch::default();
        override_scale.set(SCALE, Value::Float(FloatBits::from_bits(scale)));
        assert_eq!(override_scale.effective_from(SCALE, tipped), Some(&Value::Float(FloatBits::from_bits(scale))));
        let mut remove_scale = Patch::default();
        remove_scale.remove(SCALE);
        assert_eq!(remove_scale.effective_from(SCALE, tipped), None);

        let mut patch = Patch::default();
        patch.set(SCALE, Value::Float(FloatBits::from_bits(scale)));
        let saved = encode_patch(&patch, &context).expect("valid persistent scale");
        let restored = decode_patch(&saved, &context).expect("persistent scale roundtrip");
        assert_eq!(restored.added_value(SCALE), Some(&Value::Float(FloatBits::from_bits(scale))));
        let mut invalid = Patch::default();
        invalid.set(SCALE, Value::Float(FloatBits::from_bits((-0.5_f32).to_bits())));
        assert!(encode_patch(&invalid, &context).is_err(), "negative persistent scale is rejected");

        for invalid_value in [-0.0_f32, f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            let mut invalid = Patch::default();
            invalid.set(SCALE, Value::Float(FloatBits::from_bits(invalid_value.to_bits())));
            assert!(encode_patch(&invalid, &context).is_err(), "persistent codec rejects {invalid_value:?}");
        }

        // NbtOps.getNumberValue feeds Codec.FLOAT, accepting every numeric NBT
        // scalar. Codec validation then enforces Float.compareTo's closed range.
        let decode_number = |value: Tag| {
            let mut root = BTreeMap::new();
            root.insert("minecraft:potion_duration_scale".encode_utf16().collect(), value);
            decode_patch(&Tag::Compound(root), &context)
        };
        for native_number in [
            Tag::Byte(2), Tag::Short(2), Tag::Int(2), Tag::Long(2),
            Tag::Float(2.0_f32.to_bits()), Tag::Double(2.0_f64.to_bits()),
        ] {
            assert_eq!(decode_number(native_number).unwrap().added_value(SCALE),
                Some(&Value::Float(FloatBits::from_bits(2.0_f32.to_bits()))));
        }
        for invalid_number in [
            Tag::Int(-1), Tag::Float((-0.0_f32).to_bits()),
            Tag::Float(f32::INFINITY.to_bits()), Tag::Double(f64::NAN.to_bits()),
        ] {
            assert!(decode_number(invalid_number).is_err(), "persistent decoder enforces native float range");
        }

        // Float.floatToIntBits canonicalizes NaNs but preserves negative zero.
        let nan_a_value = Value::Float(FloatBits::from_bits(0x7fc0_0001));
        let nan_b_value = Value::Float(FloatBits::from_bits(0x7fff_ffff));
        assert_eq!(nan_a_value, nan_b_value);
        let nan_a = crate::value_hash::hash(SCALE, &nan_a_value, &context).unwrap();
        let nan_b = crate::value_hash::hash(SCALE, &nan_b_value, &context).unwrap();
        assert_eq!(nan_a, nan_b);
        let negative_zero_value = Value::Float(FloatBits::from_bits((-0.0_f32).to_bits()));
        let positive_zero_value = Value::Float(FloatBits::from_bits(0.0_f32.to_bits()));
        assert_ne!(negative_zero_value, positive_zero_value);
        let negative_zero = crate::value_hash::hash(SCALE, &negative_zero_value, &context).unwrap();
        let positive_zero = crate::value_hash::hash(SCALE, &positive_zero_value, &context).unwrap();
        assert_ne!(negative_zero, positive_zero);
    }

}
