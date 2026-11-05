//! Mob-effect registry (L2-206 part 1), replicated from
//! `net.minecraft.world.effect.MobEffects` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E20):
//!  - 40 built-in effects; static-field declaration order == registry ID
//!    (speed=0 ... breath_of_the_nautilus=39). 26.3 additions over 1.21:
//!    trial_omen, raid_omen, wind_charged, weaving, oozing, infested,
//!    breath_of_the_nautilus.
//!  - Category enum ordinals (MobEffectCategory.java): BENEFICIAL=0,
//!    HARMFUL=1, NEUTRAL=2.
//!  - Attribute modifiers are part of the effect definition
//!    (`.addAttributeModifier(Attributes.X, "effect.<name>", v, op)`) — 12 of
//!    the 40 effects carry one; the rest act through specialized MobEffect
//!    subclasses (regeneration, poison, hunger, ...), which are L3 behavior.
//!  - Color is an int ARGB stored in the effect constructor.

use crate::mob_effects_data::MOB_EFFECT_DATA;
use crate::registry::{Identifier, Registry};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobEffectCategory {
    Beneficial,
    Harmful,
    Neutral,
}

impl MobEffectCategory {
    pub const fn from_ordinal(v: u8) -> Self {
        match v {
            0 => Self::Beneficial,
            1 => Self::Harmful,
            _ => Self::Neutral,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeModifierOperation {
    AddValue,
    AddMultipliedBase,
    AddMultipliedTotal,
}

#[derive(Debug, Clone, Copy)]
pub struct AttributeModifier {
    pub attribute: &'static str,
    pub modifier_id: &'static str,
    pub amount: f32,
    pub operation: AttributeModifierOperation,
}

#[derive(Debug, Clone, Copy)]
pub struct MobEffect {
    pub id: usize,
    pub path: &'static str,
    pub category: MobEffectCategory,
    pub color: u32,
    pub attribute_modifier: Option<AttributeModifier>,
}

#[derive(Debug, Clone)]
pub struct MobEffectRegistry {
    registry: Registry<MobEffect>,
}

impl MobEffectRegistry {
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "mob_effect"));
        for (path, cat, color, mod_) in MOB_EFFECT_DATA.iter().copied() {
            registry
                .register(
                    Identifier::literal("minecraft", path),
                    MobEffect {
                        id: registry.len(),
                        path,
                        category: MobEffectCategory::from_ordinal(cat),
                        color,
                        attribute_modifier: mod_.map(|(a, m, v, o)| AttributeModifier {
                            attribute: a,
                            modifier_id: m,
                            amount: v,
                            operation: match o {
                                0 => AttributeModifierOperation::AddValue,
                                1 => AttributeModifierOperation::AddMultipliedBase,
                                _ => AttributeModifierOperation::AddMultipliedTotal,
                            },
                        }),
                    },
                )
                .expect("duplicate mob effect");
        }
        registry.freeze();
        MobEffectRegistry { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn by_id(&self, id: usize) -> Option<&MobEffect> {
        self.registry.by_id(id)
    }

    pub fn id_of(&self, path: &str) -> Option<usize> {
        Identifier::try_parse(&format!("minecraft:{path}"))
            .and_then(|ident| self.registry.get_id(&ident))
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &Identifier, &MobEffect)> + '_ {
        self.registry.iter()
    }
}

pub static MOB_EFFECTS: LazyLock<MobEffectRegistry> = LazyLock::new(MobEffectRegistry::builtin);

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> MobEffectRegistry {
        MobEffectRegistry::builtin()
    }

    #[test]
    fn registry_size_and_bounds() {
        let r = reg();
        assert_eq!(r.len(), 40);
        assert_eq!(r.by_id(0).unwrap().path, "speed");
        assert_eq!(r.by_id(39).unwrap().path, "breath_of_the_nautilus");
    }

    #[test]
    fn known_effect_colors_and_categories() {
        let r = reg();
        let speed = r.by_id(0).unwrap();
        assert_eq!(speed.color, 0x33ebff);
        assert_eq!(speed.category, MobEffectCategory::Beneficial);
        let slowness = r.by_id(1).unwrap();
        assert_eq!(slowness.color, 0x8bafe0);
        assert_eq!(slowness.category, MobEffectCategory::Harmful);
        let trial_omen = r.by_id(r.id_of("trial_omen").unwrap()).unwrap();
        assert_eq!(trial_omen.category, MobEffectCategory::Neutral);
    }

    #[test]
    fn attribute_modifiers() {
        let r = reg();
        let speed = r.by_id(0).unwrap();
        let m = speed.attribute_modifier.unwrap();
        assert_eq!(m.attribute, "MOVEMENT_SPEED");
        assert!((m.amount - 0.2).abs() < 1e-6);
        assert_eq!(m.operation, AttributeModifierOperation::AddMultipliedTotal);
        let strength = r.by_id(4).unwrap();
        let m = strength.attribute_modifier.unwrap();
        assert_eq!(m.attribute, "ATTACK_DAMAGE");
        assert_eq!(m.amount, 3.0);
        assert_eq!(m.operation, AttributeModifierOperation::AddValue);
        assert!(r.by_id(8).unwrap().attribute_modifier.is_none()); // regeneration
    }

    #[test]
    fn effect_count_with_modifiers() {
        let r = reg();
        let n = r.iter().filter(|(_, _, e)| e.attribute_modifier.is_some()).count();
        assert_eq!(n, 12);
    }
}
