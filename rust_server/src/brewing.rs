//! Java 26.3 brewing stand runtime, backed only by the pinned local registry.
//! The 279 vanilla recipes are 63 base transitions shared by all three
//! containers, plus 45 gunpowder and 45 dragon-breath conversions.
//! Fuel/component resolution and item-template remainders are injected so the
//! runtime does not depend on jar files or an unimplemented component codec.

use std::collections::BTreeSet;

use component_core::component_ids::{BREWING_FUEL, POTION_CONTENTS};
use component_core::{Patch, PotionContents, Value};

use crate::inventory::Stack;

pub const MENU_TYPE_ID: u32 = 11;
pub const SLOT_COUNT: usize = 5;
pub const SLOT_POTION_START: i16 = 0;
pub const SLOT_POTION_END: i16 = 2;
pub const SLOT_INGREDIENT: i16 = 3;
pub const SLOT_FUEL: i16 = 4;
pub const DATA_BREW_TIME: u16 = 0;
pub const DATA_FUEL_USES: u16 = 1;
pub const DATA_TOTAL_BREW_TIME: u16 = 2;
pub const DATA_TOTAL_FUEL_USES: u16 = 3;
pub const DATA_COUNT: usize = 4;
pub const BREWING_TICKS: i32 = 400;
pub const DEFAULT_FUEL_USES: i32 = 20;
pub const DEFAULT_TOTAL_BREW_TIME: i32 = 400;
pub const LEVEL_EVENT_BREWING_STAND_BREW: u32 = 1035;
pub const BASE_RECIPE_COUNT: usize = 63;
pub const CONVERTIBLE_POTION_COUNT: usize = 45;
pub const VANILLA_RECIPE_COUNT: usize = BASE_RECIPE_COUNT * 3 + CONVERTIBLE_POTION_COUNT * 2;
pub const SLOTS_FOR_UP: &[i16] = &[SLOT_INGREDIENT];
pub const SLOTS_FOR_DOWN: &[i16] = &[SLOT_POTION_START, 1, 2, SLOT_INGREDIENT];
pub const SLOTS_FOR_SIDES: &[i16] = &[SLOT_POTION_START, 1, 2, SLOT_FUEL];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BrewingStandKey {
    pub dim: u8,
    pub pos: (i32, i32, i32),
}

impl BrewingStandKey {
    pub const OVERWORLD: u8 = 0;

    pub fn new(pos: (i32, i32, i32)) -> Self {
        Self { dim: Self::OVERWORLD, pos }
    }

    pub fn of(dim: u8, pos: (i32, i32, i32)) -> Self {
        Self { dim, pos }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationFace {
    Up,
    Down,
    Side,
}

impl AutomationFace {
    pub fn slots(self) -> &'static [i16] {
        match self {
            Self::Up => SLOTS_FOR_UP,
            Self::Down => SLOTS_FOR_DOWN,
            Self::Side => SLOTS_FOR_SIDES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PotionContainer {
    Potion,
    Splash,
    Lingering,
}

impl PotionContainer {
    pub fn item_name(self) -> &'static str {
        match self {
            Self::Potion => "potion",
            Self::Splash => "splash_potion",
            Self::Lingering => "lingering_potion",
        }
    }

    pub fn item_id(self) -> Option<u32> {
        item_id(self.item_name())
    }

    pub fn of_item(item: u32) -> Option<Self> {
        match item_name(item)? {
            "potion" => Some(Self::Potion),
            "splash_potion" => Some(Self::Splash),
            "lingering_potion" => Some(Self::Lingering),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reagent {
    BlazePowder,
    BreezeRod,
    Cobweb,
    DragonBreath,
    FermentedSpiderEye,
    GhastTear,
    GlisteringMelonSlice,
    GlowstoneDust,
    GoldenCarrot,
    Gunpowder,
    MagmaCream,
    NetherWart,
    PhantomMembrane,
    Pufferfish,
    RabbitFoot,
    Redstone,
    SlimeBlock,
    SpiderEye,
    Stone,
    Sugar,
    TurtleHelmet,
}

impl Reagent {
    pub const ALL: &'static [Self] = &[
        Self::BlazePowder,
        Self::BreezeRod,
        Self::Cobweb,
        Self::DragonBreath,
        Self::FermentedSpiderEye,
        Self::GhastTear,
        Self::GlisteringMelonSlice,
        Self::GlowstoneDust,
        Self::GoldenCarrot,
        Self::Gunpowder,
        Self::MagmaCream,
        Self::NetherWart,
        Self::PhantomMembrane,
        Self::Pufferfish,
        Self::RabbitFoot,
        Self::Redstone,
        Self::SlimeBlock,
        Self::SpiderEye,
        Self::Stone,
        Self::Sugar,
        Self::TurtleHelmet,
    ];

    pub fn item_name(self) -> &'static str {
        match self {
            Self::BlazePowder => "blaze_powder",
            Self::BreezeRod => "breeze_rod",
            Self::Cobweb => "cobweb",
            Self::DragonBreath => "dragon_breath",
            Self::FermentedSpiderEye => "fermented_spider_eye",
            Self::GhastTear => "ghast_tear",
            Self::GlisteringMelonSlice => "glistering_melon_slice",
            Self::GlowstoneDust => "glowstone_dust",
            Self::GoldenCarrot => "golden_carrot",
            Self::Gunpowder => "gunpowder",
            Self::MagmaCream => "magma_cream",
            Self::NetherWart => "nether_wart",
            Self::PhantomMembrane => "phantom_membrane",
            Self::Pufferfish => "pufferfish",
            Self::RabbitFoot => "rabbit_foot",
            Self::Redstone => "redstone",
            Self::SlimeBlock => "slime_block",
            Self::SpiderEye => "spider_eye",
            Self::Stone => "stone",
            Self::Sugar => "sugar",
            Self::TurtleHelmet => "turtle_helmet",
        }
    }

    fn of_item(item: u32) -> Option<Self> {
        let name = item_name(item)?;
        Self::ALL.into_iter().copied().find(|reagent| reagent.item_name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseRecipe {
    pub input: u32,
    pub reagent: Reagent,
    pub output: u32,
}

const BASE_RECIPES: &[BaseRecipe] = &[
    BaseRecipe { input: 3, reagent: Reagent::BlazePowder, output: 34 },
    BaseRecipe { input: 3, reagent: Reagent::BreezeRod, output: 42 },
    BaseRecipe { input: 3, reagent: Reagent::Cobweb, output: 43 },
    BaseRecipe { input: 3, reagent: Reagent::GhastTear, output: 31 },
    BaseRecipe { input: 3, reagent: Reagent::GlisteringMelonSlice, output: 24 },
    BaseRecipe { input: 3, reagent: Reagent::GoldenCarrot, output: 4 },
    BaseRecipe { input: 3, reagent: Reagent::MagmaCream, output: 11 },
    BaseRecipe { input: 3, reagent: Reagent::PhantomMembrane, output: 40 },
    BaseRecipe { input: 3, reagent: Reagent::Pufferfish, output: 22 },
    BaseRecipe { input: 3, reagent: Reagent::RabbitFoot, output: 8 },
    BaseRecipe { input: 3, reagent: Reagent::SlimeBlock, output: 44 },
    BaseRecipe { input: 3, reagent: Reagent::SpiderEye, output: 28 },
    BaseRecipe { input: 3, reagent: Reagent::Stone, output: 45 },
    BaseRecipe { input: 3, reagent: Reagent::Sugar, output: 13 },
    BaseRecipe { input: 3, reagent: Reagent::TurtleHelmet, output: 19 },
    BaseRecipe { input: 11, reagent: Reagent::Redstone, output: 12 },
    BaseRecipe { input: 26, reagent: Reagent::GlowstoneDust, output: 27 },
    BaseRecipe { input: 24, reagent: Reagent::FermentedSpiderEye, output: 26 },
    BaseRecipe { input: 24, reagent: Reagent::GlowstoneDust, output: 25 },
    BaseRecipe { input: 6, reagent: Reagent::Redstone, output: 7 },
    BaseRecipe { input: 8, reagent: Reagent::FermentedSpiderEye, output: 16 },
    BaseRecipe { input: 8, reagent: Reagent::GlowstoneDust, output: 10 },
    BaseRecipe { input: 8, reagent: Reagent::Redstone, output: 9 },
    BaseRecipe { input: 9, reagent: Reagent::FermentedSpiderEye, output: 17 },
    BaseRecipe { input: 5, reagent: Reagent::FermentedSpiderEye, output: 7 },
    BaseRecipe { input: 29, reagent: Reagent::FermentedSpiderEye, output: 26 },
    BaseRecipe { input: 14, reagent: Reagent::FermentedSpiderEye, output: 17 },
    BaseRecipe { input: 4, reagent: Reagent::FermentedSpiderEye, output: 6 },
    BaseRecipe { input: 4, reagent: Reagent::Redstone, output: 5 },
    BaseRecipe { input: 28, reagent: Reagent::FermentedSpiderEye, output: 26 },
    BaseRecipe { input: 28, reagent: Reagent::GlowstoneDust, output: 30 },
    BaseRecipe { input: 28, reagent: Reagent::Redstone, output: 29 },
    BaseRecipe { input: 31, reagent: Reagent::GlowstoneDust, output: 33 },
    BaseRecipe { input: 31, reagent: Reagent::Redstone, output: 32 },
    BaseRecipe { input: 40, reagent: Reagent::Redstone, output: 41 },
    BaseRecipe { input: 16, reagent: Reagent::GlowstoneDust, output: 18 },
    BaseRecipe { input: 16, reagent: Reagent::Redstone, output: 17 },
    BaseRecipe { input: 34, reagent: Reagent::GlowstoneDust, output: 36 },
    BaseRecipe { input: 34, reagent: Reagent::Redstone, output: 35 },
    BaseRecipe { input: 25, reagent: Reagent::FermentedSpiderEye, output: 27 },
    BaseRecipe { input: 30, reagent: Reagent::FermentedSpiderEye, output: 27 },
    BaseRecipe { input: 13, reagent: Reagent::FermentedSpiderEye, output: 16 },
    BaseRecipe { input: 13, reagent: Reagent::GlowstoneDust, output: 15 },
    BaseRecipe { input: 13, reagent: Reagent::Redstone, output: 14 },
    BaseRecipe { input: 19, reagent: Reagent::GlowstoneDust, output: 21 },
    BaseRecipe { input: 19, reagent: Reagent::Redstone, output: 20 },
    BaseRecipe { input: 0, reagent: Reagent::BlazePowder, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::BreezeRod, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::Cobweb, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::FermentedSpiderEye, output: 37 },
    BaseRecipe { input: 0, reagent: Reagent::GhastTear, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::GlisteringMelonSlice, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::GlowstoneDust, output: 2 },
    BaseRecipe { input: 0, reagent: Reagent::MagmaCream, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::NetherWart, output: 3 },
    BaseRecipe { input: 0, reagent: Reagent::RabbitFoot, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::Redstone, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::SlimeBlock, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::SpiderEye, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::Stone, output: 1 },
    BaseRecipe { input: 0, reagent: Reagent::Sugar, output: 1 },
    BaseRecipe { input: 22, reagent: Reagent::Redstone, output: 23 },
    BaseRecipe { input: 37, reagent: Reagent::Redstone, output: 38 },
];

const CONVERTIBLE_POTIONS: &[u32] = &[
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
    23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 40, 41, 42, 43, 44, 45,
];

const POTION_NAMES: &[&str] = &[
    "water", "mundane", "thick", "awkward", "night_vision", "long_night_vision",
    "invisibility", "long_invisibility", "leaping", "long_leaping", "strong_leaping",
    "fire_resistance", "long_fire_resistance", "swiftness", "long_swiftness", "strong_swiftness",
    "slowness", "long_slowness", "strong_slowness", "turtle_master", "long_turtle_master",
    "strong_turtle_master", "water_breathing", "long_water_breathing", "healing", "strong_healing",
    "harming", "strong_harming", "poison", "long_poison", "strong_poison", "regeneration",
    "long_regeneration", "strong_regeneration", "strength", "long_strength", "strong_strength",
    "weakness", "long_weakness", "luck", "slow_falling", "long_slow_falling", "wind_charged",
    "weaving", "oozing", "infested",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrewingRecipeMatch {
    pub input_container: PotionContainer,
    pub output_container: PotionContainer,
    pub input_potion: u32,
    pub output_potion: u32,
}

impl BrewingRecipeMatch {
    pub fn assemble(self) -> Option<Stack> {
        let mut patch = Patch::default();
        patch.set(POTION_CONTENTS, Value::Potion(PotionContents {
            potion: Some(self.output_potion),
            color: None,
            effects: Vec::new(),
            name: None,
        }));
        Some(Stack::with_patch(self.output_container.item_id()?, 1, patch))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrewingFuel {
    pub uses: i32,
    pub speed_multiplier: f32,
}

pub trait BrewingResolver {
    fn brewing_fuel(&self, stack: &Stack) -> Option<BrewingFuel>;
    fn crafting_remainder(&self, item: u32) -> Option<Stack>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VanillaBrewingResolver;

impl BrewingResolver for VanillaBrewingResolver {
    fn brewing_fuel(&self, stack: &Stack) -> Option<BrewingFuel> {
        if stack.is_empty() || item_name(stack.item?) != Some("blaze_powder") {
            return None;
        }
        if crate::inventory::component_patch(stack).removed.contains(&BREWING_FUEL) {
            return None;
        }
        Some(BrewingFuel { uses: DEFAULT_FUEL_USES, speed_multiplier: 1.0 })
    }

    fn crafting_remainder(&self, _item: u32) -> Option<Stack> {
        None
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrewingEvent {
    pub slots_changed: bool,
    pub changed_slots: u8,
    pub state_changed: bool,
    pub produced: bool,
    pub brewing_sound: bool,
    pub bottle_state_changed: bool,
    pub remainder: Option<Stack>,
    pub extra_remainders: Vec<Stack>,
}

impl BrewingEvent {
    fn slot_changed(&mut self, slot: usize, before: &Stack, after: &Stack) {
        if before != after {
            self.slots_changed = true;
            self.changed_slots |= 1 << slot;
        }
    }

    fn push_remainder(&mut self, stack: Stack) {
        if stack.is_empty() {
            return;
        }
        if self.remainder.is_none() {
            self.remainder = Some(stack);
        } else {
            self.extra_remainders.push(stack);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrewingStandRuntime {
    pub slots: [Stack; SLOT_COUNT],
    pub brew_time: i32,
    pub total_brew_time: i32,
    pub fuel: i32,
    pub total_fuel: i32,
    pub speed_multiplier: f32,
    active_ingredient: Option<u32>,
    last_bottle_state: [bool; 3],
}

impl Default for BrewingStandRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl BrewingStandRuntime {
    pub fn new() -> Self {
        Self {
            slots: [Stack::EMPTY; SLOT_COUNT],
            brew_time: 0,
            total_brew_time: 0,
            fuel: 0,
            total_fuel: 0,
            speed_multiplier: 1.0,
            active_ingredient: None,
            last_bottle_state: [false; 3],
        }
    }

    pub fn set_slot(&mut self, slot: i16, stack: Stack) -> bool {
        let Some(target) = slot_index(slot) else { return false };
        let changed = self.slots[target] != stack;
        self.slots[target] = stack;
        changed
    }

    pub fn menu_stack(&self, slot: i16) -> Option<Stack> {
        slot_index(slot).map(|index| self.slots[index].clone())
    }

    pub fn max_stack_size(&self, slot: i16, stack: &Stack) -> Option<u32> {
        slot_index(slot)?;
        Some(if (SLOT_POTION_START..=SLOT_POTION_END).contains(&slot) {
            1
        } else {
            stack.max_stack_size()
        })
    }

    pub fn can_place_item(&self, slot: i16, stack: &Stack) -> bool {
        self.can_place_item_with(slot, stack, &VanillaBrewingResolver)
    }

    /// Combined menu/container admission. Stack count is intentionally not a
    /// placement predicate: `Slot.mayPlace` receives the whole cursor stack.
    pub fn can_place_item_with<R: BrewingResolver + ?Sized>(
        &self,
        slot: i16,
        stack: &Stack,
        resolver: &R,
    ) -> bool {
        if slot_index(slot).is_none() {
            return false;
        }
        if stack.is_empty() {
            return false;
        }
        match slot {
            SLOT_POTION_START..=SLOT_POTION_END => is_potion_input(stack),
            SLOT_INGREDIENT => is_brewing_reagent(stack),
            SLOT_FUEL => resolver.brewing_fuel(stack).is_some(),
            _ => false,
        }
    }

    pub fn can_take_item_through_face(&self, slot: i16, stack: &Stack) -> bool {
        if slot == SLOT_INGREDIENT {
            stack.item.and_then(item_name) == Some("glass_bottle")
        } else {
            slot_index(slot).is_some()
        }
    }

    pub fn is_brewable(&self) -> bool {
        let ingredient = &self.slots[SLOT_INGREDIENT as usize];
        if !is_brewing_reagent(ingredient) {
            return false;
        }
        self.slots[..3].iter().any(|container| recipe_for(container, ingredient).is_some())
    }

    pub fn bottle_state(&self) -> [bool; 3] {
        std::array::from_fn(|index| !self.slots[index].is_empty())
    }

    pub fn properties(&self) -> [u16; 4] {
        [
            self.brew_time.max(0) as u16,
            self.fuel.max(0) as u16,
            self.total_brew_time.max(0) as u16,
            self.total_fuel.max(0) as u16,
        ]
    }

    pub fn tick(&mut self) -> BrewingEvent {
        self.tick_with(&VanillaBrewingResolver)
    }

    pub fn tick_with<R: BrewingResolver + ?Sized>(&mut self, resolver: &R) -> BrewingEvent {
        let mut event = BrewingEvent::default();
        let fuel_slot = SLOT_FUEL as usize;
        let fuel = self.slots[fuel_slot].clone();
        if self.fuel <= 0 && !fuel.is_empty() {
            if let Some(data) = resolver.brewing_fuel(&fuel) {
                self.fuel = data.uses;
                self.total_fuel = data.uses;
                self.speed_multiplier = data.speed_multiplier;
                self.consume_one(fuel_slot, &fuel, resolver, &mut event);
                event.state_changed = true;
            }
        }

        let brewable = self.is_brewable();
        let ingredient_slot = SLOT_INGREDIENT as usize;
        let ingredient = self.slots[ingredient_slot].clone();
        if self.brew_time > 0 {
            self.brew_time -= 1;
            if self.brew_time == 0 && brewable {
                self.do_brew(resolver, &mut event);
            } else if !brewable || ingredient.item != self.active_ingredient {
                self.brew_time = 0;
            }
            event.state_changed = true;
        } else if brewable && self.fuel > 0 {
            let speed = if self.speed_multiplier > 0.0 {
                self.speed_multiplier
            } else {
                1.0
            };
            self.fuel -= 1;
            self.brew_time = (BREWING_TICKS as f32 / speed).ceil()
                .clamp(0.0, i32::MAX as f32) as i32;
            self.total_brew_time = self.brew_time;
            self.active_ingredient = ingredient.item;
            event.state_changed = true;
        }

        let bottles = self.bottle_state();
        if bottles != self.last_bottle_state {
            self.last_bottle_state = bottles;
            event.bottle_state_changed = true;
        }
        event
    }

    fn consume_one<R: BrewingResolver + ?Sized>(
        &mut self,
        slot: usize,
        before: &Stack,
        resolver: &R,
        event: &mut BrewingEvent,
    ) {
        let mut remaining = before.with_count(before.count().saturating_sub(1));
        if let Some(item) = before.item {
            if let Some(remainder) = resolver.crafting_remainder(item) {
                if remaining.is_empty() {
                    remaining = remainder;
                } else {
                    event.push_remainder(remainder);
                }
            }
        }
        self.slots[slot] = remaining;
        event.slot_changed(slot, before, &self.slots[slot]);
    }

    fn do_brew<R: BrewingResolver + ?Sized>(
        &mut self,
        resolver: &R,
        event: &mut BrewingEvent,
    ) {
        let ingredient = self.slots[SLOT_INGREDIENT as usize].clone();
        for slot in 0..3 {
            let container = self.slots[slot].clone();
            let output = recipe_for(&container, &ingredient)
                .and_then(BrewingRecipeMatch::assemble)
                .unwrap_or(container.clone());
            self.slots[slot] = output;
            event.slot_changed(slot, &container, &self.slots[slot]);
        }
        self.consume_one(SLOT_INGREDIENT as usize, &ingredient, resolver, event);
        event.produced = true;
        event.brewing_sound = true;
    }
}

pub fn base_recipes() -> &'static [BaseRecipe] {
    BASE_RECIPES
}

pub fn potion_name(id: u32) -> Option<&'static str> {
    POTION_NAMES.get(id as usize).copied()
}

pub fn potion_id(name: &str) -> Option<u32> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    POTION_NAMES.iter().position(|candidate| *candidate == name).map(|id| id as u32)
}

pub fn potion_contents(stack: &Stack) -> Option<PotionContents> {
    let patch = crate::inventory::component_patch(stack);
    let prototype = component_core::prototypes::item(stack.item?)?;
    match patch.effective_from(POTION_CONTENTS, prototype)? {
        Value::Potion(contents) => Some(contents.clone()),
        _ => None,
    }
}

pub fn is_potion_input(stack: &Stack) -> bool {
    if stack.is_empty() {
        return false;
    }
    matches!(stack.item.and_then(item_name), Some("potion" | "splash_potion" | "lingering_potion" | "glass_bottle"))
}

pub fn is_brewing_reagent(stack: &Stack) -> bool {
    stack.item.and_then(Reagent::of_item).is_some()
}

pub fn recipe_for(container: &Stack, reagent: &Stack) -> Option<BrewingRecipeMatch> {
    let container_kind = PotionContainer::of_item(container.item?)?;
    let contents = potion_contents(container)?;
    let input_potion = contents.potion?;
    let reagent_kind = Reagent::of_item(reagent.item?)?;
    let (output_container, output_potion) = match reagent_kind {
        Reagent::Gunpowder if container_kind == PotionContainer::Potion => {
            (PotionContainer::Splash, input_potion)
        }
        Reagent::DragonBreath if container_kind == PotionContainer::Splash => {
            (PotionContainer::Lingering, input_potion)
        }
        Reagent::Gunpowder | Reagent::DragonBreath => return None,
        _ => {
            let recipe = BASE_RECIPES.iter().find(|recipe| {
                recipe.input == input_potion && recipe.reagent == reagent_kind
            })?;
            (container_kind, recipe.output)
        }
    };
    if matches!(reagent_kind, Reagent::Gunpowder | Reagent::DragonBreath)
        && !CONVERTIBLE_POTIONS.contains(&input_potion)
    {
        return None;
    }
    Some(BrewingRecipeMatch {
        input_container: container_kind,
        output_container,
        input_potion,
        output_potion,
    })
}

pub fn encode_container_set_data(container_id: u32, property: u16, value: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    crate::protocol::write_varint(&mut out, container_id);
    out.extend_from_slice(&property.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
    out
}

pub fn brewing_to_nbt_with_context(
    entries: &[(BrewingStandKey, BrewingStandRuntime)],
    context: &impl component_core::value_hash::RegistryNames,
) -> Result<crate::nbt::Compound, String> {
    use crate::nbt::Tag;
    let mut root = crate::nbt::Compound::new();
    let mut list = Vec::with_capacity(entries.len());
    for (key, runtime) in entries {
        let mut compound = crate::nbt::Compound::new();
        compound.put_byte("Dim", key.dim as i8);
        compound.put_int("X", key.pos.0);
        compound.put_int("Y", key.pos.1);
        compound.put_int("Z", key.pos.2);
        compound.put_string("Id", "minecraft:brewing_stand");
        compound.put_int("BrewTime", runtime.brew_time);
        compound.put_int("total_brew_time", runtime.total_brew_time);
        compound.put_int("Fuel", runtime.fuel);
        compound.put_int("total_fuel", runtime.total_fuel);
        compound.put_float("speed_multiplier", runtime.speed_multiplier);
        let mut items = Vec::new();
        for (slot, stack) in runtime.slots.iter().enumerate() {
            if stack.is_empty() {
                continue;
            }
            let mut item = crate::nbt::Compound::new();
            item.put_byte("Slot", slot as i8);
            item.put_int("Id", stack.item.unwrap_or(0) as i32);
            item.put_int("Count", stack.count as i32);
            item.put_int("Damage", stack.raw_damage() as i32);
            item.put_int("RepairCost", stack.repair_cost());
            if let Some(components) = crate::inventory::components_to_nbt(stack, context)? {
                item.put_compound("components", components);
            }
            items.push(Tag::Compound(item));
        }
        compound.put_list("Items", items);
        list.push(Tag::Compound(compound));
    }
    root.put_list("BrewingStands", list);
    Ok(root)
}

pub fn brewing_from_nbt_with_context(
    root: &crate::nbt::Compound,
    context: &impl component_core::persistent::RegistryIds,
) -> Result<Vec<(BrewingStandKey, BrewingStandRuntime)>, String> {
    use crate::nbt::Tag;
    let Some(list) = root.get_list("BrewingStands") else {
        if root.get("BrewingStands").is_some() {
            return Err("BrewingStands must be a list".into());
        }
        return Ok(Vec::new());
    };
    let mut output = Vec::with_capacity(list.len());
    let mut keys = BTreeSet::new();
    for tag in list {
        let Tag::Compound(compound) = tag else {
            return Err("brewing stand entry must be a compound".into());
        };
        if compound.get_string("Id").unwrap_or("minecraft:brewing_stand") != "minecraft:brewing_stand" {
            return Err("unsupported persisted brewing stand id".into());
        }
        let key = BrewingStandKey::of(
            compound.get_byte("Dim").unwrap_or(0) as u8,
            (
                compound.get_int_or("X", 0),
                compound.get_int_or("Y", 0),
                compound.get_int_or("Z", 0),
            ),
        );
        if !keys.insert(key) {
            return Err("duplicate brewing stand position".into());
        }
        let mut runtime = BrewingStandRuntime::new();
        let mut slots = BTreeSet::new();
        for item_tag in compound.get_list("Items").cloned().unwrap_or_default() {
            let Tag::Compound(item) = item_tag else {
                return Err("brewing stand item must be a compound".into());
            };
            let item_id = item.get_int_or("Id", 0);
            let count = item.get_int_or("Count", 0);
            if item_id <= 0 || count <= 0 {
                continue;
            }
            if item_id as usize >= crate::items::item_registry().len() || count > 99 {
                return Err("unsupported brewing stand item id/count".into());
            }
            let slot = item.get_byte("Slot").unwrap_or(SLOT_POTION_START as i8) as i16;
            let Some(index) = slot_index(slot) else {
                return Err("unsupported brewing stand slot".into());
            };
            if !slots.insert(slot) {
                return Err("duplicate brewing stand slot".into());
            }
            let mut stack = Stack::damaged(
                item_id as u32,
                count as u32,
                item.get_int_or("Damage", 0).max(0) as u32,
            );
            stack.set_repair_cost(item.get_int_or("RepairCost", 0).max(0));
            if let Some(tag) = item.get("components") {
                let Tag::Compound(components) = tag else {
                    return Err("brewing stand item components must be a compound".into());
                };
                crate::inventory::apply_components_nbt(&mut stack, components, context)?;
            }
            crate::inventory::validate_persistent_stack(&stack)?;
            runtime.slots[index] = stack;
        }
        runtime.brew_time = compound.get_int_or("BrewTime", 0);
        runtime.total_brew_time = compound.get_int_or("total_brew_time", DEFAULT_TOTAL_BREW_TIME);
        runtime.fuel = compound.get_int_or("Fuel", 0);
        runtime.total_fuel = compound.get_int_or("total_fuel", DEFAULT_FUEL_USES);
        runtime.speed_multiplier = compound.get_float("speed_multiplier").unwrap_or(1.0);
        if runtime.brew_time > 0 {
            runtime.active_ingredient = runtime.slots[SLOT_INGREDIENT as usize].item;
        }
        runtime.last_bottle_state = runtime.bottle_state();
        output.push((key, runtime));
    }
    Ok(output)
}

fn slot_index(slot: i16) -> Option<usize> {
    (0..SLOT_COUNT as i16).contains(&slot).then_some(slot as usize)
}

fn item_id(name: &str) -> Option<u32> {
    crate::items::item_registry().id_of(name).map(|id| id as u32)
}

fn item_name(item: u32) -> Option<&'static str> {
    crate::items::item_registry().name_of(item as usize)
}

#[cfg(test)]
pub fn brewing_to_nbt(entries: &[(BrewingStandKey, BrewingStandRuntime)]) -> crate::nbt::Compound {
    brewing_to_nbt_with_context(
        entries,
        &component_core::registry_context::RegistryContext::default(),
    )
    .expect("test brewing components")
}

#[cfg(test)]
pub fn brewing_from_nbt(root: &crate::nbt::Compound) -> Result<Vec<(BrewingStandKey, BrewingStandRuntime)>, String> {
    brewing_from_nbt_with_context(root, &component_core::registry_context::RegistryContext::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use component_core::EffectDetails;

    fn id(name: &str) -> u32 {
        item_id(name).unwrap_or_else(|| panic!("missing pinned item {name}"))
    }

    fn stack(name: &str, count: u32) -> Stack {
        Stack::of(id(name), count)
    }

    fn potion(kind: PotionContainer, potion: u32) -> Stack {
        let mut patch = Patch::default();
        patch.set(POTION_CONTENTS, Value::Potion(PotionContents {
            potion: Some(potion),
            color: None,
            effects: Vec::new(),
            name: None,
        }));
        Stack::with_patch(kind.item_id().unwrap(), 1, patch)
    }

    fn ready(input: u32, reagent: &str) -> BrewingStandRuntime {
        let mut runtime = BrewingStandRuntime::new();
        runtime.set_slot(SLOT_POTION_START, potion(PotionContainer::Potion, input));
        runtime.set_slot(SLOT_INGREDIENT, stack(reagent, 1));
        runtime.set_slot(SLOT_FUEL, stack("blaze_powder", 1));
        runtime
    }

    fn finish(runtime: &mut BrewingStandRuntime) -> BrewingEvent {
        let mut last = BrewingEvent::default();
        for _ in 0..=BREWING_TICKS {
            last = runtime.tick();
        }
        last
    }

    #[test]
    fn recipe_inventory_is_complete_and_unique() {
        assert_eq!(BASE_RECIPES.len(), BASE_RECIPE_COUNT);
        assert_eq!(CONVERTIBLE_POTIONS.len(), CONVERTIBLE_POTION_COUNT);
        assert_eq!(VANILLA_RECIPE_COUNT, 279);
        let mut recipes = BTreeSet::new();
        for recipe in BASE_RECIPES {
            for kind in [PotionContainer::Potion, PotionContainer::Splash, PotionContainer::Lingering] {
                assert!(recipes.insert((kind, recipe.input, recipe.reagent, recipe.output)));
            }
        }
        for &potion in CONVERTIBLE_POTIONS {
            assert!(recipes.insert((PotionContainer::Potion, potion, Reagent::Gunpowder, potion)));
            assert!(recipes.insert((PotionContainer::Splash, potion, Reagent::DragonBreath, potion)));
        }
        assert_eq!(recipes.len(), VANILLA_RECIPE_COUNT);
        let used: BTreeSet<_> = BASE_RECIPES.iter().map(|recipe| recipe.reagent).collect();
        assert_eq!(used.len(), Reagent::ALL.len() - 2);
        assert!(!CONVERTIBLE_POTIONS.contains(&39), "luck has no gunpowder recipe");
    }

    #[test]
    fn every_base_transition_matches_in_all_three_containers() {
        let expected: &[(u32, Reagent, u32)] = &[
            (3, Reagent::BlazePowder, 34), (3, Reagent::BreezeRod, 42),
            (3, Reagent::Cobweb, 43), (3, Reagent::GhastTear, 31),
            (3, Reagent::GlisteringMelonSlice, 24), (3, Reagent::GoldenCarrot, 4),
            (3, Reagent::MagmaCream, 11), (3, Reagent::PhantomMembrane, 40),
            (3, Reagent::Pufferfish, 22), (3, Reagent::RabbitFoot, 8),
            (3, Reagent::SlimeBlock, 44), (3, Reagent::SpiderEye, 28),
            (3, Reagent::Stone, 45), (3, Reagent::Sugar, 13),
            (3, Reagent::TurtleHelmet, 19), (11, Reagent::Redstone, 12),
            (26, Reagent::GlowstoneDust, 27), (24, Reagent::FermentedSpiderEye, 26),
            (24, Reagent::GlowstoneDust, 25), (6, Reagent::Redstone, 7),
            (8, Reagent::FermentedSpiderEye, 16), (8, Reagent::GlowstoneDust, 10),
            (8, Reagent::Redstone, 9), (9, Reagent::FermentedSpiderEye, 17),
            (5, Reagent::FermentedSpiderEye, 7), (29, Reagent::FermentedSpiderEye, 26),
            (14, Reagent::FermentedSpiderEye, 17), (4, Reagent::FermentedSpiderEye, 6),
            (4, Reagent::Redstone, 5), (28, Reagent::FermentedSpiderEye, 26),
            (28, Reagent::GlowstoneDust, 30), (28, Reagent::Redstone, 29),
            (31, Reagent::GlowstoneDust, 33), (31, Reagent::Redstone, 32),
            (40, Reagent::Redstone, 41), (16, Reagent::GlowstoneDust, 18),
            (16, Reagent::Redstone, 17), (34, Reagent::GlowstoneDust, 36),
            (34, Reagent::Redstone, 35), (25, Reagent::FermentedSpiderEye, 27),
            (30, Reagent::FermentedSpiderEye, 27), (13, Reagent::FermentedSpiderEye, 16),
            (13, Reagent::GlowstoneDust, 15), (13, Reagent::Redstone, 14),
            (19, Reagent::GlowstoneDust, 21), (19, Reagent::Redstone, 20),
            (0, Reagent::BlazePowder, 1), (0, Reagent::BreezeRod, 1),
            (0, Reagent::Cobweb, 1), (0, Reagent::FermentedSpiderEye, 37),
            (0, Reagent::GhastTear, 1), (0, Reagent::GlisteringMelonSlice, 1),
            (0, Reagent::GlowstoneDust, 2), (0, Reagent::MagmaCream, 1),
            (0, Reagent::NetherWart, 3), (0, Reagent::RabbitFoot, 1),
            (0, Reagent::Redstone, 1), (0, Reagent::SlimeBlock, 1),
            (0, Reagent::SpiderEye, 1), (0, Reagent::Stone, 1),
            (0, Reagent::Sugar, 1), (22, Reagent::Redstone, 23),
            (37, Reagent::Redstone, 38),
        ];
        assert_eq!(expected.len(), BASE_RECIPE_COUNT);
        for &(input, reagent, output) in expected {
            for kind in [PotionContainer::Potion, PotionContainer::Splash, PotionContainer::Lingering] {
                let matched = recipe_for(&potion(kind, input), &stack(reagent.item_name(), 1))
                    .unwrap_or_else(|| panic!("missing {} + {}", potion_name(input).unwrap(), reagent.item_name()));
                assert_eq!(matched.output_container, kind);
                assert_eq!(matched.output_potion, output);
                let assembled = matched.assemble().unwrap();
                assert_eq!(potion_contents(&assembled).unwrap().potion, Some(output));
            }
        }
    }

    #[test]
    fn all_45_gunpowder_and_dragon_breath_conversions_match() {
        let expected = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
            21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 40, 41,
            42, 43, 44, 45,
        ];
        assert_eq!(CONVERTIBLE_POTIONS, expected);
        for input in expected {
            let gunpowder = recipe_for(&potion(PotionContainer::Potion, input), &stack("gunpowder", 1)).unwrap();
            assert_eq!(gunpowder.output_container, PotionContainer::Splash);
            assert_eq!(gunpowder.output_potion, input);
            let dragon = recipe_for(&potion(PotionContainer::Splash, input), &stack("dragon_breath", 1)).unwrap();
            assert_eq!(dragon.output_container, PotionContainer::Lingering);
            assert_eq!(dragon.output_potion, input);
        }
        assert!(recipe_for(&potion(PotionContainer::Potion, 39), &stack("gunpowder", 1)).is_none());
        assert!(recipe_for(&potion(PotionContainer::Lingering, 0), &stack("dragon_breath", 1)).is_none());
        assert!(recipe_for(&potion(PotionContainer::Potion, 0), &stack("dragon_breath", 1)).is_none());
    }

    #[test]
    fn invalid_potion_inputs_and_wrong_reagents_never_match() {
        assert!(recipe_for(&stack("glass_bottle", 1), &stack("nether_wart", 1)).is_none());
        assert!(recipe_for(&stack("potion", 1), &stack("nether_wart", 1)).is_none());
        assert!(recipe_for(&potion(PotionContainer::Potion, 0), &stack("diamond", 1)).is_none());
        assert!(recipe_for(&potion(PotionContainer::Potion, 39), &stack("redstone", 1)).is_none());
        assert!(recipe_for(&potion(PotionContainer::Potion, 3), &stack("nether_wart", 1)).is_none());
    }

    #[test]
    fn custom_effects_color_and_name_do_not_change_recipe_matching() {
        let mut container = potion(PotionContainer::Potion, 0);
        let mut patch = crate::inventory::component_patch(&container);
        let mut contents = potion_contents(&container).unwrap();
        contents.color = Some(0x123456);
        contents.name = Some("custom".into());
        patch.set(POTION_CONTENTS, Value::Potion(contents));
        container = Stack::with_patch(container.item.unwrap(), 1, patch);
        assert!(recipe_for(&container, &stack("nether_wart", 1)).is_some());

        let mut patch = crate::inventory::component_patch(&container);
        let mut contents = potion_contents(&container).unwrap();
        contents.effects.push((1, EffectDetails {
            amplifier: 0, duration: 100, ambient: false, particles: true, icon: true, hidden: None,
        }));
        patch.set(POTION_CONTENTS, Value::Potion(contents));
        container = Stack::with_patch(container.item.unwrap(), 1, patch);
        let matched = recipe_for(&container, &stack("nether_wart", 1)).unwrap();
        let output = matched.assemble().unwrap();
        let output_contents = potion_contents(&output).unwrap();
        assert_eq!(output_contents.potion, Some(3));
        assert!(output_contents.effects.is_empty());
        assert_eq!(output_contents.color, None);
        assert_eq!(output_contents.name, None);
    }

    #[test]
    fn recipe_output_is_a_fresh_template_without_input_components() {
        let mut input = potion(PotionContainer::Potion, 0);
        let mut patch = crate::inventory::component_patch(&input);
        patch.set(component_core::component_ids::CUSTOM_NAME, Value::Component(component_core::Tag::literal("old")));
        patch.set(component_core::component_ids::LORE, Value::Lore(vec![component_core::Tag::literal("old")]));
        input = Stack::with_patch(input.item.unwrap(), 1, patch);
        let output = recipe_for(&input, &stack("nether_wart", 1)).unwrap().assemble().unwrap();
        let output_patch = crate::inventory::component_patch(&output);
        assert_eq!(output_patch.added.len(), 1);
        assert!(output_patch.removed.is_empty());
        assert!(output_patch.added.contains_key(&POTION_CONTENTS));
        assert_eq!(potion_contents(&output).unwrap().potion, Some(3));
        assert_ne!(output, input);
    }

    #[test]
    fn fuel_refills_before_brewability_and_costs_20_uses() {
        let mut runtime = BrewingStandRuntime::new();
        runtime.set_slot(SLOT_FUEL, stack("blaze_powder", 1));
        let event = runtime.tick();
        assert!(event.state_changed);
        assert!(event.slots_changed);
        assert_eq!(runtime.fuel, 20);
        assert_eq!(runtime.total_fuel, 20);
        assert!(runtime.slots[SLOT_FUEL as usize].is_empty());
        assert!(!runtime.is_brewable());
    }

    #[test]
    fn brew_starts_once_and_finishes_on_exact_400th_tick() {
        let mut runtime = ready(0, "nether_wart");
        let start = runtime.tick();
        assert!(start.state_changed);
        assert_eq!(runtime.brew_time, 400);
        assert_eq!(runtime.total_brew_time, 400);
        assert_eq!(runtime.fuel, 19);
        for _ in 0..399 {
            runtime.tick();
        }
        assert_eq!(runtime.brew_time, 1);
        assert_eq!(potion_contents(&runtime.slots[0]).unwrap().potion, Some(0));
        let event = runtime.tick();
        assert!(event.produced);
        assert!(event.brewing_sound);
        assert_eq!(runtime.brew_time, 0);
        assert_eq!(runtime.fuel, 19, "progress ticks do not consume fuel");
        assert_eq!(potion_contents(&runtime.slots[0]).unwrap().potion, Some(3));
        assert!(runtime.slots[SLOT_INGREDIENT as usize].is_empty());
        let next = runtime.tick();
        assert!(!next.produced);
        assert_eq!(runtime.fuel, 19, "no second fuel charge without an input");
    }

    #[test]
    fn one_fuel_item_powers_20_independent_brews() {
        let mut runtime = ready(0, "nether_wart");
        for expected in (0..20).rev() {
            let event = finish(&mut runtime);
            assert!(event.produced);
            assert_eq!(runtime.fuel, expected);
            runtime.set_slot(SLOT_POTION_START, potion(PotionContainer::Potion, 0));
            runtime.set_slot(SLOT_INGREDIENT, stack("nether_wart", 1));
        }
        assert!(!runtime.tick().produced);
        assert_eq!(runtime.fuel, 0);
    }

    #[test]
    fn all_three_bottle_slots_resolve_independently_and_consume_one_reagent() {
        let mut runtime = ready(0, "glowstone_dust");
        runtime.set_slot(1, potion(PotionContainer::Splash, 0));
        runtime.set_slot(2, potion(PotionContainer::Potion, 39));
        runtime.set_slot(SLOT_INGREDIENT, stack("glowstone_dust", 2));
        finish(&mut runtime);
        assert_eq!(potion_contents(&runtime.slots[0]).unwrap().potion, Some(2));
        assert_eq!(potion_contents(&runtime.slots[1]).unwrap().potion, Some(2));
        assert_eq!(potion_contents(&runtime.slots[2]).unwrap().potion, Some(39));
        assert_eq!(runtime.slots[SLOT_INGREDIENT as usize].count, 1);
    }

    #[test]
    fn losing_brewability_or_changing_ingredient_cancels_progress() {
        let mut runtime = ready(0, "nether_wart");
        runtime.tick();
        runtime.set_slot(SLOT_INGREDIENT, Stack::EMPTY);
        let event = runtime.tick();
        assert_eq!(runtime.brew_time, 0);
        assert!(event.state_changed);
        assert!(!event.produced);
        assert_eq!(runtime.fuel, 19);

        runtime.set_slot(SLOT_INGREDIENT, stack("glowstone_dust", 1));
        runtime.tick();
        runtime.set_slot(SLOT_INGREDIENT, stack("redstone", 1));
        runtime.tick();
        assert_eq!(runtime.brew_time, 0);
        assert_eq!(potion_contents(&runtime.slots[0]).unwrap().potion, Some(0));
    }

    #[test]
    fn ingredient_swap_on_the_completion_tick_uses_the_new_reagent() {
        let mut runtime = ready(0, "nether_wart");
        for _ in 0..=399 {
            runtime.tick();
        }
        runtime.set_slot(SLOT_INGREDIENT, stack("glowstone_dust", 1));
        let event = runtime.tick();
        assert!(event.produced);
        assert_eq!(potion_contents(&runtime.slots[0]).unwrap().potion, Some(2));
        assert!(runtime.slots[SLOT_INGREDIENT as usize].is_empty());
    }

    #[test]
    fn injected_speed_uses_java_ceil_and_consumes_one_fuel_at_start() {
        struct Custom;
        impl BrewingResolver for Custom {
            fn brewing_fuel(&self, _: &Stack) -> Option<BrewingFuel> {
                Some(BrewingFuel { uses: 2, speed_multiplier: 1.5 })
            }
            fn crafting_remainder(&self, _: u32) -> Option<Stack> { None }
        }
        let mut runtime = ready(0, "nether_wart");
        runtime.set_slot(SLOT_FUEL, stack("blaze_powder", 1));
        runtime.tick_with(&Custom);
        assert_eq!(runtime.total_brew_time, 267);
        assert_eq!(runtime.fuel, 1);
        for _ in 0..=266 {
            runtime.tick_with(&Custom);
        }
        assert!(!runtime.is_brewable());
        assert_eq!(potion_contents(&runtime.slots[0]).unwrap().potion, Some(3));
        assert_eq!(runtime.fuel, 1);
    }

    #[test]
    fn nonpositive_speed_falls_back_to_one() {
        struct ZeroSpeed;
        impl BrewingResolver for ZeroSpeed {
            fn brewing_fuel(&self, _: &Stack) -> Option<BrewingFuel> {
                Some(BrewingFuel { uses: 1, speed_multiplier: 0.0 })
            }
            fn crafting_remainder(&self, _: u32) -> Option<Stack> { None }
        }
        let mut runtime = ready(0, "nether_wart");
        runtime.tick_with(&ZeroSpeed);
        assert_eq!(runtime.brew_time, 400);
    }

    #[test]
    fn fuel_remainder_replaces_last_item_or_drops_from_a_stack() {
        struct FuelRemainder;
        impl BrewingResolver for FuelRemainder {
            fn brewing_fuel(&self, _: &Stack) -> Option<BrewingFuel> {
                Some(BrewingFuel { uses: 1, speed_multiplier: 1.0 })
            }
            fn crafting_remainder(&self, _: u32) -> Option<Stack> { Some(stack("bucket", 1)) }
        }
        let mut runtime = BrewingStandRuntime::new();
        runtime.set_slot(SLOT_FUEL, stack("blaze_powder", 1));
        let event = runtime.tick_with(&FuelRemainder);
        assert!(event.remainder.is_none());
        assert_eq!(runtime.slots[SLOT_FUEL as usize], stack("bucket", 1));
        assert!(!runtime.tick_with(&FuelRemainder).state_changed);

        let mut runtime = BrewingStandRuntime::new();
        runtime.set_slot(SLOT_FUEL, stack("blaze_powder", 2));
        let event = runtime.tick_with(&FuelRemainder);
        assert_eq!(event.remainder, Some(stack("bucket", 1)));
        assert_eq!(runtime.slots[SLOT_FUEL as usize].count, 1);
    }

    #[test]
    fn ingredient_remainder_replaces_the_emptied_stack_or_is_dropped() {
        struct Remainder;
        impl BrewingResolver for Remainder {
            fn brewing_fuel(&self, stack: &Stack) -> Option<BrewingFuel> {
                VanillaBrewingResolver.brewing_fuel(stack)
            }
            fn crafting_remainder(&self, item: u32) -> Option<Stack> {
                (item == id("nether_wart")).then(|| stack("glass_bottle", 1))
            }
        }
        let mut runtime = ready(0, "nether_wart");
        let event = finish_with(&mut runtime, &Remainder);
        assert!(event.remainder.is_none());
        assert_eq!(runtime.slots[SLOT_INGREDIENT as usize], stack("glass_bottle", 1));

        let mut runtime = ready(0, "nether_wart");
        runtime.set_slot(SLOT_INGREDIENT, stack("nether_wart", 2));
        let event = finish_with(&mut runtime, &Remainder);
        assert_eq!(event.remainder, Some(stack("glass_bottle", 1)));
        assert_eq!(runtime.slots[SLOT_INGREDIENT as usize].count, 1);
    }

    fn finish_with<R: BrewingResolver>(runtime: &mut BrewingStandRuntime, resolver: &R) -> BrewingEvent {
        let mut event = BrewingEvent::default();
        for _ in 0..=BREWING_TICKS {
            event = runtime.tick_with(resolver);
        }
        event
    }

    #[test]
    fn simultaneous_fuel_and_ingredient_remainders_are_both_retained() {
        struct Both;
        impl BrewingResolver for Both {
            fn brewing_fuel(&self, _: &Stack) -> Option<BrewingFuel> {
                Some(BrewingFuel { uses: 1, speed_multiplier: 1.0 })
            }
            fn crafting_remainder(&self, _: u32) -> Option<Stack> { Some(stack("bucket", 1)) }
        }
        let mut runtime = ready(0, "nether_wart");
        runtime.set_slot(SLOT_FUEL, stack("blaze_powder", 2));
        runtime.set_slot(SLOT_INGREDIENT, stack("nether_wart", 2));
        let mut all = Vec::new();
        for _ in 0..=BREWING_TICKS {
            let event = runtime.tick_with(&Both);
            all.extend(event.remainder);
            all.extend(event.extra_remainders);
        }
        assert_eq!(all.len(), 2);
        assert_eq!(runtime.slots[SLOT_FUEL as usize], stack("bucket", 1));
        assert_eq!(runtime.slots[SLOT_INGREDIENT as usize].count, 1);
    }

    #[test]
    fn slot_admission_and_stack_limits_follow_menu_and_container_rules() {
        let mut runtime = BrewingStandRuntime::new();
        assert!(runtime.can_place_item(SLOT_POTION_START, &stack("glass_bottle", 1)));
        assert!(runtime.can_place_item(SLOT_POTION_START, &stack("potion", 1)));
        assert!(runtime.can_place_item(SLOT_POTION_START, &stack("potion", 2)));
        assert_eq!(runtime.max_stack_size(SLOT_POTION_START, &stack("glass_bottle", 1)), Some(1));
        assert!(!runtime.can_place_item(SLOT_POTION_START, &stack("diamond", 1)));
        assert!(runtime.can_place_item(SLOT_INGREDIENT, &stack("nether_wart", 64)));
        assert!(!runtime.can_place_item(SLOT_INGREDIENT, &stack("diamond", 1)));
        assert!(runtime.can_place_item(SLOT_FUEL, &stack("blaze_powder", 64)));
        assert!(!runtime.can_place_item(SLOT_FUEL, &stack("blaze_rod", 1)));
        runtime.set_slot(SLOT_POTION_START, stack("glass_bottle", 1));
        assert!(runtime.can_place_item(SLOT_POTION_START, &stack("potion", 1)));
        assert_eq!(runtime.max_stack_size(SLOT_POTION_START, &stack("glass_bottle", 1)), Some(1));
        assert!(!runtime.can_place_item(5, &stack("potion", 1)));
        assert!(!runtime.can_place_item(-1, &stack("potion", 1)));
        assert_eq!(runtime.max_stack_size(SLOT_POTION_START, &stack("glass_bottle", 1)), Some(1));
        assert!(!runtime.set_slot(5, stack("diamond", 1)));
        assert_eq!(runtime.menu_stack(5), None);
    }

    #[test]
    fn removed_fuel_component_disables_blaze_powder() {
        let mut patch = Patch::default();
        patch.remove(BREWING_FUEL);
        let stack = Stack::with_patch(id("blaze_powder"), 1, patch);
        let mut runtime = BrewingStandRuntime::new();
        assert!(!runtime.can_place_item(SLOT_FUEL, &stack));
        runtime.set_slot(SLOT_FUEL, stack);
        runtime.tick();
        assert_eq!(runtime.fuel, 0);
    }

    #[test]
    fn automation_face_slots_and_ingredient_extraction_are_exact() {
        assert_eq!(AutomationFace::Up.slots(), &[3]);
        assert_eq!(AutomationFace::Down.slots(), &[0, 1, 2, 3]);
        assert_eq!(AutomationFace::Side.slots(), &[0, 1, 2, 4]);
        let runtime = BrewingStandRuntime::new();
        assert!(runtime.can_take_item_through_face(SLOT_INGREDIENT, &stack("glass_bottle", 1)));
        assert!(!runtime.can_take_item_through_face(SLOT_INGREDIENT, &stack("nether_wart", 1)));
        assert!(runtime.can_take_item_through_face(SLOT_FUEL, &stack("blaze_powder", 1)));
        assert!(!runtime.can_take_item_through_face(5, &stack("glass_bottle", 1)));
    }

    #[test]
    fn menu_properties_use_the_four_native_data_slots() {
        let mut runtime = ready(0, "nether_wart");
        runtime.tick();
        assert_eq!(runtime.properties(), [400, 19, 400, 20]);
        assert_eq!(encode_container_set_data(7, DATA_BREW_TIME, 400), [7, 0, 0, 1, 144]);
        assert_eq!(encode_container_set_data(7, DATA_FUEL_USES, 19), [7, 0, 1, 0, 19]);    }

    #[test]
    fn bottle_state_changes_only_when_nonempty_bits_change() {
        let mut runtime = BrewingStandRuntime::new();
        assert!(!runtime.tick().bottle_state_changed);
        runtime.set_slot(1, stack("glass_bottle", 1));
        assert!(runtime.tick().bottle_state_changed);
        assert_eq!(runtime.bottle_state(), [false, true, false]);
        assert!(!runtime.tick().bottle_state_changed);
        runtime.set_slot(1, stack("glass_bottle", 2));
        assert!(!runtime.tick().bottle_state_changed);
        runtime.set_slot(1, Stack::EMPTY);
        assert!(runtime.tick().bottle_state_changed);
    }

    #[test]
    fn potion_registry_ids_match_the_pinned_context() {
        assert_eq!(potion_id("water"), Some(0));
        assert_eq!(potion_id("minecraft:wind_charged"), Some(42));
        assert_eq!(potion_id("infested"), Some(45));
        assert_eq!(potion_name(39), Some("luck"));
        assert_eq!(potion_id("missing"), None);
    }

    #[test]
    fn sidecar_round_trip_preserves_slots_components_and_progress() {
        let key = BrewingStandKey::of(2, (-3, 64, 9));
        let mut runtime = ready(0, "nether_wart");
        runtime.set_slot(1, potion(PotionContainer::Splash, 24));
        runtime.set_slot(2, stack("glass_bottle", 1));
        runtime.set_slot(SLOT_INGREDIENT, stack("nether_wart", 2));
        runtime.tick();
        runtime.brew_time = 123;
        runtime.speed_multiplier = 1.5;
        let entries = [(key, runtime.clone())];
        let root = brewing_to_nbt(&entries);
        let bytes = crate::nbt::to_bytes(&root, "");
        let (_, decoded) = crate::nbt::from_bytes(&bytes).unwrap();
        let loaded = brewing_from_nbt(&decoded).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0, key);
        assert_eq!(loaded[0].1, runtime);
        assert_eq!(loaded[0].1.active_ingredient, Some(id("nether_wart")));
    }

    #[test]
    fn sidecar_defaults_and_malformed_entries_are_explicit() {
        let mut root = crate::nbt::Compound::new();
        let mut entry = crate::nbt::Compound::new();
        entry.put_int("X", 1);
        root.put_list("BrewingStands", vec![crate::nbt::Tag::Compound(entry)]);
        let loaded = brewing_from_nbt(&root).unwrap();
        assert_eq!(loaded[0].1.total_brew_time, 400);
        assert_eq!(loaded[0].1.total_fuel, 20);
        assert_eq!(loaded[0].1.speed_multiplier, 1.0);

        root.put_string("BrewingStands", "bad");
        assert!(brewing_from_nbt(&root).is_err());
        let mut duplicate = crate::nbt::Compound::new();
        duplicate.put_list("BrewingStands", vec![
            crate::nbt::Tag::Compound(crate::nbt::Compound::new()),
            crate::nbt::Tag::Compound(crate::nbt::Compound::new()),
        ]);
        assert!(brewing_from_nbt(&duplicate).is_err());

        let mut bad_slot = crate::nbt::Compound::new();
        bad_slot.put_int("X", 1);
        let mut item = crate::nbt::Compound::new();
        item.put_byte("Slot", 5);
        item.put_int("Id", id("nether_wart") as i32);
        item.put_int("Count", 1);
        bad_slot.put_list("Items", vec![crate::nbt::Tag::Compound(item)]);
        let mut root = crate::nbt::Compound::new();
        root.put_list("BrewingStands", vec![crate::nbt::Tag::Compound(bad_slot)]);
        assert!(brewing_from_nbt(&root).is_err());
    }

    #[test]
    fn no_fuel_and_no_valid_bottle_never_start_a_brew() {
        let mut runtime = ready(0, "nether_wart");
        runtime.set_slot(SLOT_FUEL, Stack::EMPTY);
        runtime.tick();
        assert_eq!(runtime.brew_time, 0);
        runtime.set_slot(SLOT_FUEL, stack("blaze_powder", 1));
        runtime.set_slot(SLOT_POTION_START, stack("glass_bottle", 1));
        runtime.tick();
        assert_eq!(runtime.brew_time, 0);
        assert_eq!(runtime.fuel, 20);
    }

    #[test]
    fn fuel_component_definition_is_20_uses_at_speed_one() {
        let fuel = VanillaBrewingResolver.brewing_fuel(&stack("blaze_powder", 1)).unwrap();
        assert_eq!(fuel.uses, 20);
        assert_eq!(fuel.speed_multiplier.to_bits(), 1.0_f32.to_bits());
    }
}
