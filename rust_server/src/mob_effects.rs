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
use std::collections::BTreeMap;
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

/// One effect in a built-in Java 26.3 Potion definition. The fields are copied
/// from the actual Potions registry constructor arguments at their raw registry IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PotionEffectPrototype {
    pub effect_id: u32,
    pub duration: i32,
    pub amplifier: i32,
}

mod potion_effects_data {
    include!("potion_effects_data.rs");
}

/// Built-in Potion.getEffects() by raw 26.3 potion registry ID. `None` means
/// the ID is outside the pinned built-in registry; callers still apply custom effects.
pub fn base_potion_effects(potion_id: u32) -> Option<&'static [PotionEffectPrototype]> {
    potion_effects_data::POTION_EFFECTS_26_3.get(potion_id as usize).copied()
}

/// `MobEffectInstance.withScaledDuration`: scale the visible duration only.
/// Native leaves infinite/zero durations as-is, and copies nested hidden
/// instances without mapping their durations.
pub fn with_scaled_duration(details: &component_core::EffectDetails, scale: f32) -> component_core::EffectDetails {
    let mut scaled = details.clone();
    if scaled.duration != -1 && scaled.duration != 0 {
        let product = (scaled.duration as f32) * scale;
        // Mth.floor(float) is Math.floor((double)value) followed by Java d2i.
        let floor = product.floor() as i32;
        scaled.duration = floor.max(1);
    }
    scaled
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

/// One live `MobEffectInstance`. `details.hidden` retains the weaker/shorter
/// instance that vanilla promotes when the visible instance expires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveEffect {
    pub id: u32,
    pub details: component_core::EffectDetails,
}

/// `LivingEntity` active-effect collection, in registry order for stable sync.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveEffects(BTreeMap<u32, ActiveEffect>);

impl ActiveEffects {
    pub fn get(&self, id: u32) -> Option<&ActiveEffect> { self.0.get(&id) }

    pub fn iter(&self) -> impl Iterator<Item = &ActiveEffect> { self.0.values() }

    pub fn is_empty(&self) -> bool { self.0.is_empty() }

    /// Merge as `MobEffectInstance#update`: stronger instances replace the
    /// visible effect and retain the old one as hidden; equal-strength effects
    /// refresh only when the incoming duration is longer.
    pub fn apply(&mut self, incoming: ActiveEffect) -> bool {
        let Some(existing) = self.0.get_mut(&incoming.id) else {
            self.0.insert(incoming.id, incoming);
            return true;
        };
        let before = existing.clone();
        update_details(&mut existing.details, incoming.details);
        *existing != before
    }

    pub fn remove(&mut self, id: u32) -> bool { self.0.remove(&id).is_some() }

    pub fn clear(&mut self) -> Vec<u32> {
        let ids = self.0.keys().copied().collect();
        self.0.clear();
        ids
    }

    /// Advance active instances by one game tick. Returns each changed id and
    /// its replacement (`None` means fully expired), for protocol sync.
    pub fn tick(&mut self) -> Vec<(u32, Option<ActiveEffect>)> {
        let ids: Vec<u32> = self.0.keys().copied().collect();
        let mut changes = Vec::new();
        for id in ids {
            let Some(effect) = self.0.get_mut(&id) else { continue };
            if effect.details.duration <= 0 && effect.details.duration != -1 {
                self.0.remove(&id);
                changes.push((id, None));
                continue;
            }
            tick_details(&mut effect.details);
            if effect.details.duration <= 0 && effect.details.duration != -1 {
                if let Some(hidden) = effect.details.hidden.take() {
                    effect.details = *hidden;
                } else {
                    self.0.remove(&id);
                    changes.push((id, None));
                    continue;
                }
            }
            if effect.details.duration <= 0 && effect.details.duration != -1 {
                self.0.remove(&id);
                changes.push((id, None));
                continue;
            }
            changes.push((id, Some(effect.clone())));
        }
        changes
    }
}

fn is_shorter_duration(a: &component_core::EffectDetails, b: &component_core::EffectDetails) -> bool {
    a.duration != -1 && (a.duration < b.duration || b.duration == -1)
}

fn update_details(current: &mut component_core::EffectDetails, incoming: component_core::EffectDetails) -> bool {
    let mut changed = false;
    if incoming.amplifier > current.amplifier {
        if is_shorter_duration(&incoming, current) {
            let old_hidden = current.hidden.take();
            let mut old = current.clone();
            old.hidden = old_hidden;
            current.hidden = Some(Box::new(old));
        }
        current.amplifier = incoming.amplifier;
        current.duration = incoming.duration;
        changed = true;
    } else if is_shorter_duration(current, &incoming) {
        if incoming.amplifier == current.amplifier {
            current.duration = incoming.duration;
            changed = true;
        } else if let Some(hidden) = current.hidden.as_deref_mut() {
            update_details(hidden, incoming.clone());
        } else {
            current.hidden = Some(Box::new(incoming.clone()));
        }
    }
    if incoming.ambient != current.ambient && (incoming.ambient || current.ambient) {
        current.ambient = incoming.ambient;
        changed = true;
    }
    if incoming.particles != current.particles {
        current.particles = incoming.particles;
        changed = true;
    }
    if incoming.icon != current.icon {
        current.icon = incoming.icon;
        changed = true;
    }
    changed
}

fn tick_details(details: &mut component_core::EffectDetails) {
    if let Some(hidden) = details.hidden.as_deref_mut() {
        tick_details(hidden);
    }
    if details.duration != -1 && details.duration > 0 {
        details.duration -= 1;
    }
}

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

    #[test]
    fn native_potion_registry_raw_ids_preserve_full_builtin_effect_details() {
        let speed = base_potion_effects(13).unwrap(); // minecraft:swiftness
        assert_eq!(speed, &[PotionEffectPrototype {
            effect_id: MOB_EFFECTS.id_of("speed").unwrap() as u32,
            duration: 3600,
            amplifier: 0,
        }]);
        let turtle = base_potion_effects(19).unwrap(); // minecraft:turtle_master
        assert_eq!(turtle.len(), 2);
        assert_eq!(turtle[0].effect_id, MOB_EFFECTS.id_of("slowness").unwrap() as u32);
        assert_eq!((turtle[0].duration, turtle[0].amplifier), (400, 3));
        assert_eq!(turtle[1].effect_id, MOB_EFFECTS.id_of("resistance").unwrap() as u32);
        assert_eq!((turtle[1].duration, turtle[1].amplifier), (400, 2));
        let healing = base_potion_effects(24).unwrap();
        assert_eq!(healing[0].effect_id, MOB_EFFECTS.id_of("instant_health").unwrap() as u32);
        assert_eq!((healing[0].duration, healing[0].amplifier), (1, 0));
        assert_eq!(base_potion_effects(46), None, "unknown raw IDs are not guessed as a built-in potion");
    }

    #[test]
    fn native_potion_duration_scaling_preserves_special_and_hidden_durations() {
        let details = component_core::EffectDetails {
            amplifier: 2, duration: 3, ambient: true, particles: false, icon: true,
            hidden: Some(Box::new(component_core::EffectDetails {
                amplifier: 0, duration: 17, ambient: false, particles: true, icon: false, hidden: None,
            })),
        };
        let half = with_scaled_duration(&details, 0.5);
        assert_eq!(half.duration, 1, "floor(1.5) is clamped to at least one tick");
        assert_eq!(half.hidden.as_deref().unwrap().duration, 17, "Native maps only the visible duration");
        assert_eq!(with_scaled_duration(&details, 0.0).duration, 1);
        let zero = component_core::EffectDetails { duration: 0, hidden: None, ..details.clone() };
        assert_eq!(with_scaled_duration(&zero, 4.0).duration, 0);
        let infinite = component_core::EffectDetails { duration: -1, hidden: None, ..details };
        assert_eq!(with_scaled_duration(&infinite, 0.25).duration, -1);
    }

    #[test]
    fn active_effects_merge_hidden_effect_and_expire_in_order() {
        let details = |amplifier, duration| component_core::EffectDetails {
            amplifier, duration, ambient: false, particles: true, icon: true, hidden: None,
        };
        let mut active = ActiveEffects::default();
        assert!(active.apply(ActiveEffect { id: 0, details: details(0, 100) }));
        assert!(active.apply(ActiveEffect { id: 0, details: details(1, 20) }));
        assert_eq!(active.get(0).unwrap().details.amplifier, 1);
        assert_eq!(active.get(0).unwrap().details.hidden.as_deref().unwrap().duration, 100);
        for _ in 0..20 { active.tick(); }
        assert_eq!(active.get(0).unwrap().details.amplifier, 0);
        assert_eq!(active.get(0).unwrap().details.duration, 80);
        assert_eq!(active.tick().len(), 1);
        assert_eq!(active.clear(), vec![0]);
        assert!(active.is_empty());
    }

    #[test]
    fn native_effect_update_handles_longer_weaker_and_infinite_durations() {
        let details = |amplifier, duration| component_core::EffectDetails {
            amplifier, duration, ambient: false, particles: true, icon: true, hidden: None,
        };
        let mut active = ActiveEffects::default();
        active.apply(ActiveEffect { id: 0, details: details(2, 20) });
        active.apply(ActiveEffect { id: 0, details: details(1, 100) });
        assert_eq!(active.get(0).unwrap().details.amplifier, 2);
        assert_eq!(active.get(0).unwrap().details.hidden.as_deref().unwrap().duration, 100);
        active.apply(ActiveEffect { id: 0, details: details(2, 120) });
        assert_eq!(active.get(0).unwrap().details.duration, 120);
        assert!(active.get(0).unwrap().details.hidden.is_some(), "equal amplifier refresh must preserve, not replace, hidden state");

        active.apply(ActiveEffect { id: 0, details: details(3, -1) });
        assert_eq!(active.get(0).unwrap().details.duration, -1);
        for _ in 0..130 { active.tick(); }
        assert_eq!(active.get(0).unwrap().details.duration, -1, "infinite effects remain active");

        let mut expired = details(0, -2);
        expired.hidden = Some(Box::new(details(0, 30)));
        active.apply(ActiveEffect { id: 1, details: expired });
        assert!(active.tick().contains(&(1, None)), "negative non-infinite durations expire");
        assert!(active.get(1).is_none());
    }
}
