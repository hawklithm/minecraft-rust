//! Native Java 26.3 `Consumable` value and bounded `STREAM_CODEC` helpers.
use crate::{identifier, value_hash::{ReferenceRegistry, RegistryNames}, persistent::RegistryIds, EffectDetails, Error, Tag, MAX_NBT_DEPTH, MAX_WIRE_BYTES};
use std::collections::BTreeMap;

pub(crate) const MAX_CONSUME_EFFECTS: usize = 256;
pub(crate) const DEFAULT_CONSUME_SECONDS_BITS: u32 = 1.6f32.to_bits();
pub(crate) const DEFAULT_CONSUME_SOUND_ID: u32 = 702; // minecraft:entity.generic.eat in the pinned 26.3 registry.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundEventData {
    pub location: String,
    pub fixed_range_bits: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundEventHolder {
    Reference(u32),
    Direct(SoundEventData),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MobEffectHolderSet {
    Tag(String),
    Direct(Vec<u32>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsumeEffectInstance {
    pub effect: u32,
    pub details: EffectDetails,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsumeEffect {
    ApplyEffects { effects: Vec<ConsumeEffectInstance>, probability_bits: u32 },
    ClearAllEffects,
    RemoveEffects(MobEffectHolderSet),
    PlaySound(SoundEventHolder),
    TeleportRandomly { diameter_bits: u32, directional_particles: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeConsumable {
    pub consume_seconds_bits: u32,
    /// `ItemUseAnimation` registry-free id (26.3 ids 0 through 11).
    pub animation: u32,
    pub sound: SoundEventHolder,
    pub has_consume_particles: bool,
    pub on_consume_effects: Vec<ConsumeEffect>,
}

impl NativeConsumable {
    pub fn food_default() -> Self {
        Self {
            consume_seconds_bits: DEFAULT_CONSUME_SECONDS_BITS,
            animation: 1,
            sound: SoundEventHolder::Reference(DEFAULT_CONSUME_SOUND_ID),
            has_consume_particles: true,
            on_consume_effects: Vec::new(),
        }
    }

    pub fn use_ticks(&self) -> i32 {
        // 26.3 Consumable.consumeTicks multiplies as f32 and uses JVM f2i truncation.
        (f32::from_bits(self.consume_seconds_bits) * 20.0) as i32
    }

    pub fn consume_seconds(&self) -> f32 { f32::from_bits(self.consume_seconds_bits) }

    pub(crate) fn encode_wire_checked(&self) -> Result<Vec<u8>, Error> {
        if self.animation > 11 || self.on_consume_effects.len() > MAX_CONSUME_EFFECTS {
            return Err(Error::Invalid);
        }
        validate_sound_wire(&self.sound)?;
        for effect in &self.on_consume_effects { validate_effect_wire(effect)?; }
        let mut out = Vec::new();
        self.write_wire(&mut out);
        if out.len() > MAX_WIRE_BYTES { return Err(Error::Limit); }
        Ok(out)
    }

    pub(crate) fn decode_wire_prefix(bytes: &[u8]) -> Result<(Self, usize), Error> {
        let mut input = Reader { bytes, pos: 0 };
        let consume_seconds_bits = input.f32()?.to_bits();
        let animation = input.varint()?;
        if animation > 11 {
            return Err(Error::Invalid);
        }
        let sound = input.sound_holder()?;
        let has_consume_particles = input.boolean()?;
        let effect_count = input.count(MAX_CONSUME_EFFECTS, 1)?;
        let mut on_consume_effects = Vec::with_capacity(effect_count);
        for _ in 0..effect_count {
            on_consume_effects.push(input.consume_effect()?);
            if input.pos > MAX_WIRE_BYTES {
                return Err(Error::Limit);
            }
        }
        if input.pos > MAX_WIRE_BYTES { return Err(Error::Limit); }
        Ok((Self { consume_seconds_bits, animation, sound, has_consume_particles, on_consume_effects }, input.pos))
    }

    pub(crate) fn write_wire(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.consume_seconds_bits.to_be_bytes());
        write_varint(out, self.animation);
        write_sound_holder(out, &self.sound);
        out.push(self.has_consume_particles as u8);
        write_varint(out, self.on_consume_effects.len() as u32);
        for effect in &self.on_consume_effects {
            write_consume_effect(out, effect);
        }
    }

    pub(crate) fn encode_persistent(&self, context: &impl RegistryNames) -> Result<Tag, Error> {
        if self.on_consume_effects.len() > MAX_CONSUME_EFFECTS {
            return Err(Error::Limit);
        }
        if self.animation > 11 {
            return Err(Error::Invalid);
        }
        let seconds = f32::from_bits(self.consume_seconds_bits);
        if !seconds.is_finite() || seconds < 0.0 {
            return Err(Error::Invalid);
        }
        validate_sound_holder(&self.sound, context)?;
        let mut fields = BTreeMap::new();
        if self.consume_seconds_bits != DEFAULT_CONSUME_SECONDS_BITS {
            put(&mut fields, "consume_seconds", Tag::Float(self.consume_seconds_bits));
        }
        if self.animation != 1 {
            put(&mut fields, "animation", Tag::literal(animation_name(self.animation).ok_or(Error::Invalid)?));
        }
        if self.sound != SoundEventHolder::Reference(DEFAULT_CONSUME_SOUND_ID) {
            put(&mut fields, "sound", sound_to_tag(&self.sound, context)?);
        }
        if !self.has_consume_particles {
            put(&mut fields, "has_consume_particles", Tag::Byte(0));
        }
        if !self.on_consume_effects.is_empty() {
            let effects = self.on_consume_effects.iter().map(|v| effect_to_tag(v, context)).collect::<Result<Vec<_>, _>>()?;
            put(&mut fields, "on_consume_effects", Tag::list(effects));
        }
        Ok(Tag::Compound(fields))
    }

    pub(crate) fn decode_persistent(tag: &Tag, context: &impl RegistryIds) -> Result<Self, Error> {
        let fields = compound(tag)?;
        reject_unknown(fields, &["consume_seconds", "animation", "sound", "has_consume_particles", "on_consume_effects"])?;
        let consume_seconds_bits = match get(fields, "consume_seconds") {
            Some(value) => {
                let bits = float_bits(value)?;
                let number = f32::from_bits(bits);
                if !number.is_finite() || number < 0.0 { return Err(Error::Invalid); }
                bits
            }
            None => DEFAULT_CONSUME_SECONDS_BITS,
        };
        let animation = match get(fields, "animation") {
            Some(value) => animation_id(&string(value)?)?,
            None => 1,
        };
        let sound = match get(fields, "sound") {
            Some(value) => sound_from_tag(value, context)?,
            None => SoundEventHolder::Reference(DEFAULT_CONSUME_SOUND_ID),
        };
        let has_consume_particles = match get(fields, "has_consume_particles") {
            Some(Tag::Byte(value)) => *value != 0,
            _ if get(fields, "has_consume_particles").is_none() => true,
            _ => return Err(Error::Invalid),
        };
        let on_consume_effects = match get(fields, "on_consume_effects") {
            Some(Tag::List(_, values)) => {
                if values.len() > MAX_CONSUME_EFFECTS { return Err(Error::Limit); }
                values.iter().map(|v| effect_from_tag(v, context)).collect::<Result<Vec<_>, _>>()?
            }
            Some(_) => return Err(Error::Invalid),
            None => Vec::new(),
        };
        let value = Self { consume_seconds_bits, animation, sound, has_consume_particles, on_consume_effects };
        // Decode and encode must agree on canonical defaults and typed references.
        value.encode_persistent(context)?;
        Ok(value)
    }
}

fn validate_sound_wire(sound: &SoundEventHolder) -> Result<(), Error> {
    match sound {
        SoundEventHolder::Reference(id) if *id <= i32::MAX as u32 => Ok(()),
        SoundEventHolder::Reference(_) => Err(Error::Invalid),
        SoundEventHolder::Direct(sound) => {
            let name = identifier::canonical(&sound.location)?;
            if name.encode_utf16().count() > 32767 { return Err(Error::Limit); }
            Ok(())
        }
    }
}

fn validate_details_wire(details: &EffectDetails, depth: usize) -> Result<(), Error> {
    if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
    if !(0..=255).contains(&details.amplifier) { return Err(Error::Invalid); }
    if let Some(hidden) = &details.hidden { validate_details_wire(hidden, depth + 1)?; }
    Ok(())
}

fn validate_effect_wire(effect: &ConsumeEffect) -> Result<(), Error> {
    match effect {
        ConsumeEffect::ApplyEffects { effects, .. } => {
            if effects.len() > MAX_CONSUME_EFFECTS { return Err(Error::Limit); }
            for value in effects {
                if value.effect > i32::MAX as u32 { return Err(Error::Invalid); }
                validate_details_wire(&value.details, 0)?;
            }
        }
        ConsumeEffect::RemoveEffects(MobEffectHolderSet::Tag(tag)) => {
            let name = identifier::canonical(tag)?;
            if name.encode_utf16().count() > 32767 { return Err(Error::Limit); }
        }
        ConsumeEffect::RemoveEffects(MobEffectHolderSet::Direct(ids)) => {
            if ids.len() > MAX_CONSUME_EFFECTS { return Err(Error::Limit); }
            if ids.iter().any(|id| *id > i32::MAX as u32) { return Err(Error::Invalid); }
        }
        ConsumeEffect::ClearAllEffects | ConsumeEffect::TeleportRandomly { .. } => {}
        ConsumeEffect::PlaySound(sound) => validate_sound_wire(sound)?,
    }
    Ok(())
}

fn key(name: &str) -> Vec<u16> { name.encode_utf16().collect() }
fn put(map: &mut BTreeMap<Vec<u16>, Tag>, name: &str, value: Tag) { map.insert(key(name), value); }
fn get<'a>(map: &'a BTreeMap<Vec<u16>, Tag>, name: &str) -> Option<&'a Tag> { map.get(&key(name)) }
fn compound(tag: &Tag) -> Result<&BTreeMap<Vec<u16>, Tag>, Error> {
    if let Tag::Compound(fields) = tag { Ok(fields) } else { Err(Error::Invalid) }
}
fn reject_unknown(fields: &BTreeMap<Vec<u16>, Tag>, allowed: &[&str]) -> Result<(), Error> {
    for key in fields.keys() {
        let name = String::from_utf16(key).map_err(|_| Error::Invalid)?;
        if !allowed.contains(&name.as_str()) { return Err(Error::Invalid); }
    }
    Ok(())
}
fn string(tag: &Tag) -> Result<String, Error> {
    match tag {
        Tag::String(units) if units.len() <= 32767 => String::from_utf16(units).map_err(|_| Error::Invalid),
        Tag::String(_) => Err(Error::Limit),
        _ => Err(Error::Invalid),
    }
}
fn float_bits(tag: &Tag) -> Result<u32, Error> {
    Ok(match tag {
        Tag::Byte(v) => (*v as f32).to_bits(),
        Tag::Short(v) => (*v as f32).to_bits(),
        Tag::Int(v) => (*v as f32).to_bits(),
        Tag::Long(v) => (*v as f32).to_bits(),
        Tag::Float(v) => *v,
        Tag::Double(v) => (f64::from_bits(*v) as f32).to_bits(),
        _ => return Err(Error::Invalid),
    })
}
fn animation_name(id: u32) -> Option<&'static str> {
    ["none", "eat", "drink", "block", "bow", "trident", "crossbow", "spyglass", "toot_horn", "brush", "bundle", "spear"].get(id as usize).copied()
}
fn animation_id(name: &str) -> Result<u32, Error> {
    ["none", "eat", "drink", "block", "bow", "trident", "crossbow", "spyglass", "toot_horn", "brush", "bundle", "spear"]
        .iter().position(|v| *v == name).map(|v| v as u32).ok_or(Error::Invalid)
}
fn reference_name(context: &impl RegistryNames, registry: ReferenceRegistry, id: u32) -> Result<String, Error> {
    let name = context.name(registry, id).ok_or(Error::UnknownReference(registry_key(registry), id))?;
    identifier::canonical(name)
}
fn resolve(context: &impl RegistryIds, registry: ReferenceRegistry, tag: &Tag) -> Result<u32, Error> {
    let name = identifier::canonical(&string(tag)?)?;
    context.id(registry, &name).ok_or(Error::Invalid)
}
fn registry_key(registry: ReferenceRegistry) -> &'static str {
    match registry {
        ReferenceRegistry::Enchantment => "minecraft:enchantment",
        ReferenceRegistry::Potion => "minecraft:potion",
        ReferenceRegistry::MobEffect => "minecraft:mob_effect",
        ReferenceRegistry::TrimMaterial => "minecraft:trim_material",
        ReferenceRegistry::TrimPattern => "minecraft:trim_pattern",
        ReferenceRegistry::SoundEvent => "minecraft:sound_event",
        ReferenceRegistry::ConsumeEffectType => "minecraft:consume_effect_type",
    }
}
fn validate_sound_holder(value: &SoundEventHolder, context: &impl RegistryNames) -> Result<(), Error> {
    match value {
        SoundEventHolder::Reference(id) => { reference_name(context, ReferenceRegistry::SoundEvent, *id)?; }
        SoundEventHolder::Direct(sound) => { identifier::canonical(&sound.location)?; }
    }
    Ok(())
}
fn sound_to_tag(value: &SoundEventHolder, context: &impl RegistryNames) -> Result<Tag, Error> {
    match value {
        SoundEventHolder::Reference(id) => Ok(Tag::literal(&reference_name(context, ReferenceRegistry::SoundEvent, *id)?)),
        SoundEventHolder::Direct(sound) => {
            identifier::canonical(&sound.location)?;
            let mut fields = BTreeMap::new();
            put(&mut fields, "sound_id", Tag::literal(&sound.location));
            if let Some(bits) = sound.fixed_range_bits { put(&mut fields, "range", Tag::Float(bits)); }
            Ok(Tag::Compound(fields))
        }
    }
}

pub(crate) fn sound_holder_to_tag(value: &SoundEventHolder, context: &impl RegistryNames) -> Result<Tag, Error> {
    validate_sound_holder(value, context)?;
    sound_to_tag(value, context)
}
fn sound_from_tag(tag: &Tag, context: &impl RegistryIds) -> Result<SoundEventHolder, Error> {
    match tag {
        Tag::String(_) => Ok(SoundEventHolder::Reference(resolve(context, ReferenceRegistry::SoundEvent, tag)?)),
        Tag::Compound(fields) => {
            reject_unknown(fields, &["sound_id", "range"])?;
            let location = identifier::canonical(&string(get(fields, "sound_id").ok_or(Error::Invalid)?)?)?;
            let fixed_range_bits = get(fields, "range").map(float_bits).transpose()?;
            Ok(SoundEventHolder::Direct(SoundEventData { location, fixed_range_bits }))
        }
        _ => Err(Error::Invalid),
    }
}

pub(crate) fn sound_holder_from_tag(tag: &Tag, context: &impl RegistryIds) -> Result<SoundEventHolder, Error> {
    let value = sound_from_tag(tag, context)?;
    validate_sound_holder(&value, context)?;
    Ok(value)
}

pub(crate) fn encode_sound_holder_wire(value: &SoundEventHolder) -> Result<Vec<u8>, Error> {
    validate_sound_wire(value)?;
    let mut out = Vec::new();
    write_sound_holder(&mut out, value);
    Ok(out)
}

pub(crate) fn decode_sound_holder_wire_prefix(bytes: &[u8]) -> Result<(SoundEventHolder, usize), Error> {
    let mut input = Reader { bytes, pos: 0 };
    let holder = input.sound_holder()?;
    Ok((holder, input.pos))
}
fn effect_type_name(type_id: u32, context: &impl RegistryNames) -> Result<&'static str, Error> {
    let name = match type_id {
        0 => "minecraft:apply_effects",
        1 => "minecraft:remove_effects",
        2 => "minecraft:clear_all_effects",
        3 => "minecraft:teleport_randomly",
        4 => "minecraft:play_sound",
        _ => return Err(Error::Invalid),
    };
    if context.name(ReferenceRegistry::ConsumeEffectType, type_id) != Some(name) {
        return Err(Error::Invalid);
    }
    Ok(name)
}
fn effect_type_id(name: &str, context: &impl RegistryIds) -> Result<u32, Error> {
    let expected = match name {
        "minecraft:apply_effects" => 0,
        "minecraft:remove_effects" => 1,
        "minecraft:clear_all_effects" => 2,
        "minecraft:teleport_randomly" => 3,
        "minecraft:play_sound" => 4,
        _ => return Err(Error::Invalid),
    };
    if context.id(ReferenceRegistry::ConsumeEffectType, name) != Some(expected)
        || context.name(ReferenceRegistry::ConsumeEffectType, expected) != Some(name)
    {
        return Err(Error::Invalid);
    }
    Ok(expected)
}

fn effect_to_tag(value: &ConsumeEffect, context: &impl RegistryNames) -> Result<Tag, Error> {
    let (type_id, body) = match value {
        ConsumeEffect::ApplyEffects { effects, probability_bits } => {
            if effects.len() > MAX_CONSUME_EFFECTS { return Err(Error::Limit); }
            let probability = f32::from_bits(*probability_bits);
            if !probability.is_finite() || !(0.0..=1.0).contains(&probability) { return Err(Error::Invalid); }
            let list = effects.iter().map(|effect| {
                let id = Tag::literal(&reference_name(context, ReferenceRegistry::MobEffect, effect.effect)?);
                let mut item = BTreeMap::new();
                put(&mut item, "id", id);
                encode_effect_details(&mut item, &effect.details, 0)?;
                Ok(Tag::Compound(item))
            }).collect::<Result<Vec<_>, Error>>()?;
            let mut body = BTreeMap::new();
            put(&mut body, "effects", Tag::list(list));
            if *probability_bits != 1.0f32.to_bits() { put(&mut body, "probability", Tag::Float(*probability_bits)); }
            (0, body)
        }
        ConsumeEffect::RemoveEffects(set) => {
            let mut body = BTreeMap::new();
            let tag = match set {
                MobEffectHolderSet::Tag(name) => {
                    let name = identifier::canonical(name)?;
                    Tag::literal(&format!("#{name}"))
                }
                MobEffectHolderSet::Direct(ids) => {
                    if ids.len() > MAX_CONSUME_EFFECTS { return Err(Error::Limit); }
                    Tag::list(ids.iter().map(|id| reference_name(context, ReferenceRegistry::MobEffect, *id).map(|name| Tag::literal(&name))).collect::<Result<Vec<_>, _>>()?)
                }
            };
            put(&mut body, "effects", tag);
            (1, body)
        }
        ConsumeEffect::ClearAllEffects => (2, BTreeMap::new()),
        ConsumeEffect::TeleportRandomly { diameter_bits, directional_particles } => {
            let mut body = BTreeMap::new();
            if *diameter_bits != 16.0f32.to_bits() { put(&mut body, "diameter", Tag::Float(*diameter_bits)); }
            if !directional_particles { put(&mut body, "directional_particles", Tag::Byte(0)); }
            (3, body)
        }
        ConsumeEffect::PlaySound(sound) => {
            validate_sound_holder(sound, context)?;
            let mut body = BTreeMap::new();
            put(&mut body, "sound", sound_to_tag(sound, context)?);
            (4, body)
        }
    };
    let mut fields = BTreeMap::new();
    put(&mut fields, "type", Tag::literal(effect_type_name(type_id, context)?));
    fields.extend(body);
    Ok(Tag::Compound(fields))
}

fn effect_from_tag(tag: &Tag, context: &impl RegistryIds) -> Result<ConsumeEffect, Error> {
    let fields = compound(tag)?;
    let type_name = string(get(fields, "type").ok_or(Error::Invalid)?)?;
    let type_id = effect_type_id(&type_name, context)?;
    Ok(match type_id {
        0 => {
            reject_unknown(fields, &["type", "effects", "probability"])?;
            let Some(Tag::List(_, values)) = get(fields, "effects") else { return Err(Error::Invalid) };
            if values.len() > MAX_CONSUME_EFFECTS { return Err(Error::Limit); }
            let effects = values.iter().map(|value| {
                let fields = compound(value)?;
                let id = resolve(context, ReferenceRegistry::MobEffect, get(fields, "id").ok_or(Error::Invalid)?)?;
                let details = decode_effect_details(fields, 0)?;
                Ok(ConsumeEffectInstance { effect: id, details })
            }).collect::<Result<Vec<_>, Error>>()?;
            let probability_bits = get(fields, "probability").map(float_bits).transpose()?.unwrap_or(1.0f32.to_bits());
            let probability = f32::from_bits(probability_bits);
            if !probability.is_finite() || !(0.0..=1.0).contains(&probability) { return Err(Error::Invalid); }
            ConsumeEffect::ApplyEffects { effects, probability_bits }
        }
        1 => {
            reject_unknown(fields, &["type", "effects"])?;
            let value = get(fields, "effects").ok_or(Error::Invalid)?;
            let set = match value {
                Tag::String(units) => {
                    let name = string(&Tag::String(units.clone()))?;
                    let tag = name.strip_prefix('#').ok_or(Error::Invalid)?;
                    MobEffectHolderSet::Tag(identifier::canonical(tag)?)
                }
                Tag::List(_, values) => {
                    if values.len() > MAX_CONSUME_EFFECTS { return Err(Error::Limit); }
                    MobEffectHolderSet::Direct(values.iter().map(|tag| resolve(context, ReferenceRegistry::MobEffect, tag)).collect::<Result<Vec<_>, _>>()?)
                }
                _ => return Err(Error::Invalid),
            };
            ConsumeEffect::RemoveEffects(set)
        }
        2 => {
            reject_unknown(fields, &["type"])?;
            ConsumeEffect::ClearAllEffects
        }
        3 => {
            reject_unknown(fields, &["type", "diameter", "directional_particles"])?;
            ConsumeEffect::TeleportRandomly {
                diameter_bits: get(fields, "diameter").map(float_bits).transpose()?.unwrap_or(16.0f32.to_bits()),
                directional_particles: match get(fields, "directional_particles") {
                    Some(Tag::Byte(value)) => *value != 0,
                    Some(_) => return Err(Error::Invalid),
                    None => true,
                },
            }
        }
        4 => {
            reject_unknown(fields, &["type", "sound"])?;
            ConsumeEffect::PlaySound(sound_from_tag(get(fields, "sound").ok_or(Error::Invalid)?, context)?)
        }
        _ => return Err(Error::Invalid),
    })
}

fn encode_effect_details(fields: &mut BTreeMap<Vec<u16>, Tag>, value: &EffectDetails, depth: usize) -> Result<(), Error> {
    if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
    if !(0..=255).contains(&value.amplifier) { return Err(Error::Invalid); }
    if value.amplifier != 0 { put(fields, "amplifier", Tag::Byte(value.amplifier as u8 as i8)); }
    if value.duration != 0 { put(fields, "duration", Tag::Int(value.duration)); }
    if value.ambient { put(fields, "ambient", Tag::Byte(1)); }
    if !value.particles { put(fields, "show_particles", Tag::Byte(0)); }
    put(fields, "show_icon", Tag::Byte(value.icon as i8));
    if let Some(hidden) = &value.hidden {
        let mut hidden_fields = BTreeMap::new();
        encode_effect_details(&mut hidden_fields, hidden, depth + 1)?;
        put(fields, "hidden_effect", Tag::Compound(hidden_fields));
    }
    Ok(())
}

fn decode_effect_details(fields: &BTreeMap<Vec<u16>, Tag>, depth: usize) -> Result<EffectDetails, Error> {
    if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
    reject_unknown(fields, &["id", "amplifier", "duration", "ambient", "show_particles", "show_icon", "hidden_effect"])?;
    let number = |name: &str, default: i32| -> Result<i32, Error> {
        match get(fields, name) {
            None => Ok(default),
            Some(Tag::Byte(v)) => Ok(*v as i32),
            Some(Tag::Short(v)) => Ok(*v as i32),
            Some(Tag::Int(v)) => Ok(*v),
            Some(Tag::Long(v)) => Ok(*v as i32),
            Some(Tag::Float(v)) => Ok(f32::from_bits(*v) as i32),
            Some(Tag::Double(v)) => Ok(f64::from_bits(*v) as i32),
            _ => Err(Error::Invalid),
        }
    };
    let boolean = |name: &str, default: bool| -> Result<bool, Error> {
        match get(fields, name) {
            None => Ok(default),
            Some(Tag::Byte(v)) => Ok(*v != 0),
            _ => Err(Error::Invalid),
        }
    };
    let amplifier = number("amplifier", 0)?;
    if !(0..=255).contains(&amplifier) { return Err(Error::Invalid); }
    let particles = boolean("show_particles", true)?;
    let hidden = get(fields, "hidden_effect").map(|tag| decode_effect_details(compound(tag)?, depth + 1).map(Box::new)).transpose()?;
    Ok(EffectDetails { amplifier, duration: number("duration", 0)?, ambient: boolean("ambient", false)?, particles, icon: boolean("show_icon", particles)?, hidden })
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(len).ok_or(Error::Limit)?;
        let value = self.bytes.get(self.pos..end).ok_or(Error::Truncated)?;
        self.pos = end;
        Ok(value)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn boolean(&mut self) -> Result<bool, Error> {
        Ok(self.byte()? != 0)
    }

    fn f32(&mut self) -> Result<f32, Error> {
        Ok(f32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn varint(&mut self) -> Result<u32, Error> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = self.byte()?;
            if shift == 28 && byte > 15 {
                return Err(Error::VarInt);
            }
            value |= ((byte & 0x7f) as u32) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Error::VarInt)
    }

    fn count(&mut self, max: usize, min_item_bytes: usize) -> Result<usize, Error> {
        let count = self.varint()? as usize;
        if count > max || count.saturating_mul(min_item_bytes) > self.bytes.len().saturating_sub(self.pos) {
            return Err(Error::Limit);
        }
        Ok(count)
    }

    fn identifier(&mut self) -> Result<String, Error> {
        let len = self.varint()? as usize;
        if len > 32767 * 3 {
            return Err(Error::Limit);
        }
        let text = std::str::from_utf8(self.take(len)?).map_err(|_| Error::Invalid)?;
        if text.encode_utf16().count() > 32767 {
            return Err(Error::Limit);
        }
        identifier::canonical(text)
    }

    fn direct_sound(&mut self) -> Result<SoundEventData, Error> {
        let location = self.identifier()?;
        let fixed_range_bits = if self.boolean()? { Some(self.f32()?.to_bits()) } else { None };
        Ok(SoundEventData { location, fixed_range_bits })
    }

    fn sound_holder(&mut self) -> Result<SoundEventHolder, Error> {
        let holder = self.varint()?;
        if holder == 0 {
            Ok(SoundEventHolder::Direct(self.direct_sound()?))
        } else {
            let id = holder - 1;
            if id > i32::MAX as u32 {
                return Err(Error::Invalid);
            }
            Ok(SoundEventHolder::Reference(id))
        }
    }

    fn effect_details(&mut self, depth: usize) -> Result<EffectDetails, Error> {
        if depth > MAX_NBT_DEPTH {
            return Err(Error::Limit);
        }
        let amplifier = self.varint()? as i32;
        let duration = self.varint()? as i32;
        let ambient = self.boolean()?;
        let particles = self.boolean()?;
        let icon = self.boolean()?;
        let hidden = if self.boolean()? { Some(Box::new(self.effect_details(depth + 1)?)) } else { None };
        Ok(EffectDetails { amplifier, duration, ambient, particles, icon, hidden })
    }

    fn effect_instance(&mut self) -> Result<ConsumeEffectInstance, Error> {
        let effect = self.varint()?; // MobEffect.STREAM_CODEC is holderRegistry: raw id, no +1 marker.
        if effect > i32::MAX as u32 {
            return Err(Error::Invalid);
        }
        Ok(ConsumeEffectInstance { effect, details: self.effect_details(0)? })
    }

    fn consume_effect(&mut self) -> Result<ConsumeEffect, Error> {
        Ok(match self.varint()? {
            0 => {
                let len = self.count(MAX_CONSUME_EFFECTS, 6)?;
                let mut effects = Vec::with_capacity(len);
                for _ in 0..len { effects.push(self.effect_instance()?); }
                ConsumeEffect::ApplyEffects { effects, probability_bits: self.f32()?.to_bits() }
            }
            1 => {
                let encoded_len = self.varint()?;
                let effects = if encoded_len == 0 {
                    MobEffectHolderSet::Tag(self.identifier()?)
                } else {
                    let len = (encoded_len - 1) as usize;
                    if len > MAX_CONSUME_EFFECTS || len > self.bytes.len().saturating_sub(self.pos) {
                        return Err(Error::Limit);
                    }
                    let mut ids = Vec::with_capacity(len);
                    for _ in 0..len {
                        let id = self.varint()?; // holderRegistry, raw id.
                        if id > i32::MAX as u32 { return Err(Error::Invalid); }
                        ids.push(id);
                    }
                    MobEffectHolderSet::Direct(ids)
                };
                ConsumeEffect::RemoveEffects(effects)
            }
            2 => ConsumeEffect::ClearAllEffects,
            3 => ConsumeEffect::TeleportRandomly {
                diameter_bits: self.f32()?.to_bits(),
                directional_particles: self.boolean()?,
            },
            4 => ConsumeEffect::PlaySound(self.sound_holder()?),
            _ => return Err(Error::Invalid),
        })
    }
}

fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 128 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn write_identifier(out: &mut Vec<u8>, value: &str) {
    write_varint(out, value.len() as u32);
    out.extend_from_slice(value.as_bytes());
}

fn write_direct_sound(out: &mut Vec<u8>, value: &SoundEventData) {
    write_identifier(out, &value.location);
    match value.fixed_range_bits {
        Some(bits) => { out.push(1); out.extend_from_slice(&bits.to_be_bytes()); }
        None => out.push(0),
    }
}

fn write_sound_holder(out: &mut Vec<u8>, value: &SoundEventHolder) {
    match value {
        SoundEventHolder::Reference(id) => write_varint(out, id.saturating_add(1)),
        SoundEventHolder::Direct(sound) => { write_varint(out, 0); write_direct_sound(out, sound); }
    }
}

fn write_effect_details(out: &mut Vec<u8>, value: &EffectDetails) {
    write_varint(out, value.amplifier as u32);
    write_varint(out, value.duration as u32);
    out.extend_from_slice(&[value.ambient as u8, value.particles as u8, value.icon as u8, value.hidden.is_some() as u8]);
    if let Some(hidden) = &value.hidden { write_effect_details(out, hidden); }
}

fn write_consume_effect(out: &mut Vec<u8>, value: &ConsumeEffect) {
    match value {
        ConsumeEffect::ApplyEffects { effects, probability_bits } => {
            write_varint(out, 0);
            write_varint(out, effects.len() as u32);
            for effect in effects {
                write_varint(out, effect.effect);
                write_effect_details(out, &effect.details);
            }
            out.extend_from_slice(&probability_bits.to_be_bytes());
        }
        ConsumeEffect::RemoveEffects(MobEffectHolderSet::Tag(tag)) => {
            write_varint(out, 1);
            write_varint(out, 0);
            write_identifier(out, tag);
        }
        ConsumeEffect::RemoveEffects(MobEffectHolderSet::Direct(ids)) => {
            write_varint(out, 1);
            write_varint(out, ids.len() as u32 + 1);
            for id in ids { write_varint(out, *id); }
        }
        ConsumeEffect::ClearAllEffects => write_varint(out, 2),
        ConsumeEffect::TeleportRandomly { diameter_bits, directional_particles } => {
            write_varint(out, 3);
            out.extend_from_slice(&diameter_bits.to_be_bytes());
            out.push(*directional_particles as u8);
        }
        ConsumeEffect::PlaySound(sound) => {
            write_varint(out, 4);
            write_sound_holder(out, sound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_default_stream_matches_26_3_layout_and_preserves_following_bytes() {
        let value = NativeConsumable::food_default();
        let mut wire = Vec::new();
        value.write_wire(&mut wire);
        assert_eq!(wire, [0x3f, 0xcc, 0xcc, 0xcd, 1, 0xbf, 5, 1, 0]);
        wire.extend_from_slice(&[0xaa, 0xbb]);
        let (decoded, used) = NativeConsumable::decode_wire_prefix(&wire).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(&wire[used..], [0xaa, 0xbb]);
    }

    #[test]
    fn stream_round_trips_all_five_effect_types_and_sound_holder_forms() {
        let effect = ConsumeEffectInstance {
            effect: 9,
            details: EffectDetails {
                amplifier: 2, duration: 120, ambient: true, particles: false, icon: true,
                hidden: Some(Box::new(EffectDetails { amplifier: 1, duration: 20, ambient: false, particles: true, icon: false, hidden: None })),
            },
        };
        let value = NativeConsumable {
            consume_seconds_bits: 0.75f32.to_bits(),
            animation: 2,
            sound: SoundEventHolder::Direct(SoundEventData { location: "minecraft:test.consume".into(), fixed_range_bits: Some(12.5f32.to_bits()) }),
            has_consume_particles: false,
            on_consume_effects: vec![
                ConsumeEffect::ApplyEffects { effects: vec![effect], probability_bits: 0.5f32.to_bits() },
                ConsumeEffect::RemoveEffects(MobEffectHolderSet::Direct(vec![0, 9])),
                ConsumeEffect::ClearAllEffects,
                ConsumeEffect::TeleportRandomly { diameter_bits: 24.0f32.to_bits(), directional_particles: false },
                ConsumeEffect::PlaySound(SoundEventHolder::Reference(702)),
                ConsumeEffect::RemoveEffects(MobEffectHolderSet::Tag("minecraft:effect/test".into())),
            ],
        };
        let mut wire = Vec::new();
        value.write_wire(&mut wire);
        let (decoded, used) = NativeConsumable::decode_wire_prefix(&wire).unwrap();
        assert_eq!(used, wire.len());
        assert_eq!(decoded, value);
    }

    #[test]
    fn persistent_effect_dispatch_is_lossless_and_hash_tracks_full_value() {
        let context = crate::registry_context::RegistryContext::default();
        let value = NativeConsumable {
            consume_seconds_bits: 0.75f32.to_bits(),
            animation: 2,
            sound: SoundEventHolder::Reference(DEFAULT_CONSUME_SOUND_ID),
            has_consume_particles: false,
            on_consume_effects: vec![
                ConsumeEffect::ApplyEffects {
                    effects: vec![ConsumeEffectInstance { effect: 9, details: EffectDetails {
                        amplifier: 2, duration: 120, ambient: true, particles: false, icon: true, hidden: None,
                    } }],
                    probability_bits: 0.5f32.to_bits(),
                },
                ConsumeEffect::RemoveEffects(MobEffectHolderSet::Tag("minecraft:effect/test".into())),
                ConsumeEffect::RemoveEffects(MobEffectHolderSet::Direct(vec![0, 9])),
                ConsumeEffect::ClearAllEffects,
                ConsumeEffect::TeleportRandomly { diameter_bits: 24.0f32.to_bits(), directional_particles: false },
                ConsumeEffect::PlaySound(SoundEventHolder::Direct(SoundEventData { location: "minecraft:test.effect".into(), fixed_range_bits: Some(8.0f32.to_bits()) })),
            ],
        };
        let tag = value.encode_persistent(&context).unwrap();
        let restored = NativeConsumable::decode_persistent(&tag, &context).unwrap();
        assert_eq!(restored, value);
        let original_hash = crate::value_hash::hash(crate::component_ids::CONSUMABLE, &crate::Value::Consumable(value.clone()), &context).unwrap();
        let restored_hash = crate::value_hash::hash(crate::component_ids::CONSUMABLE, &crate::Value::Consumable(restored), &context).unwrap();
        assert_eq!(original_hash, restored_hash);
        let mut changed = value;
        changed.sound = SoundEventHolder::Direct(SoundEventData { location: "minecraft:other".into(), fixed_range_bits: None });
        let changed_hash = crate::value_hash::hash(crate::component_ids::CONSUMABLE, &crate::Value::Consumable(changed), &context).unwrap();
        assert_ne!(original_hash, changed_hash);
    }

    #[test]
    fn nested_stream_failures_are_bounded_and_transactional() {
        let value = NativeConsumable::food_default();
        let mut wire = Vec::new();
        value.write_wire(&mut wire);
        for end in 0..wire.len() {
            assert!(NativeConsumable::decode_wire_prefix(&wire[..end]).is_err(), "truncation at {end}");
        }
        let mut too_many = value;
        too_many.on_consume_effects = vec![ConsumeEffect::ClearAllEffects; MAX_CONSUME_EFFECTS + 1];
        let mut wire = Vec::new();
        too_many.write_wire(&mut wire);
        assert_eq!(NativeConsumable::decode_wire_prefix(&wire), Err(Error::Limit));
        let unknown_type = [0x3f, 0xcc, 0xcc, 0xcd, 1, 0xbf, 5, 1, 1, 0x7f];
        assert_eq!(NativeConsumable::decode_wire_prefix(&unknown_type), Err(Error::Invalid));
    }
}
