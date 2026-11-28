// Generated from fixed Java 26.3 Potions.<clinit> native javap dump.
// potion raw IDs follow component_core::registry_context::POTION_NAMES; effect IDs follow MOB_EFFECT_NAMES.
// Native jar SHA256: a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6
use super::PotionEffectPrototype;

pub const POTION_EFFECTS_26_3: [&[PotionEffectPrototype]; 46] = [
    // raw potion id 0: water
    &[],
    // raw potion id 1: mundane
    &[],
    // raw potion id 2: thick
    &[],
    // raw potion id 3: awkward
    &[],
    // raw potion id 4: night_vision
    &[PotionEffectPrototype { effect_id: 15, duration: 3600, amplifier: 0 }],
    // raw potion id 5: long_night_vision
    &[PotionEffectPrototype { effect_id: 15, duration: 9600, amplifier: 0 }],
    // raw potion id 6: invisibility
    &[PotionEffectPrototype { effect_id: 13, duration: 3600, amplifier: 0 }],
    // raw potion id 7: long_invisibility
    &[PotionEffectPrototype { effect_id: 13, duration: 9600, amplifier: 0 }],
    // raw potion id 8: leaping
    &[PotionEffectPrototype { effect_id: 7, duration: 3600, amplifier: 0 }],
    // raw potion id 9: long_leaping
    &[PotionEffectPrototype { effect_id: 7, duration: 9600, amplifier: 0 }],
    // raw potion id 10: strong_leaping
    &[PotionEffectPrototype { effect_id: 7, duration: 1800, amplifier: 1 }],
    // raw potion id 11: fire_resistance
    &[PotionEffectPrototype { effect_id: 11, duration: 3600, amplifier: 0 }],
    // raw potion id 12: long_fire_resistance
    &[PotionEffectPrototype { effect_id: 11, duration: 9600, amplifier: 0 }],
    // raw potion id 13: swiftness
    &[PotionEffectPrototype { effect_id: 0, duration: 3600, amplifier: 0 }],
    // raw potion id 14: long_swiftness
    &[PotionEffectPrototype { effect_id: 0, duration: 9600, amplifier: 0 }],
    // raw potion id 15: strong_swiftness
    &[PotionEffectPrototype { effect_id: 0, duration: 1800, amplifier: 1 }],
    // raw potion id 16: slowness
    &[PotionEffectPrototype { effect_id: 1, duration: 1800, amplifier: 0 }],
    // raw potion id 17: long_slowness
    &[PotionEffectPrototype { effect_id: 1, duration: 4800, amplifier: 0 }],
    // raw potion id 18: strong_slowness
    &[PotionEffectPrototype { effect_id: 1, duration: 400, amplifier: 3 }],
    // raw potion id 19: turtle_master
    &[PotionEffectPrototype { effect_id: 1, duration: 400, amplifier: 3 }, PotionEffectPrototype { effect_id: 10, duration: 400, amplifier: 2 }],
    // raw potion id 20: long_turtle_master
    &[PotionEffectPrototype { effect_id: 1, duration: 800, amplifier: 3 }, PotionEffectPrototype { effect_id: 10, duration: 800, amplifier: 2 }],
    // raw potion id 21: strong_turtle_master
    &[PotionEffectPrototype { effect_id: 1, duration: 400, amplifier: 5 }, PotionEffectPrototype { effect_id: 10, duration: 400, amplifier: 3 }],
    // raw potion id 22: water_breathing
    &[PotionEffectPrototype { effect_id: 12, duration: 3600, amplifier: 0 }],
    // raw potion id 23: long_water_breathing
    &[PotionEffectPrototype { effect_id: 12, duration: 9600, amplifier: 0 }],
    // raw potion id 24: healing
    &[PotionEffectPrototype { effect_id: 5, duration: 1, amplifier: 0 }],
    // raw potion id 25: strong_healing
    &[PotionEffectPrototype { effect_id: 5, duration: 1, amplifier: 1 }],
    // raw potion id 26: harming
    &[PotionEffectPrototype { effect_id: 6, duration: 1, amplifier: 0 }],
    // raw potion id 27: strong_harming
    &[PotionEffectPrototype { effect_id: 6, duration: 1, amplifier: 1 }],
    // raw potion id 28: poison
    &[PotionEffectPrototype { effect_id: 18, duration: 900, amplifier: 0 }],
    // raw potion id 29: long_poison
    &[PotionEffectPrototype { effect_id: 18, duration: 1800, amplifier: 0 }],
    // raw potion id 30: strong_poison
    &[PotionEffectPrototype { effect_id: 18, duration: 432, amplifier: 1 }],
    // raw potion id 31: regeneration
    &[PotionEffectPrototype { effect_id: 9, duration: 900, amplifier: 0 }],
    // raw potion id 32: long_regeneration
    &[PotionEffectPrototype { effect_id: 9, duration: 1800, amplifier: 0 }],
    // raw potion id 33: strong_regeneration
    &[PotionEffectPrototype { effect_id: 9, duration: 450, amplifier: 1 }],
    // raw potion id 34: strength
    &[PotionEffectPrototype { effect_id: 4, duration: 3600, amplifier: 0 }],
    // raw potion id 35: long_strength
    &[PotionEffectPrototype { effect_id: 4, duration: 9600, amplifier: 0 }],
    // raw potion id 36: strong_strength
    &[PotionEffectPrototype { effect_id: 4, duration: 1800, amplifier: 1 }],
    // raw potion id 37: weakness
    &[PotionEffectPrototype { effect_id: 17, duration: 1800, amplifier: 0 }],
    // raw potion id 38: long_weakness
    &[PotionEffectPrototype { effect_id: 17, duration: 4800, amplifier: 0 }],
    // raw potion id 39: luck
    &[PotionEffectPrototype { effect_id: 25, duration: 6000, amplifier: 0 }],
    // raw potion id 40: slow_falling
    &[PotionEffectPrototype { effect_id: 27, duration: 1800, amplifier: 0 }],
    // raw potion id 41: long_slow_falling
    &[PotionEffectPrototype { effect_id: 27, duration: 4800, amplifier: 0 }],
    // raw potion id 42: wind_charged
    &[PotionEffectPrototype { effect_id: 35, duration: 3600, amplifier: 0 }],
    // raw potion id 43: weaving
    &[PotionEffectPrototype { effect_id: 36, duration: 3600, amplifier: 0 }],
    // raw potion id 44: oozing
    &[PotionEffectPrototype { effect_id: 37, duration: 3600, amplifier: 0 }],
    // raw potion id 45: infested
    &[PotionEffectPrototype { effect_id: 38, duration: 3600, amplifier: 0 }],
];
