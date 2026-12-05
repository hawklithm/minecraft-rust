//! Transactional output preflight. This checks wire shapes/resources, separately
//! from component semantic validation and connection registry-name resolution.
use crate::{component_ids::*, EffectDetails, Error, Patch, Tag, Value, WireStack,
    COMPONENT_COUNT, MAX_NBT_DEPTH, MAX_NBT_NODES, MAX_WIRE_BYTES};

fn vi(value: u32) -> usize { ((32 - value.leading_zeros()).max(1) as usize + 6) / 7 }
fn empty(stack: &WireStack) -> bool { stack.item.is_none() || stack.item == Some(0) || stack.count == 0 }

#[derive(Default)]
struct Size { bytes: usize, nodes: usize }
impl Size {
    fn add(&mut self, bytes: usize) -> Result<(), Error> {
        self.bytes = self.bytes.checked_add(bytes).ok_or(Error::Limit)?;
        if self.bytes > MAX_WIRE_BYTES { return Err(Error::Limit); }
        Ok(())
    }
    fn varint(&mut self, value: u32) -> Result<(), Error> { self.add(vi(value)) }
    fn reference(&mut self, value: u32) -> Result<(), Error> {
        if value > i32::MAX as u32 { return Err(Error::Invalid); }
        self.varint(value)
    }
    fn text(&mut self, value: &[u16]) -> Result<(), Error> {
        if value.len() > u16::MAX as usize { return Err(Error::Limit); }
        let mut bytes = 0;
        for &unit in value {
            bytes += if unit == 0 { 2 } else if unit < 128 { 1 } else if unit < 2048 { 2 } else { 3 };
            if bytes > u16::MAX as usize { return Err(Error::Limit); }
        }
        self.add(2 + bytes)
    }
    fn array(&mut self, len: usize, width: usize) -> Result<(), Error> {
        if len > MAX_NBT_NODES { return Err(Error::Limit); }
        self.add(4 + len.checked_mul(width).ok_or(Error::Limit)?)
    }
    fn nbt(&mut self, tag: &Tag) -> Result<(), Error> { self.add(1)?; self.payload(tag, 0) }
    fn payload(&mut self, tag: &Tag, depth: usize) -> Result<(), Error> {
        self.nodes += 1;
        if depth > MAX_NBT_DEPTH || self.nodes > MAX_NBT_NODES { return Err(Error::Limit); }
        match tag {
            Tag::Byte(_) => self.add(1), Tag::Short(_) => self.add(2),
            Tag::Int(_) | Tag::Float(_) => self.add(4),
            Tag::Long(_) | Tag::Double(_) => self.add(8),
            Tag::String(value) => self.text(value),
            Tag::Bytes(value) => self.array(value.len(), 1),
            Tag::Ints(value) => self.array(value.len(), 4),
            Tag::Longs(value) => self.array(value.len(), 8),
            Tag::List(kind, values) => {
                if *kind > 12 || (*kind == 0 && !values.is_empty()) { return Err(Error::Invalid); }
                if values.len() > MAX_NBT_NODES { return Err(Error::Limit); }
                self.add(5)?;
                let encoded_kind = crate::list_kind(values);
                for value in values {
                    if !values.is_empty() && *kind != 10 && value.kind() != *kind { return Err(Error::Invalid); }
                    if encoded_kind == 10 && crate::needs_list_wrapper(value) {
                        self.nodes += 1;
                        if depth + 1 > MAX_NBT_DEPTH || self.nodes > MAX_NBT_NODES { return Err(Error::Limit); }
                        self.add(1)?; self.text(&[])?;
                        self.payload(value, depth + 2)?; self.add(1)?;
                    } else { self.payload(value, depth + 1)?; }
                }
                Ok(())
            }
            Tag::Compound(values) => {
                if values.len() > MAX_NBT_NODES { return Err(Error::Limit); }
                for (name, value) in values {
                    self.add(1)?; self.text(name)?; self.payload(value, depth + 1)?;
                }
                self.add(1)
            }
        }
    }
    fn details(&mut self, value: &EffectDetails, depth: usize) -> Result<(), Error> {
        if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
        self.varint(value.amplifier as u32)?;
        self.varint(value.duration as u32)?;
        self.add(4)?;
        if let Some(hidden) = &value.hidden { self.details(hidden, depth + 1)?; }
        Ok(())
    }
    fn value(&mut self, id: u32, value: &Value, depth: usize) -> Result<(), Error> {
        if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
        match (id, value) {
            (MAX_STACK_SIZE | MAX_DAMAGE | DAMAGE | REPAIR_COST, Value::Int(value)) if *value >= 0 => self.varint(*value as u32),
            (MAP_ID, Value::Int(value)) => self.varint(*value as u32),
            (ENCHANTABLE, Value::Int(value)) if *value > 0 => self.varint(*value as u32),
            (UNBREAKABLE | INTANGIBLE_PROJECTILE, Value::Unit) => Ok(()),
            (FOOD, Value::Food(value)) => {
                // FoodProperties.STREAM_CODEC = VAR_INT, FLOAT, BOOL.
                self.varint(value.nutrition as u32)?;
                self.add(5)
            }
            (CONSUMABLE, Value::Consumable(value)) => {
                let encoded = value.encode_wire_checked()?;
                self.add(encoded.len())
            }
            (PIERCING_WEAPON, Value::PiercingWeapon(value)) => {
                let encoded = value.encode_wire_checked()?;
                self.add(encoded.len())
            }
            (ATTACK_RANGE, Value::AttackRange(_)) => self.add(24),
            (USE_REMAINDER, Value::UseRemainder(template)) => self.template(template, depth + 1),
            (USE_COOLDOWN, Value::UseCooldown(group, _seconds)) => {
                // Native STREAM_CODEC carries an unconstrained raw FLOAT; the
                // persistent CODEC separately enforces POSITIVE_FLOAT.
                self.add(5)?;
                if let Some(group) = group {
                    if group.len() > 32767 * 3 || group.encode_utf16().count() > 32767
                        || crate::identifier::canonical(group).as_deref() != Ok(group.as_str()) {
                        return Err(Error::Invalid);
                    }
                    self.varint(group.len() as u32)?;
                    self.add(group.len())?;
                }
                Ok(())
            }
            (RARITY, Value::Rarity(value)) if *value <= 3 => self.varint(*value),
            (CUSTOM_DATA, Value::CustomData(tag @ Tag::Compound(_))) => self.nbt(tag),
            (CUSTOM_NAME | ITEM_NAME, Value::Component(tag)) => self.nbt(tag),
            (CONTAINER | BLOCK_STATE | BLOCK_ENTITY_DATA | BEES | BANNER_PATTERNS | POT_DECORATIONS | PROFILE | NOTE_BLOCK_SOUND | LOCK | CONTAINER_LOOT, Value::Component(tag)) => self.nbt(tag),
            (LORE, Value::Lore(lines)) => {
                if lines.len() > 256 { return Err(Error::Limit); }
                self.varint(lines.len() as u32)?;
                for line in lines { self.nbt(line)?; }
                Ok(())
            }
            (ENCHANTMENTS | STORED_ENCHANTMENTS, Value::Enchantments(levels)) => {
                if levels.len() > 256 { return Err(Error::Limit); }
                self.varint(levels.len() as u32)?;
                for (id, level) in levels { self.reference(*id)?; self.reference(*level)?; }
                Ok(())
            }
            (POTION_CONTENTS, Value::Potion(value)) => {
                self.add(1)?;
                if let Some(id) = value.potion { self.reference(id)?; }
                self.add(1 + if value.color.is_some() { 4 } else { 0 })?;
                if value.effects.len() > 256 { return Err(Error::Limit); }
                self.varint(value.effects.len() as u32)?;
                for (id, effect) in &value.effects { self.reference(*id)?; self.details(effect, 0)?; }
                self.add(1)?;
                if let Some(name) = &value.name {
                    if name.len() > 32767 * 3 || name.encode_utf16().count() > 32767 { return Err(Error::Limit); }
                    self.varint(name.len() as u32)?; self.add(name.len())?;
                }
                Ok(())
            }
            (DYED_COLOR, Value::Color(_)) => self.add(4),
            // POTION_DURATION_SCALE uses an unvalidated raw FLOAT stream codec;
            // the persistent NON_NEGATIVE_FLOAT constraint is checked separately.
            (POTION_DURATION_SCALE | MINIMUM_ATTACK_CHARGE, Value::Float(_)) => self.add(4),
            // E395: `ArmorTrim.STREAM_CODEC` uses `ByteBufCodecs.holder`, which
            // writes `registryId + 1` (0 = direct holder).  Must match
            // `lib.rs::trim_holder` / the `Value::ArmorTrim` writer.
            (TRIM, Value::ArmorTrim(value)) => {
                self.varint(value.material.checked_add(1).ok_or(Error::Limit)?)?;
                self.varint(value.pattern.checked_add(1).ok_or(Error::Limit)?)
            }
            (FIREWORK_EXPLOSION, Value::Firework(value)) => {
                if value.colors.len() > 256 || value.fade_colors.len() > 256 { return Err(Error::Limit); }
                self.varint(value.shape)?;
                for colors in [&value.colors, &value.fade_colors] { self.varint(colors.len() as u32)?; self.add(colors.len().checked_mul(4).ok_or(Error::Limit)?)?; }
                self.add(2)
            }
            (CUSTOM_DATA | MAX_STACK_SIZE | MAX_DAMAGE | DAMAGE | ENCHANTABLE | UNBREAKABLE | INTANGIBLE_PROJECTILE | FOOD | CONSUMABLE | USE_REMAINDER | USE_COOLDOWN | PIERCING_WEAPON | ATTACK_RANGE | MINIMUM_ATTACK_CHARGE | CUSTOM_NAME | ITEM_NAME | LORE | RARITY | ENCHANTMENTS | REPAIR_COST | MAP_ID | STORED_ENCHANTMENTS | POTION_CONTENTS | POTION_DURATION_SCALE | DYED_COLOR | TRIM | FIREWORK_EXPLOSION, _) => Err(Error::Invalid),
            _ => Err(Error::Unsupported(id)),
        }
    }
    fn template(&mut self, template: &crate::ItemStackTemplate, depth: usize) -> Result<(), Error> {
        if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
        if template.item == 0 || template.item as usize >= crate::prototypes::ITEM_KEYS.len() || template.count == 0 {
            return Err(Error::Invalid);
        }
        self.varint(template.item)?;
        self.varint(template.count as u32)?;
        self.patch(&template.components, depth)
    }
    fn patch(&mut self, patch: &Patch, depth: usize) -> Result<(), Error> {
        if depth > MAX_NBT_DEPTH { return Err(Error::Limit); }
        if patch.added.len() + patch.removed.len() > COMPONENT_COUNT as usize { return Err(Error::Limit); }
        self.varint(patch.added.len() as u32)?; self.varint(patch.removed.len() as u32)?;
        for (id, value) in &patch.added {
            if *id >= COMPONENT_COUNT { return Err(Error::Invalid); }
            if patch.removed.contains(id) { return Err(Error::Duplicate(*id)); }
            self.varint(*id)?; self.value(*id, value, depth)?;
        }
        for id in &patch.removed {
            if *id >= COMPONENT_COUNT { return Err(Error::Invalid); }
            self.varint(*id)?;
        }
        Ok(())
    }
}

pub fn encoded_stack_len(stack: &WireStack, item_count: u32) -> Result<usize, Error> {
    if empty(stack) { return Ok(1); }
    let id = stack.item.unwrap();
    if stack.count > i32::MAX as u32 || id > i32::MAX as u32 || id >= item_count { return Err(Error::Invalid); }
    let mut size = Size::default();
    size.varint(stack.count)?; size.varint(id)?; size.patch(&stack.patch, 0)?;
    Ok(size.bytes)
}

fn append(out: &mut Vec<u8>, len: usize, encode: impl FnOnce(&mut Vec<u8>)) -> Result<(), Error> {
    if out.len().checked_add(len).ok_or(Error::Limit)? > MAX_WIRE_BYTES { return Err(Error::Limit); }
    let mut encoded = Vec::with_capacity(len); encode(&mut encoded);
    if encoded.len() != len { return Err(Error::Invalid); }
    out.extend_from_slice(&encoded);
    Ok(())
}

pub fn write_stack_checked(out: &mut Vec<u8>, stack: &WireStack, item_count: u32) -> Result<(), Error> {
    let len = encoded_stack_len(stack, item_count)?;
    append(out, len, |out| crate::write_stack(out, stack))
}
pub fn write_nbt_checked(out: &mut Vec<u8>, value: &Tag) -> Result<(), Error> {
    let mut size = Size::default(); size.nbt(value)?;
    append(out, size.bytes, |out| crate::write_nbt(out, value))
}
/// Java DataOutputStream file semantics canonicalize NaN payload bits; Netty's
/// network DataOutput preserves them. Framing/resource validation is shared.
pub fn write_nbt_file_checked(out: &mut Vec<u8>, value: &Tag) -> Result<(), Error> {
    let mut size = Size::default(); size.nbt(value)?;
    append(out, size.bytes, |out| crate::write_nbt_file(out, value))
}
pub fn write_named_nbt_file_checked(out: &mut Vec<u8>, name: &[u16], root: &Tag) -> Result<(), Error> {
    if !matches!(root, Tag::Compound(_)) { return Err(Error::Invalid); }
    let mut size = Size::default(); size.add(1)?; size.text(name)?; size.payload(root, 0)?;
    append(out, size.bytes, |out| crate::write_named_nbt_file(out, name, root))
}

/// Immutable owned wire shape, suitable for sharing through Arc. Validation is
/// cached; semantic/prototype/registry-name validation remains a separate layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedWireStack { stack: WireStack, encoded_len: usize }
impl CheckedWireStack {
    pub fn new(mut stack: WireStack, item_count: u32) -> Result<Self, Error> {
        if empty(&stack) { stack = WireStack { item: None, count: 0, patch: Patch::default() }; }
        let encoded_len = encoded_stack_len(&stack, item_count)?;
        Ok(Self { stack, encoded_len })
    }
    pub fn as_wire(&self) -> &WireStack { &self.stack }
    pub fn encoded_len(&self) -> usize { self.encoded_len }
    pub fn into_wire(self) -> WireStack { self.stack }
    pub fn write_to(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        append(out, self.encoded_len, |out| crate::write_stack(out, &self.stack))
    }
}
