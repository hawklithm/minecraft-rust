//! Persistent-codec semantic hashes for the modeled component types.
//! Registry IDs require the connection's actual name context. Structured text
//! beyond the supported literal/style schema fails explicitly.
use crate::{component_ids::*, hash_ops as ops, EffectDetails, Error, Tag, Value, MAX_NBT_DEPTH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceRegistry { Enchantment, Potion, MobEffect, TrimMaterial, TrimPattern, SoundEvent, ConsumeEffectType }
impl ReferenceRegistry {
    fn key(self) -> &'static str { match self {
        Self::Enchantment => "minecraft:enchantment", Self::Potion => "minecraft:potion", Self::MobEffect => "minecraft:mob_effect",
        Self::TrimMaterial => "minecraft:trim_material", Self::TrimPattern => "minecraft:trim_pattern",
        Self::SoundEvent => "minecraft:sound_event", Self::ConsumeEffectType => "minecraft:consume_effect_type",
    } }
}
pub trait RegistryNames {
    fn name(&self, registry: ReferenceRegistry, id: u32) -> Option<&str>;
}
impl RegistryNames for () {
    fn name(&self, _: ReferenceRegistry, _: u32) -> Option<&str> { None }
}

fn text(value: &str) -> u32 { ops::string(&value.encode_utf16().collect::<Vec<_>>()) }
fn field(name: &str, hash: u32) -> (u32, u32) { (text(name), hash) }
fn reference(context: &impl RegistryNames, registry: ReferenceRegistry, id: u32) -> Result<u32, Error> {
    let name = context.name(registry, id).ok_or(Error::UnknownReference(registry.key(), id))?;
    let name=crate::identifier::canonical(name)?;
    if name.len()>32767{return Err(Error::Limit);}Ok(text(&name))
}

fn literal_component(tag: &Tag, component: u32, depth: usize) -> Result<u32, Error> {
    if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
    match tag {
        Tag::String(units) => Ok(ops::string(units)),
        Tag::Compound(values) => {
            let mut fields = Vec::new();
            let mut literal = None;
            for (key, value) in values {
                let key = String::from_utf16(key).map_err(|_| Error::Invalid)?;
                let hash = match key.as_str() {
                    "text" => {
                        let Tag::String(units) = value else { return Err(Error::Invalid) };
                        literal = Some(ops::string(units));
                        ops::string(units)
                    }
                    "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated" => {
                        let Tag::Byte(value) = value else { return Err(Error::Unsupported(component)) };
                        ops::boolean(*value != 0)
                    }
                    "color" | "font" | "insertion" => {
                        let Tag::String(units) = value else { return Err(Error::Unsupported(component)) };
                        ops::string(units)
                    }
                    "shadow_color" => {
                        let Tag::Int(value) = value else { return Err(Error::Unsupported(component)) };
                        ops::int(*value)
                    }
                    "extra" => {
                        let Tag::List(_, siblings) = value else { return Err(Error::Invalid) };
                        if siblings.is_empty() { continue; }
                        let hashes = siblings.iter().map(|v| literal_component(v, component, depth + 1)).collect::<Result<Vec<_>, _>>()?;
                        ops::list(&hashes)
                    }
                    _ => return Err(Error::Unsupported(component)),
                };
                fields.push(field(&key, hash));
            }
            let literal = literal.ok_or(Error::Unsupported(component))?;
            // ComponentSerialization's simple-text alternative canonicalizes this.
            if fields.len() == 1 { Ok(literal) } else { Ok(ops::map(&fields)) }
        }
        _ => Err(Error::Unsupported(component)),
    }
}

fn bound_hidden_details(value: &EffectDetails, depth: usize) -> Result<(), Error> {
    if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
    if let Some(hidden) = &value.hidden { bound_hidden_details(hidden, depth + 1)?; }
    Ok(())
}

fn details(value: &EffectDetails, depth: usize) -> Result<Vec<(u32, u32)>, Error> {
    if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
    if !(0..=255).contains(&value.amplifier) { return Err(Error::Invalid); }
    let mut fields = Vec::new();
    if value.amplifier != 0 {
        // ExtraCodecs.UNSIGNED_BYTE encodes through Codec.BYTE, not Codec.INT.
        fields.push(field("amplifier", ops::nbt(&Tag::Byte(value.amplifier as u8 as i8))?));
    }
    if value.duration != 0 { fields.push(field("duration", ops::int(value.duration))); }
    if value.ambient { fields.push(field("ambient", ops::boolean(true))); }
    if !value.particles { fields.push(field("show_particles", ops::boolean(false))); }
    // The official getter is Optional.of(showIcon), so this is always encoded.
    fields.push(field("show_icon", ops::boolean(value.icon)));
    if let Some(hidden) = &value.hidden {
        // The effect's own CODEC includes hidden_effect, but PotionContents'
        // copying accessor omits it. Hash the actual component codec view.
        bound_hidden_details(hidden, depth + 1)?;
    }
    Ok(fields)
}

pub fn hash(component: u32, value: &Value, context: &impl RegistryNames) -> Result<u32, Error> {
    hash_at(component, value, context, 0)
}

pub(crate) fn hash_at(component: u32, value: &Value, context: &impl RegistryNames, depth: usize) -> Result<u32, Error> {
    if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
    match (component, value) {
        (MAX_STACK_SIZE, Value::Int(value)) if (1..=99).contains(value) => Ok(ops::int(*value)),
        (MAX_DAMAGE, Value::Int(value)) if *value > 0 => Ok(ops::int(*value)),
        (DAMAGE | REPAIR_COST, Value::Int(value)) if *value >= 0 => Ok(ops::int(*value)),
        (MAP_ID, Value::Int(value)) => Ok(ops::int(*value)),
        (ENCHANTABLE, Value::Int(value)) if *value > 0 => Ok(ops::map(&[field("value", ops::int(*value))])),
        (UNBREAKABLE | INTANGIBLE_PROJECTILE, Value::Unit) => Ok(ops::map(&[])),
        (CONSUMABLE, Value::Consumable(value)) => {
            // Hash the canonical native persistent view so every modeled field,
            // including holder names and dispatched effects, participates.
            ops::nbt(&value.encode_persistent(context)?)
        }
        (PIERCING_WEAPON, Value::PiercingWeapon(value)) => {
            // The codec uses BOOL fields. HashOps sees booleans as booleans,
            // while the persistent NBT projection stores them as BYTE tags.
            // Hash the component codec's semantic map rather than re-hashing
            // that lossy persistent representation.
            let mut fields = Vec::new();
            if !value.deals_knockback { fields.push(field("deals_knockback", ops::boolean(false))); }
            if value.dismounts { fields.push(field("dismounts", ops::boolean(true))); }
            if let Some(sound) = &value.sound {
                fields.push(field("sound", ops::nbt(&crate::consumable::sound_holder_to_tag(sound, context)?)?));
            }
            if let Some(sound) = &value.hit_sound {
                fields.push(field("hit_sound", ops::nbt(&crate::consumable::sound_holder_to_tag(sound, context)?)?));
            }
            Ok(ops::map(&fields))
        }
        (ATTACK_RANGE, Value::AttackRange(value)) => ops::nbt(&value.encode_persistent()?),
        (USE_REMAINDER, Value::UseRemainder(template)) => {
            // Native `HashedPatchMap` invokes the component codec under
            // `HashOps.CRC32C_INSTANCE`; UseRemainder's codec xmaps directly
            // through its `convertInto` accessor to ItemStackTemplate.CODEC.
            ops::nbt(&crate::persistent::encode_use_remainder_tag(template, context, depth + 1)?)
        }
        // FoodProperties: nutrition int, saturation float (hashed by its bits so the
        // hash is stable across platforms), canAlwaysEat bool.
        (FOOD, Value::Food(food)) => Ok(ops::list(&[
            ops::int(food.nutrition),
            ops::int(food.saturation_bits as i32),
            ops::int(food.can_always_eat as i32),
        ])),
        (POTION_DURATION_SCALE | MINIMUM_ATTACK_CHARGE, Value::Float(bits)) => {
            Ok(ops::int(crate::java_float_to_int_bits(bits.to_bits()) as i32))
        }
        // UseCooldown: seconds float + Optional<Identifier> group.
        (USE_COOLDOWN, Value::UseCooldown(group, seconds)) => {
            ops::nbt(&crate::persistent::encode_use_cooldown_tag(group, *seconds)?)
        }
        (RARITY, Value::Rarity(value)) if *value <= 3 => Ok(text(["common", "uncommon", "rare", "epic"][*value as usize])),
        (CUSTOM_DATA, Value::CustomData(tag @ Tag::Compound(_))) => ops::nbt(tag),
        (CUSTOM_NAME | ITEM_NAME, Value::Component(tag)) => {
            ops::nbt(tag)?; // Bound the entire owned tree before semantic recursion.
            literal_component(tag, component, 0)
        }
        (_, Value::Component(tag)) if crate::persistent::raw_component(component) => ops::nbt(tag),
        (LORE, Value::Lore(lines)) => {
            if lines.len() > 256 { return Err(Error::Limit); }
            ops::nbt_many(lines)?;
            let mut hashes = Vec::with_capacity(lines.len());
            for line in lines { hashes.push(literal_component(line, component, 0)?); }
            Ok(ops::list(&hashes))
        }
        (ENCHANTMENTS | STORED_ENCHANTMENTS, Value::Enchantments(levels)) => {
            if levels.len() > 256 { return Err(Error::Limit); }
            let mut hashes = Vec::with_capacity(levels.len());
            for (&id, &level) in levels {
                if !(1..=255).contains(&level) { return Err(Error::Invalid); }
                hashes.push((reference(context, ReferenceRegistry::Enchantment, id)?, ops::int(level as i32)));
            }
            Ok(ops::map(&hashes))
        }
        (POTION_CONTENTS, Value::Potion(value)) => {
            if value.effects.len() > 256 { return Err(Error::Limit); }
            let mut fields = Vec::new();
            if let Some(id) = value.potion { fields.push(field("potion", reference(context, ReferenceRegistry::Potion, id)?)); }
            if let Some(color) = value.color { fields.push(field("custom_color", ops::int(color as i32))); }
            if !value.effects.is_empty() {
                let mut effects = Vec::new();
                for (id, value) in &value.effects {
                    let mut fields = details(value, 0)?;
                    fields.push(field("id", reference(context, ReferenceRegistry::MobEffect, *id)?));
                    effects.push(ops::map(&fields));
                }
                fields.push(field("custom_effects", ops::list(&effects)));
            }
            if let Some(name) = &value.name {
                if name.len() > 32767 * 3 || name.encode_utf16().count() > 32767 { return Err(Error::Limit); }
                fields.push(field("custom_name", text(name)));
            }
            Ok(ops::map(&fields))
        }
        (DYED_COLOR, Value::Color(value)) => Ok(ops::int(*value as i32)),
        (TRIM, Value::ArmorTrim(value)) => Ok(ops::map(&[
            field("material", reference(context, ReferenceRegistry::TrimMaterial, value.material)?),
            field("pattern", reference(context, ReferenceRegistry::TrimPattern, value.pattern)?),
        ])),
        (FIREWORK_EXPLOSION, Value::Firework(value)) => {
            if value.colors.len() > 256 || value.fade_colors.len() > 256 { return Err(Error::Limit); }
            let shape = ["small_ball", "large_ball", "star", "creeper", "burst"].get(value.shape as usize).ok_or(Error::Invalid)?;
            let mut fields = vec![field("shape", text(shape))];
            if !value.colors.is_empty() { fields.push(field("colors", ops::list(&value.colors.iter().map(|color| ops::int(*color as i32)).collect::<Vec<_>>()))); }
            if !value.fade_colors.is_empty() { fields.push(field("fade_colors", ops::list(&value.fade_colors.iter().map(|color| ops::int(*color as i32)).collect::<Vec<_>>()))); }
            if value.trail { fields.push(field("has_trail", ops::boolean(true))); }
            if value.twinkle { fields.push(field("has_twinkle", ops::boolean(true))); }
            Ok(ops::map(&fields))
        }
        (CUSTOM_DATA | MAX_STACK_SIZE | MAX_DAMAGE | DAMAGE | ENCHANTABLE | UNBREAKABLE | INTANGIBLE_PROJECTILE | FOOD | CONSUMABLE | PIERCING_WEAPON | ATTACK_RANGE | MINIMUM_ATTACK_CHARGE | CUSTOM_NAME | ITEM_NAME | LORE | RARITY | ENCHANTMENTS | REPAIR_COST | MAP_ID | STORED_ENCHANTMENTS | POTION_CONTENTS | DYED_COLOR | TRIM | FIREWORK_EXPLOSION, _) => Err(Error::Invalid),
        _ => Err(Error::Unsupported(component)),
    }
}
