//! Bounded persistent codecs for the modeled thirteen component types.
//! Registry names belong to the negotiated connection/world, never a global table.
use crate::value_hash::{self, ReferenceRegistry, RegistryNames};
use crate::{component_ids::*, Consumable, EffectDetails, Error, FoodProperties, Patch, PotionContents, Tag, Value};
use std::collections::{BTreeMap, BTreeSet};
mod types {
    include!("persistent_types.rs");
}
pub use types::PERSISTENT_COMPONENTS;
pub trait RegistryIds: RegistryNames {
    fn id(&self, registry: ReferenceRegistry, name: &str) -> Option<u32>;
}
impl RegistryIds for () {
    fn id(&self, _: ReferenceRegistry, _: &str) -> Option<u32> {
        None
    }
}
fn key(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
fn object() -> BTreeMap<Vec<u16>, Tag> {
    BTreeMap::new()
}
fn fields(tag: &Tag) -> Result<&BTreeMap<Vec<u16>, Tag>, Error> {
    if let Tag::Compound(v) = tag {
        Ok(v)
    } else {
        Err(Error::Invalid)
    }
}
fn text(tag: &Tag) -> Result<String, Error> {
    if let Tag::String(v) = tag {
        String::from_utf16(v).map_err(|_| Error::Invalid)
    } else {
        Err(Error::Invalid)
    }
}
fn get<'a>(map: &'a BTreeMap<Vec<u16>, Tag>, name: &str) -> Option<&'a Tag> {
    map.get(&key(name))
}
fn put(map: &mut BTreeMap<Vec<u16>, Tag>, name: &str, value: Tag) {
    map.insert(key(name), value);
}
fn identifier(name: &str) -> Result<String, Error> {
    crate::identifier::canonical(name)
}

fn component(name: &str) -> Result<u32, Error> {
    let name = identifier(name)?;
    let Some(path) = name.strip_prefix("minecraft:") else {
        return Err(Error::Invalid);
    };
    COMPONENT_PATHS
        .iter()
        .position(|p| *p == path)
        .map(|i| i as u32)
        .ok_or(Error::Invalid)
}
fn modeled(id: u32) -> bool {
    matches!(
        id,
        CUSTOM_DATA
            | MAX_STACK_SIZE
            | MAX_DAMAGE
            | DAMAGE
            | UNBREAKABLE
        | INTANGIBLE_PROJECTILE
        | FOOD
        | CONSUMABLE
            | USE_COOLDOWN
            | CUSTOM_NAME
            | ITEM_NAME
            | LORE
            | RARITY
            | ENCHANTMENTS
            | REPAIR_COST
            | STORED_ENCHANTMENTS
            | POTION_CONTENTS
            | DYED_COLOR
            | TRIM
            | FIREWORK_EXPLOSION
    )
}
fn reference(
    context: &impl RegistryNames,
    registry: ReferenceRegistry,
    id: u32,
) -> Result<Tag, Error> {
    let name = context.name(registry, id).ok_or(Error::UnknownReference(
        match registry {
            ReferenceRegistry::Enchantment => "minecraft:enchantment",
            ReferenceRegistry::Potion => "minecraft:potion",
            ReferenceRegistry::MobEffect => "minecraft:mob_effect",
            ReferenceRegistry::TrimMaterial => "minecraft:trim_material",
            ReferenceRegistry::TrimPattern => "minecraft:trim_pattern",
        },
        id,
    ))?;
    Ok(Tag::literal(&identifier(name)?))
}
fn resolve(
    context: &impl RegistryIds,
    registry: ReferenceRegistry,
    tag: &Tag,
) -> Result<u32, Error> {
    let name = identifier(&text(tag)?)?;
    context.id(registry, &name).ok_or(Error::Invalid)
}
// Codec.INT uses Number.intValue: long truncation, floating saturation/NaN=0.
fn number(tag: &Tag) -> Result<i32, Error> {
    match tag {
        Tag::Byte(v) => Ok(*v as i32),
        Tag::Short(v) => Ok(*v as i32),
        Tag::Int(v) => Ok(*v),
        Tag::Long(v) => Ok(*v as i32),
        Tag::Float(v) => Ok(f32::from_bits(*v) as i32),
        Tag::Double(v) => Ok(f64::from_bits(*v) as i32),
        _ => Err(Error::Invalid),
    }
}
fn optional_number(map: &BTreeMap<Vec<u16>, Tag>, name: &str, default: i32) -> Result<i32, Error> {
    get(map, name)
        .map(number)
        .transpose()
        .map(|v| v.unwrap_or(default))
}
fn boolean(map: &BTreeMap<Vec<u16>, Tag>, name: &str, default: bool) -> Result<bool, Error> {
    get(map, name)
        .map(|v| number(v).map(|n| n as i8 != 0))
        .transpose()
        .map(|v| v.unwrap_or(default))
}
fn encode_details(
    details: &EffectDetails,
    context: &impl RegistryNames,
    effect: u32,
) -> Result<Tag, Error> {
    let mut map = object();
    put(
        &mut map,
        "id",
        reference(context, ReferenceRegistry::MobEffect, effect)?,
    );
    if details.amplifier != 0 {
        put(
            &mut map,
            "amplifier",
            Tag::Byte(details.amplifier as u8 as i8),
        );
    }
    if details.duration != 0 {
        put(&mut map, "duration", Tag::Int(details.duration));
    }
    if details.ambient {
        put(&mut map, "ambient", Tag::Byte(1));
    }
    if !details.particles {
        put(&mut map, "show_particles", Tag::Byte(0));
    }
    put(&mut map, "show_icon", Tag::Byte(details.icon as i8));
    // PotionContents.customEffects copies public details and drops hidden state.
    Ok(Tag::Compound(map))
}
fn decode_details(map: &BTreeMap<Vec<u16>, Tag>, depth: usize) -> Result<EffectDetails, Error> {
    if depth > 64 {
        return Err(Error::Limit);
    }
    let particles = boolean(map, "show_particles", true)?;
    let hidden = get(map, "hidden_effect")
        .map(|v| decode_details(fields(v)?, depth + 1).map(Box::new))
        .transpose()?;
    Ok(EffectDetails {
        amplifier: optional_number(map, "amplifier", 0)? as u8 as i32,
        duration: optional_number(map, "duration", 0)?,
        ambient: boolean(map, "ambient", false)?,
        particles,
        icon: boolean(map, "show_icon", particles)?,
        hidden,
    })
}
fn canonical_text(tag: &Tag, id: u32, depth: usize) -> Result<Tag, Error> {
    if depth > 64 {
        return Err(Error::Limit);
    }
    match tag {
        Tag::String(_) => Ok(tag.clone()),
        Tag::List(_, values) => {
            let (first, rest) = values.split_first().ok_or(Error::Invalid)?;
            let first = canonical_text(first, id, depth + 1)?;
            if rest.is_empty() {
                return Ok(first);
            }
            let mut map = match first {
                Tag::String(text) => {
                    let mut map = object();
                    put(&mut map, "text", Tag::String(text));
                    map
                }
                Tag::Compound(map) => map,
                _ => return Err(Error::Invalid),
            };
            let mut extra = match map.remove(&key("extra")) {
                Some(Tag::List(_, values)) => values,
                None => Vec::new(),
                _ => return Err(Error::Invalid),
            };
            for value in rest {
                extra.push(canonical_text(value, id, depth + 1)?);
            }
            put(&mut map, "extra", Tag::list(extra));
            Ok(Tag::Compound(map))
        }
        Tag::Compound(input) => {
            let literal = get(input, "text").ok_or(Error::Unsupported(id))?;
            let Tag::String(_) = literal else {
                return Err(Error::Invalid);
            };
            let mut map = object();
            put(&mut map, "text", literal.clone());
            for name in [
                "bold",
                "italic",
                "underlined",
                "strikethrough",
                "obfuscated",
            ] {
                if let Some(value) = get(input, name) {
                    put(&mut map, name, Tag::Byte((number(value)? as i8 != 0) as i8));
                }
            }
            for name in ["color", "font", "insertion"] {
                if let Some(value) = get(input, name) {
                    let Tag::String(_) = value else {
                        return Err(Error::Invalid);
                    };
                    put(&mut map, name, value.clone());
                }
            }
            if let Some(value) = get(input, "shadow_color") {
                put(&mut map, "shadow_color", Tag::Int(number(value)?));
            }
            if let Some(extra) = get(input, "extra") {
                let Tag::List(_, values) = extra else {
                    return Err(Error::Invalid);
                };
                if values.is_empty() {
                    return Err(Error::Invalid);
                }
                put(
                    &mut map,
                    "extra",
                    Tag::list(
                        values
                            .iter()
                            .map(|v| canonical_text(v, id, depth + 1))
                            .collect::<Result<Vec<_>, _>>()?,
                    ),
                );
            }
            if map.len() == 1 {
                Ok(literal.clone())
            } else {
                Ok(Tag::Compound(map))
            }
        }
        _ => Err(Error::Invalid),
    }
}
fn encode_value(id: u32, value: &Value, context: &impl RegistryNames) -> Result<Tag, Error> {
    let normalized;
    let value = match value {
        Value::Component(tag) => {
            crate::hash_ops::nbt(tag)?;
            normalized = Value::Component(canonical_text(tag, id, 0)?);
            &normalized
        }
        Value::Lore(lines) => {
            if lines.len() > 256 {
                return Err(Error::Limit);
            }
            crate::hash_ops::nbt_many(lines)?;
            normalized = Value::Lore(
                lines
                    .iter()
                    .map(|v| canonical_text(v, id, 0))
                    .collect::<Result<Vec<_>, _>>()?,
            );
            &normalized
        }
        _ => value,
    };
    value_hash::hash(id, value, context)?;
    Ok(match value {
        Value::Int(n) => Tag::Int(*n),
        Value::Unit => Tag::Compound(object()),
        Value::Consumable(c) => {
            let mut map = object();
            map.insert(key("consume_seconds"), Tag::Float(c.consume_seconds_bits));
            map.insert(key("animation"), Tag::Int(c.animation as i32));
            map.insert(key("has_consume_particles"), Tag::Byte(c.has_consume_particles as i8));
            Tag::Compound(map)
        }
        Value::Food(food) => {
            let mut map = object();
            map.insert(key("nutrition"), Tag::Int(food.nutrition));
            map.insert(key("saturation"), Tag::Float(food.saturation_bits));
            map.insert(key("can_always_eat"), Tag::Byte(food.can_always_eat as i8));
            Tag::Compound(map)
        }
        Value::UseCooldown(group, seconds) => {
            let mut map = object();
            map.insert(key("seconds"), Tag::Float(*seconds));
            if let Some(group) = group {
                map.insert(key("cooldown_group"), Tag::literal(group));
            }
            Tag::Compound(map)
        }
        Value::Rarity(n) => Tag::literal(["common", "uncommon", "rare", "epic"][*n as usize]),
        Value::CustomData(tag) | Value::Component(tag) => tag.clone(),
        Value::Lore(lines) => Tag::list(lines.clone()),
        Value::Enchantments(levels) => {
            let mut map = object();
            for (id, level) in levels {
                let Tag::String(name) = reference(context, ReferenceRegistry::Enchantment, *id)?
                else {
                    unreachable!()
                };
                map.insert(name, Tag::Int(*level as i32));
            }
            Tag::Compound(map)
        }
        Value::Potion(value) => {
            let mut map = object();
            if let Some(id) = value.potion {
                put(
                    &mut map,
                    "potion",
                    reference(context, ReferenceRegistry::Potion, id)?,
                );
            }
            if let Some(color) = value.color {
                put(&mut map, "custom_color", Tag::Int(color as i32));
            }
            if !value.effects.is_empty() {
                put(
                    &mut map,
                    "custom_effects",
                    Tag::list(
                        value
                            .effects
                            .iter()
                            .map(|(id, effect)| encode_details(effect, context, *id))
                            .collect::<Result<Vec<_>, _>>()?,
                    ),
                );
            }
            if let Some(name) = &value.name {
                put(&mut map, "custom_name", Tag::literal(name));
            }
            Tag::Compound(map)
        }
        Value::Color(color) => Tag::Int(*color as i32),
        Value::ArmorTrim(value) => {
            let mut map = object();
            put(&mut map, "material", reference(context, ReferenceRegistry::TrimMaterial, value.material)?);
            put(&mut map, "pattern", reference(context, ReferenceRegistry::TrimPattern, value.pattern)?);
            Tag::Compound(map)
        }
        Value::Firework(value) => {
            let mut map = object();
            let shape = ["small_ball", "large_ball", "star", "creeper", "burst"].get(value.shape as usize).ok_or(Error::Invalid)?;
            put(&mut map, "shape", Tag::literal(*shape));
            if !value.colors.is_empty() { put(&mut map, "colors", Tag::list(value.colors.iter().map(|color| Tag::Int(*color as i32)).collect())); }
            if !value.fade_colors.is_empty() { put(&mut map, "fade_colors", Tag::list(value.fade_colors.iter().map(|color| Tag::Int(*color as i32)).collect())); }
            if value.trail { put(&mut map, "has_trail", Tag::Byte(1)); }
            if value.twinkle { put(&mut map, "has_twinkle", Tag::Byte(1)); }
            Tag::Compound(map)
        }
    })
}
fn decode_value(id: u32, tag: &Tag, context: &impl RegistryIds) -> Result<Value, Error> {
    let value = match id {
        MAX_STACK_SIZE | MAX_DAMAGE | DAMAGE | REPAIR_COST => Value::Int(number(tag)?),
        UNBREAKABLE | INTANGIBLE_PROJECTILE => {
            fields(tag)?;
            Value::Unit
        }
        CONSUMABLE => {
            // The native record also has `sound` (registry holder) and
            // `on_consume_effects` (dispatch list).  They are NOT modelled, so a record
            // that carries them must be refused rather than silently truncated.
            let f = fields(tag)?;
            for required in ["consume_seconds", "animation", "has_consume_particles"] {
                if !f.contains_key(&key(required)) {
                    return Err(Error::Invalid);
                }
            }
            if f.contains_key(&key("sound")) || f.contains_key(&key("on_consume_effects")) {
                return Err(Error::Unsupported(CONSUMABLE));
            }
            if f.len() != 3 {
                return Err(Error::Invalid);
            }
            let consume_seconds_bits = match f.get(&key("consume_seconds")) {
                Some(Tag::Float(bits)) => *bits,
                _ => return Err(Error::Invalid),
            };
            let animation = match f.get(&key("animation")) {
                Some(Tag::Int(v)) if *v >= 0 => *v as u32,
                _ => return Err(Error::Invalid),
            };
            let has_consume_particles = match f.get(&key("has_consume_particles")) {
                Some(Tag::Byte(v)) => *v != 0,
                _ => return Err(Error::Invalid),
            };
            Value::Consumable(Consumable { consume_seconds_bits, animation, has_consume_particles })
        }
        USE_COOLDOWN => {
            // UseCooldown.CODEC: `seconds` is POSITIVE_FLOAT and `cooldown_group`
            // is an optional Identifier.  Both are required to be well-formed.
            let f = fields(tag)?;
            let seconds = match f.get(&key("seconds")) {
                Some(Tag::Float(bits)) if f32::from_bits(*bits).is_finite()
                    && f32::from_bits(*bits) > 0.0 => *bits,
                _ => return Err(Error::Invalid),
            };
            let group = match f.get(&key("cooldown_group")) {
                Some(tag) => Some(identifier(&text(tag)?)?),
                None => None,
            };
            Value::UseCooldown(group, seconds)
        }
        FOOD => {
            // Native FoodProperties.DIRECT_CODEC is a record codec, so the persistent
            // shape is a compound with exactly these three named fields.
            let f = fields(tag)?;
            let nutrition = match f.get(&key("nutrition")) {
                Some(Tag::Int(v)) => *v,
                _ => return Err(Error::Invalid),
            };
            let saturation_bits = match f.get(&key("saturation")) {
                Some(Tag::Float(bits)) => *bits,
                _ => return Err(Error::Invalid),
            };
            let can_always_eat = match f.get(&key("can_always_eat")) {
                Some(Tag::Byte(v)) => *v != 0,
                _ => return Err(Error::Invalid),
            };
            Value::Food(FoodProperties { nutrition, saturation_bits, can_always_eat })
        }
        CUSTOM_DATA => {
            fields(tag)?;
            Value::CustomData(tag.clone())
        }
        CUSTOM_NAME | ITEM_NAME => Value::Component(canonical_text(tag, id, 0)?),
        LORE => {
            let Tag::List(_, lines) = tag else {
                return Err(Error::Invalid);
            };
            if lines.len() > 256 {
                return Err(Error::Limit);
            }
            Value::Lore(
                lines
                    .iter()
                    .map(|v| canonical_text(v, id, 0))
                    .collect::<Result<Vec<_>, _>>()?,
            )
        }
        RARITY => {
            let name = text(tag)?;
            Value::Rarity(
                ["common", "uncommon", "rare", "epic"]
                    .iter()
                    .position(|v| *v == name)
                    .ok_or(Error::Invalid)? as u32,
            )
        }
        ENCHANTMENTS | STORED_ENCHANTMENTS => {
            let map = fields(tag)?;
            if map.len() > 256 {
                return Err(Error::Limit);
            }
            let mut levels = BTreeMap::new();
            for (name, level) in map {
                let holder = resolve(
                    context,
                    ReferenceRegistry::Enchantment,
                    &Tag::String(name.clone()),
                )?;
                let level = number(level)?;
                if !(1..=255).contains(&level) {
                    return Err(Error::Invalid);
                }
                if levels.insert(holder, level as u32).is_some() {
                    return Err(Error::Duplicate(id));
                }
            }
            Value::Enchantments(levels)
        }
        POTION_CONTENTS => {
            let map = fields(tag)?;
            let potion = get(map, "potion")
                .map(|v| resolve(context, ReferenceRegistry::Potion, v))
                .transpose()?;
            let color = get(map, "custom_color")
                .map(number)
                .transpose()?
                .map(|n| n as u32);
            let name = get(map, "custom_name").map(text).transpose()?;
            let mut effects = Vec::new();
            if let Some(tag) = get(map, "custom_effects") {
                let Tag::List(_, list) = tag else {
                    return Err(Error::Invalid);
                };
                if list.len() > 256 {
                    return Err(Error::Limit);
                }
                for tag in list {
                    let map = fields(tag)?;
                    let id = resolve(
                        context,
                        ReferenceRegistry::MobEffect,
                        get(map, "id").ok_or(Error::Invalid)?,
                    )?;
                    let mut details = decode_details(map, 0)?;
                    details.hidden = None;
                    effects.push((id, details));
                }
            }
            Value::Potion(PotionContents {
                potion,
                color,
                effects,
                name,
            })
        }
        DYED_COLOR => Value::Color(number(tag)? as u32),
        TRIM => {
            let map = fields(tag)?;
            Value::ArmorTrim(crate::ArmorTrim {
                material: resolve(context, ReferenceRegistry::TrimMaterial, get(map, "material").ok_or(Error::Invalid)?)?,
                pattern: resolve(context, ReferenceRegistry::TrimPattern, get(map, "pattern").ok_or(Error::Invalid)?)?,
            })
        }
        FIREWORK_EXPLOSION => {
            let map = fields(tag)?;
            let shape_name = text(get(map, "shape").ok_or(Error::Invalid)?)?;
            let shape = ["small_ball", "large_ball", "star", "creeper", "burst"].iter().position(|name| *name == shape_name).ok_or(Error::Invalid)? as u32;
            let colors = |name| -> Result<Vec<u32>, Error> {
                let Some(Tag::List(_, values)) = get(map, name) else { return Ok(Vec::new()) };
                if values.len() > 256 { return Err(Error::Limit); }
                values.iter().map(|value| number(value).map(|value| value as u32)).collect()
            };
            Value::Firework(crate::FireworkExplosion { shape, colors: colors("colors")?, fade_colors: colors("fade_colors")?, trail: boolean(map, "has_trail", false)?, twinkle: boolean(map, "has_twinkle", false)? })
        }
        _ => return Err(Error::Unsupported(id)),
    };
    value_hash::hash(id, &value, context)?;
    Ok(value)
}
pub fn encode_patch(patch: &Patch, context: &impl RegistryNames) -> Result<Tag, Error> {
    if patch.added.len() + patch.removed.len() > crate::COMPONENT_COUNT as usize {
        return Err(Error::Limit);
    }
    let mut map = object();
    for (&id, value) in &patch.added {
        if !modeled(id) {
            return Err(Error::Unsupported(id));
        }
        if patch.removed.contains(&id) {
            return Err(Error::Duplicate(id));
        }
        put(
            &mut map,
            &format!("minecraft:{}", COMPONENT_PATHS[id as usize]),
            encode_value(id, value, context)?,
        );
    }
    for &id in &patch.removed {
        if !PERSISTENT_COMPONENTS.contains(&id) {
            return Err(Error::Unsupported(id));
        }
        put(
            &mut map,
            &format!("!minecraft:{}", COMPONENT_PATHS[id as usize]),
            Tag::Compound(object()),
        );
    }
    let tag = Tag::Compound(map);
    crate::write_nbt_file_checked(&mut Vec::new(), &tag)?;
    Ok(tag)
}
pub fn decode_patch(tag: &Tag, context: &impl RegistryIds) -> Result<Patch, Error> {
    // Preflight before cloning any user-owned values or entering semantic recursion.
    crate::write_nbt_file_checked(&mut Vec::new(), tag)?;
    let map = fields(tag)?;
    if map.len() > crate::COMPONENT_COUNT as usize {
        return Err(Error::Limit);
    }
    let mut patch = Patch::default();
    let mut seen = BTreeSet::new();
    for (name, tag) in map {
        let name = String::from_utf16(name).map_err(|_| Error::Invalid)?;
        let (removed, name) = match name.strip_prefix('!') {
            Some(name) => (true, name),
            None => (false, name.as_str()),
        };
        let id = component(name)?;
        if !PERSISTENT_COMPONENTS.contains(&id) {
            return Err(Error::Unsupported(id));
        }
        if !seen.insert(id) {
            return Err(Error::Duplicate(id));
        }
        if removed {
            fields(tag)?;
            patch.remove(id);
        } else {
            patch.set(id, decode_value(id, tag, context)?);
        }
    }
    Ok(patch)
}
