//! 烧炼运行时（M2-2）：`AbstractFurnaceBlockEntity#serverTick` 的服务端镜像。
//!
//! 数据来自 `crafting_data.rs` 的 `COOKING`（jar 内 116 条 smelting/blasting/
//! smoking/campfire 配方）与 `FUELS`（26.3 `CookingFuel` 组件的有界子集）。
//!
//! 取证（`work/jadx-out/sources`）：
//! - `AbstractFurnaceBlockEntity#serverTick`：燃烧倒计时 → 燃料消耗 →
//!   `cookProgress++` → 到 `cookingTime` 产出并 `shrink(1)` 输入 →
//!   没有可烧物时进度按 2/tick 回落。
//! - `AbstractCookingRecipe#getCookingTime`；高炉/烟熏是熔炉的 1/2 时间
//!   （`AbstractCookingRecipe` 的 `speedMultiplier`，这里按 kind 折算）。
//! - `ClientboundContainerSetDataPacket`（CB 20）=
//!   `[u8 containerId][u16 property][u16 value]`；熔炉 property 0 = 火焰、
//!   1 = 最大燃烧时长、2 = 进度、3 = 总时长。
//! - `AbstractFurnaceBlockEntity#awardUsedRecipesAndPopExperience` +
//!   `createExperience`（R04.2d1）：取出产物时按 `RecipesUsed` 的每条计数
//!   乘配方 experience 结算成真实 `ExperienceOrb`（整数部分 + 小数概率进位）。
//!
//! 边界：没有配方书、没有燃料的容器桶以外的 remainder；经验球实体由
//! `xp_orb.rs` 承载。

use crate::crafting_data::{CELL_SETS, COOKING, FUELS};
use crate::inventory::Stack;

pub const SMELTING: u8 = 0;
pub const BLASTING: u8 = 1;
pub const SMOKING: u8 = 2;
pub const CAMPFIRE: u8 = 3;

/// R04.2c: a furnace's state is owned by a **world position**, never by a
/// player session. `AbstractFurnaceBlockEntity` is constructed with a
/// `BlockPos` + `BlockState`, and `serverTick(level, pos, state, entity)`
/// runs once for every BE in the level regardless of who has a menu open.
///
/// The current server has a single overworld (`ServerState.world` is one
/// `Mutex<BlockWorld>`), so `dim` is a sentinel today. Keeping it in the key
/// means two future dimensions at the same coordinates can never alias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FurnaceKey {
    pub dim: u8,
    pub pos: (i32, i32, i32),
}

impl FurnaceKey {
    pub const OVERWORLD: u8 = 0;

    pub fn new(pos: (i32, i32, i32)) -> Self {
        Self { dim: Self::OVERWORLD, pos }
    }

    pub fn of(dim: u8, pos: (i32, i32, i32)) -> Self {
        Self { dim, pos }
    }
}

/// 熔炉菜单槽：0 输入、1 燃料、2 输出。
pub const SLOT_INPUT: i16 = 0;
pub const SLOT_FUEL: i16 = 1;
pub const SLOT_OUTPUT: i16 = 2;

/// 本次 tick 之后要广播的变化。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FurnaceEvent {
    pub slots_changed: bool,
    /// 累计产出的经验（原版在取出产物时给玩家）。
    pub experience_gained: f32,
    pub produced: bool,
    /// `Item#getCraftingRemainder()` of a consumed fuel (e.g. lava_bucket -> bucket).
    /// More than one fuel item means the remainder drops beside the stove.
    pub remainder: Option<Stack>,
}

/// 26.3 `Item#getCraftingRemainder` for the fuel items in `FUELS`. Lookup by
/// registry name keeps this independent of numeric ids.
pub fn crafting_remainder(item: u32) -> Option<u32> {
    let registry = crate::items::item_registry();
    match registry.name_of(item as usize)? {
        "lava_bucket" => registry.id_of("bucket").map(|id| id as u32),
        _ => None,
    }
}

/// 查一条配方，按原版独立的 CookingRecipe 类型与输入物品精确匹配。
pub fn recipe_for(kind: u8, input: u32) -> Option<&'static crate::crafting_data::CookingRecipe> {
    COOKING.iter().find(|r| {
        r.kind == kind
            && CELL_SETS
                .get(r.ingredient as usize)
                .map_or(false, |set| set.contains(&input))
    })
}

pub fn recipe_experience(id: &str) -> f32 {
    COOKING
        .iter()
        .find(|recipe| recipe.id == id)
        .map(|recipe| recipe.experience)
        .unwrap_or(0.0)
}

/// Vanilla `AbstractFurnaceBlockEntity.createExperience` for one RecipesUsed
/// entry. Keep this per entry: Java performs the fractional roll and orb award
/// before moving to the next recipe id.
pub fn create_experience_points(
    count: u32,
    experience: f32,
    mut next_float: impl FnMut() -> f32,
) -> i32 {
    let scaled = count as f32 * experience;
    let whole = scaled.floor();
    let mut points = whole as i32;
    let fraction = scaled - whole;
    if fraction != 0.0 && next_float() < fraction {
        points += 1;
    }
    points
}

/// 26.3 `CookingFuel` 组件的燃烧时长（tick）。
pub fn fuel_ticks(item: u32) -> Option<u32> {
    FUELS.iter().find(|(id, _)| *id == item).map(|(_, ticks)| *ticks)
}

#[derive(Debug, Clone, PartialEq)]
pub struct FurnaceRuntime {
    /// 0 smelting / 1 blasting / 2 smoking / 3 campfire。
    pub kind: u8,
    pub input: Stack,
    pub fuel: Stack,
    pub output: Stack,
    /// 剩余燃烧 tick。
    pub burn_time: u32,
    /// 当前燃料的总时长（CB 20 property 1）。
    pub burn_duration: u32,
    pub cook_progress: u32,
    /// `AbstractFurnaceBlockEntity.recipesUsed`: recipe id -> produced count.
    /// Vanilla awards experience from this map when the result is taken.
    pub recipes_used: std::collections::BTreeMap<&'static str, u32>,
    /// Pre-R04.2d sidecars only stored an aggregated float; keep it so an old
    /// world does not silently lose experience (migrated on first take).
    pub legacy_experience: f32,
    /// `AbstractFurnaceMenu.cookingTotalTime`: the total of the recipe being
    /// cooked. It is a field, not derived from the input, so the client keeps
    /// seeing it after the last ingredient is consumed.
    pub cook_total_time: u32,
}

/// `AbstractFurnaceBlockEntity#getRecipesToAwardAndPopExperience` 的返回值。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FurnaceAward {
    /// Recipe ids handed to `player.awardRecipes` (`minecraft:*`).
    pub recipes: Vec<&'static str>,
    /// Positive XP amounts awarded separately for each used recipe entry.
    pub experience_awards: Vec<i32>,
    /// Experience points to spawn as orbs at the player's position.
    pub experience: i32,
}

impl FurnaceRuntime {
    pub fn new(kind: u8) -> Self {
        FurnaceRuntime {
            kind,
            input: Stack::EMPTY,
            fuel: Stack::EMPTY,
            output: Stack::EMPTY,
            burn_time: 0,
            burn_duration: 0,
            cook_progress: 0,
            recipes_used: std::collections::BTreeMap::new(),
            legacy_experience: 0.0,
            cook_total_time: 0,
        }
    }

    pub fn set_slot(&mut self, slot: i16, stack: Stack) -> bool {
        let target = match slot {
            SLOT_INPUT => &mut self.input,
            SLOT_FUEL => &mut self.fuel,
            SLOT_OUTPUT => &mut self.output,
            _ => return false,
        };
        let changed = *target != stack;
        *target = stack;
        changed
    }

    pub fn menu_stack(&self, slot: i16) -> Option<Stack> {
        match slot {
            SLOT_INPUT => Some(self.input.clone()),
            SLOT_FUEL => Some(self.fuel.clone()),
            SLOT_OUTPUT => Some(self.output.clone()),
            _ => None,
        }
    }

    fn can_burn(&self, recipe: &crate::crafting_data::CookingRecipe) -> bool {
        if self.output.is_empty() {
            return true;
        }
        if !self.output.same_item(&Stack::of(recipe.result,recipe.count))
        {
            return false;
        }
        let max_result_count = crate::inventory::DEFAULT_MAX_STACK_SIZE
            .min(crate::inventory::max_stack_size(recipe.result));
        self.output.count.saturating_add(recipe.count) <= max_result_count
    }

    fn cooking_time(&self, recipe: &crate::crafting_data::CookingRecipe) -> u32 {
        match self.kind {
            BLASTING | SMOKING => (recipe.cooking_time / 2).max(1),
            _ => recipe.cooking_time,
        }
    }

    /// 该炉子当前能不能继续烧（输入有配方、输出槽放得下）。
    fn can_cook(&self) -> Option<(&'static crate::crafting_data::CookingRecipe, u32)> {
        let input = self.input.item?;
        let recipe = recipe_for(self.kind, input)?;
        if !self.can_burn(recipe) {
            return None;
        }
        // Blasts and smokers apply `speedMultiplier = 2`; campfire recipes
        // use their own declared duration without furnace acceleration.
        Some((recipe, self.cooking_time(recipe)))
    }

    /// 一个 20 TPS tick。
    pub fn tick(&mut self) -> FurnaceEvent {
        let mut event = FurnaceEvent::default();
        let before = (self.input.clone(), self.fuel.clone(), self.output.clone());

        if self.burn_time > 0 {
            self.burn_time -= 1;
        }
        let has_ingredient = !self.input.is_empty();
        let recipe = self
            .input
            .item
            .and_then(|input| recipe_for(self.kind, input));
        let furnace_active = self.burn_time > 0 || (!self.fuel.is_empty() && has_ingredient);

        if furnace_active {
            if !has_ingredient {
                self.cook_progress = 0;
            } else if let Some(recipe) = recipe {
                if !self.can_burn(recipe) {
                    // Vanilla resets progress when a matching recipe cannot fit.
                    self.cook_progress = 0;
                } else {
                    let total = self.cooking_time(recipe);
                    // `AbstractFurnaceMenu.cookingTotalTime` is a field, not
                    // derived from the input; retain it after the last item.
                    self.cook_total_time = total;
                    if self.burn_time == 0 {
                        if !self.fuel.is_empty() {
                            if let (Some(ticks), Some(burnt_item)) =
                                (self.fuel.item.and_then(fuel_ticks), self.fuel.item)
                            {
                                let remainder = crafting_remainder(burnt_item);
                                self.fuel.count = self.fuel.count.saturating_sub(1);
                                if self.fuel.count == 0 {
                                    // `consumeFuel`: a remainder replaces the emptied fuel
                                    // stack in the slot (lava bucket -> empty bucket).
                                    self.fuel = remainder
                                        .map(|id| Stack::of(id, 1))
                                        .unwrap_or(Stack::EMPTY);
                                } else if let Some(remainder) = remainder {
                                    event.remainder = Some(Stack::of(remainder, 1));
                                }
                                self.burn_time = ticks;
                                self.burn_duration = ticks;
                            }
                        }
                    }

                    if self.burn_time > 0 {
                        self.cook_progress += 1;
                        if self.cook_progress >= total {
                            self.input.count = self.input.count.saturating_sub(1);
                            if self.input.count == 0 {
                                self.input = Stack::EMPTY;
                            }
                            let produced =
                                Stack::of(recipe.result, recipe.count + self.output.count);
                            self.output = produced;
                            // `AbstractFurnaceBlockEntity` L333:
                            // `this.recipesUsed.addTo(recipe, 1)`.
                            *self.recipes_used.entry(recipe.id).or_insert(0) += 1;
                            self.cook_progress = 0;
                            event.produced = true;
                        }
                    } else {
                        // A nonempty but non-fuel stack enters vanilla's active
                        // branch, then fails to light and clears progress.
                        self.cook_progress = 0;
                    }
                }
            }
            // Vanilla leaves progress unchanged while an active furnace has an
            // ingredient that no longer matches any recipe.
        } else if self.cook_progress > 0 {
            self.cook_progress = self
                .cook_progress
                .saturating_sub(2)
                .min(self.cook_total_time);
        }

        if (self.input.clone(), self.fuel.clone(), self.output.clone()) != before {
            event.slots_changed = true;
        }
        event
    }

    /// `AbstractFurnaceBlockEntity#awardUsedRecipesAndPopExperience`.
    ///
    /// Vanilla walks `recipesUsed`, awards every referenced recipe to the
    /// player, and pops `floor(count * experience)` plus one extra when
    /// `frac(count * experience)` beats `level.random.nextFloat()`.
    /// `next_float` supplies that roll so tests stay deterministic; the caller
    /// turns the returned points into real `ExperienceOrb`s.
    pub fn award_used_recipes(&mut self, mut next_float: impl FnMut() -> f32) -> FurnaceAward {
        let mut award = FurnaceAward::default();
        let used = std::mem::take(&mut self.recipes_used);
        for (id, count) in used {
            let experience = recipe_experience(id);
            award.recipes.push(id);
            let points = create_experience_points(count, experience, &mut next_float);
            if points > 0 {
                award.experience_awards.push(points);
                award.experience += points;
            }
        }
        // Legacy aggregated experience from a pre-R04.2d sidecar.
        if self.legacy_experience > 0.0 {
            let points = self.legacy_experience.floor() as i32;
            self.legacy_experience = 0.0;
            if points > 0 {
                award.experience_awards.push(points);
                award.experience += points;
            }
        }
        award
    }

    /// Diagnostic view of the experience still owed (RCON dump / tests).
    pub fn pending_experience(&self) -> f32 {
        let from_recipes: f32 = self
            .recipes_used
            .iter()
            .map(|(id, count)| {
                let experience = COOKING
                    .iter()
                    .find(|r| r.id == *id)
                    .map(|r| r.experience)
                    .unwrap_or(0.0);
                *count as f32 * experience
            })
            .sum();
        from_recipes + self.legacy_experience
    }

    /// CB 20 的四个属性：火焰剩余、最大燃烧、进度、总时长。
    pub fn properties(&self) -> [u16; 4] {
        let total = self.cook_total_time.min(u16::MAX as u32) as u16;
        [
            self.burn_time.min(u16::MAX as u32) as u16,
            self.burn_duration.min(u16::MAX as u32) as u16,
            self.cook_progress.min(u16::MAX as u32) as u16,
            total,
        ]
    }
}

/// 26.3 `AbstractFurnaceBlockEntity#saveAdditional` field names. The BEs live
/// in a project sidecar NBT (`furnaces.nbt`) until R22d wires them into the
/// Anvil chunk `block_entities` list; the field names are the vanilla ones.
#[cfg(test)]
pub fn furnaces_to_nbt(entries:&[(FurnaceKey,FurnaceRuntime)])->crate::nbt::Compound{furnaces_to_nbt_with_context(entries,&component_core::registry_context::RegistryContext::default()).expect("test furnace components")}
pub fn furnaces_to_nbt_with_context(entries:&[(FurnaceKey,FurnaceRuntime)],context:&impl component_core::value_hash::RegistryNames)->Result<crate::nbt::Compound,String>{
    use crate::nbt::Tag;
    let mut root = crate::nbt::Compound::new();
    let list: Vec<Tag> = entries
        .iter()
        .map(|(key, rt)| {
            let mut c = crate::nbt::Compound::new();
            c.put_byte("Dim", key.dim as i8);
            c.put_int("X", key.pos.0);
            c.put_int("Y", key.pos.1);
            c.put_int("Z", key.pos.2);
            c.put_string(
                "Id",
                match rt.kind {
                    SMELTING => "minecraft:furnace",
                    BLASTING => "minecraft:blast_furnace",
                    SMOKING => "minecraft:smoker",
                    _ => "minecraft:campfire",
                },
            );
            let items: Vec<Tag> = [
                (SLOT_INPUT, rt.input.clone()),
                (SLOT_FUEL, rt.fuel.clone()),
                (SLOT_OUTPUT, rt.output.clone()),
            ]
            .into_iter()
            .filter(|(_, stack)| !stack.is_empty())
            .map(|(slot, stack)| {
                let mut item = crate::nbt::Compound::new();
                item.put_byte("Slot", slot as i8);
                item.put_int("Id", stack.item.unwrap_or(0) as i32);
                item.put_int("Count", stack.count as i32);
                item.put_int("Damage", stack.raw_damage() as i32);
                item.put_int("RepairCost", stack.repair_cost());
                if let Some(components)=crate::inventory::components_to_nbt(&stack,context)?{item.put_compound("components",components);}
                Ok(Tag::Compound(item))
            })
            .collect::<Result<Vec<_>,String>>()?;
            c.put_list("Items", items);
            c.put_int("lit_time_remaining", rt.burn_time as i32);
            c.put_int("lit_total_time", rt.burn_duration as i32);
            c.put_int("cooking_time_spent", rt.cook_progress as i32);
            c.put_int("cooking_total_time", rt.cook_total_time as i32);
            c.put_float(
                "speed_multiplier",
                if rt.kind == SMELTING { 1.0 } else { 2.0 },
            );
            // `AbstractFurnaceBlockEntity#saveAdditional`: `RecipesUsed` is a
            // compound of recipe id -> produced count (no aggregated float).
            let mut recipes = crate::nbt::Compound::new();
            for (id, count) in &rt.recipes_used {
                recipes.put_int(id, *count as i32);
            }
            c.put_compound("RecipesUsed", recipes);
            // Pre-R04.2d sidecar migration: `furnaces_from_nbt_with_context`
            // reads an aggregated `Experience` float and keeps it in
            // `legacy_experience` until a player takes the result. The writer
            // must round-trip it, otherwise any autosave between load and take
            // silently destroys the old furnace's stored experience.
            if rt.legacy_experience > 0.0 {
                c.put_float("Experience", rt.legacy_experience);
            }
            Ok(Tag::Compound(c))
        })
        .collect::<Result<Vec<_>,String>>()?;
    root.put_list("Furnaces", list);
    Ok(root)
}

#[cfg(test)]
pub fn furnaces_from_nbt(root:&crate::nbt::Compound)->Vec<(FurnaceKey,FurnaceRuntime)>{furnaces_from_nbt_with_context(root,&component_core::registry_context::RegistryContext::default()).expect("test furnace components")}
pub fn furnaces_from_nbt_with_context(root:&crate::nbt::Compound,context:&impl component_core::persistent::RegistryIds)->Result<Vec<(FurnaceKey,FurnaceRuntime)>,String>{
    use crate::nbt::Tag;
    let Some(list) = root.get_list("Furnaces") else {
        if root.get("Furnaces").is_some(){return Err("Furnaces must be a list".into());}
        return Ok(Vec::new());
    };
    let mut out = Vec::new();let mut keys=std::collections::BTreeSet::new();
    for tag in list {
        let Tag::Compound(c) = tag else {return Err("Furnaces entry must be compound".into());};
        let kind = match c.get_string("Id").unwrap_or("") {
            "minecraft:furnace" => SMELTING,
            "minecraft:blast_furnace" => BLASTING,
            "minecraft:smoker" => SMOKING,
            "minecraft:campfire" => CAMPFIRE,
            _ => return Err("unsupported persisted furnace kind".into()),
        };
        let key = FurnaceKey::of(
            c.get_byte("Dim").unwrap_or(0) as u8,
            (
                c.get_int_or("X", 0),
                c.get_int_or("Y", 0),
                c.get_int_or("Z", 0),
            ),
        );
        if !keys.insert((key.dim,key.pos)){return Err("duplicate furnace position".into());}
        let mut rt = FurnaceRuntime::new(kind);let mut slots=std::collections::BTreeSet::new();
        for item_tag in c.get_list("Items").cloned().unwrap_or_default() {
            let Tag::Compound(item) = item_tag else {return Err("furnace item must be compound".into());};
            let item_id = item.get_int_or("Id", 0);
            let count = item.get_int_or("Count", 0);
            if item_id <= 0 || count <= 0 {
                continue;
            }
            if item_id as usize>=crate::items::item_registry().len()||count>99{return Err("unsupported furnace item id/count".into());}
            let slot = item.get_byte("Slot").unwrap_or(SLOT_INPUT as i8) as i16;
            if !(SLOT_INPUT..=SLOT_OUTPUT).contains(&slot)||!slots.insert(slot){return Err("unsupported/duplicate furnace slot".into());}
            rt.set_slot(
                slot,
                {
                    let mut stack=Stack::damaged(item_id as u32,count as u32,item.get_int_or("Damage",0).max(0) as u32);
                    stack.set_repair_cost(item.get_int_or("RepairCost",0).max(0));
                    if let Some(tag)=item.get("components"){
                        let Tag::Compound(components)=tag else{return Err("furnace item components must be compound".into());};
                        crate::inventory::apply_components_nbt(&mut stack,components,context)?;
                    }
                    crate::inventory::validate_persistent_stack(&stack)?;
                    stack
                },
            );
        }
        rt.burn_time = c.get_int_or("lit_time_remaining", 0).max(0) as u32;
        rt.burn_duration = c.get_int_or("lit_total_time", 0).max(0) as u32;
        rt.cook_progress = c.get_int_or("cooking_time_spent", 0).max(0) as u32;
        rt.cook_total_time = c.get_int_or("cooking_total_time", 0).max(0) as u32;
        // `readAdditionalSaveData`: `RecipesUsed` compound. Unknown ids (a
        // datapack recipe we do not model) are dropped rather than guessed.
        if let Some(recipes) = c.get_compound("RecipesUsed") {
            for (id, tag) in recipes.iter() {
                let crate::nbt::Tag::Int(count) = tag else { continue };
                if *count <= 0 {
                    continue;
                }
                if let Some(recipe) = COOKING.iter().find(|r| r.id == id.as_str()) {
                    rt.recipes_used.insert(recipe.id, *count as u32);
                }
            }
        }
        // Pre-R04.2d sidecar migration: keep the aggregated float until the
        // next take, so an old furnace does not lose its experience.
        rt.legacy_experience = c.get_float("Experience").unwrap_or(0.0).max(0.0);
        out.push((key, rt));
    }
    Ok(out)
}

/// CB 20 `container_set_data`.
pub fn encode_container_set_data(container_id: u32, property: u16, value: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(7);
    crate::protocol::write_varint(&mut out, container_id);
    out.extend_from_slice(&property.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> u32 {
        crate::items::item_registry().id_of(name).expect(name) as u32
    }
    fn s(name: &str, count: u32) -> Stack {
        Stack::of(id(name), count)
    }

    #[test]
    fn common_stack_furnace_sidecar_preserves_name_damage_and_repair_cost(){
        let key=FurnaceKey::new((4,64,4));let mut rt=FurnaceRuntime::new(SMELTING);
        let mut input=Stack::damaged(id("iron_pickaxe"),1,37);input.set_repair_cost(7);
        input.set_custom_name(crate::inventory::ItemName::from_anvil_request("火炉😀").unwrap());rt.input=input.clone();
        let root=furnaces_to_nbt(&[(key,rt)]);let bytes=crate::nbt::to_bytes(&root,"");let(_,loaded)=crate::nbt::from_bytes(&bytes).unwrap();
        let back=furnaces_from_nbt(&loaded);assert_eq!(back[0].1.input,input);
        if let Ok(prefix)=std::env::var("MC_CONTAINER_PERSISTENCE_PREFIX"){
            std::fs::write(format!("{prefix}.furnace.nbt"),bytes).unwrap();
            let expected=vec![serde_json::json!({"item":input.item.unwrap(),"count":input.count,"damage":input.damage(),"repair_cost":input.repair_cost(),"name":input.custom_name().as_str()})];
            std::fs::write(format!("{prefix}.furnace.expected.json"),serde_json::to_vec_pretty(&expected).unwrap()).unwrap();
        }
    }

    #[test]
    fn smelting_raw_iron_produces_an_ingot() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 1));
        f.set_slot(SLOT_FUEL, s("coal", 1));
        assert!(recipe_for(SMELTING, id("raw_iron")).is_some());
        let recipe = recipe_for(SMELTING, id("raw_iron")).unwrap();
        let total = recipe.cooking_time;
        for _ in 0..total {
            f.tick();
        }
        assert_eq!(f.output.item, Some(id("iron_ingot")));
        assert_eq!(f.output.count, 1);
        assert!(f.input.is_empty());
        assert!(f.pending_experience() > 0.0, "smelting awards experience");
    }

    #[test]
    fn campfire_only_matches_campfire_cooking_recipes() {
        assert!(
            recipe_for(CAMPFIRE, id("iron_ore")).is_none(),
            "a campfire must not fall back to a smelting-only recipe"
        );
        assert_eq!(
            recipe_for(CAMPFIRE, id("beef")).map(|recipe| recipe.id),
            Some("minecraft:cooked_beef_from_campfire_cooking"),
            "the campfire-specific cooking time and recipe must win"
        );
        let mut campfire = FurnaceRuntime::new(CAMPFIRE);
        campfire.set_slot(SLOT_INPUT, s("beef", 1));
        assert_eq!(campfire.can_cook().map(|(_, ticks)| ticks), Some(600));
    }

    #[test]
    fn damaged_output_does_not_stack_with_an_undamaged_recipe_result() {
        let mut furnace = FurnaceRuntime::new(SMELTING);
        furnace.set_slot(SLOT_INPUT, s("raw_iron", 1));
        furnace.set_slot(SLOT_OUTPUT, Stack::damaged(id("iron_ingot"), 1, 1));
        assert!(
            furnace.can_cook().is_none(),
            "vanilla canBurn requires the same item and same components"
        );

        let mut repaired_output = s("iron_ingot", 1);
        repaired_output.set_repair_cost(1);
        furnace.set_slot(SLOT_OUTPUT, repaired_output);
        assert!(
            furnace.can_cook().is_none(),
            "REPAIR_COST output is not the default recipe result component patch"
        );
    }

    #[test]
    fn repair_cost_survives_the_furnace_sidecar_round_trip() {
        let key = FurnaceKey::of(0, (1, 64, 1));
        let mut furnace = FurnaceRuntime::new(SMELTING);
        let mut stack = s("iron_ingot", 1);
        stack.set_repair_cost(300);
        furnace.set_slot(SLOT_OUTPUT, stack);
        let nbt = furnaces_to_nbt(&[(key, furnace)]);
        let back = furnaces_from_nbt(&nbt);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].1.output.repair_cost(), 300);
    }

    #[test]
    fn output_limit_uses_item_max_stack_size() {
        let recipe = |name: &str| crate::crafting_data::CookingRecipe {
            kind: SMELTING,
            ingredient: 0,
            result: id(name),
            count: 1,
            cooking_time: 200,
            experience: 0.0,
            id: "minecraft:probe",
        };
        let mut furnace = FurnaceRuntime::new(SMELTING);

        let pearl = recipe("ender_pearl");
        furnace.output = Stack::of(pearl.result, 16);
        assert!(!furnace.can_burn(&pearl), "16-stack item is at its cap");
        furnace.output.count = 15;
        assert!(furnace.can_burn(&pearl), "one free slot remains");

        let sword = recipe("diamond_sword");
        furnace.output = Stack::of(sword.result, 1);
        assert!(!furnace.can_burn(&sword), "unstackable item is at its cap");

        let coal = recipe("coal");
        furnace.output = Stack::of(coal.result, 63);
        assert!(furnace.can_burn(&coal), "64-stack item has one free slot");
        furnace.output.count = 64;
        assert!(!furnace.can_burn(&coal), "64-stack item is at its cap");
    }

    #[test]
    fn an_active_furnace_clears_progress_when_its_output_is_blocked() {
        let mut furnace = FurnaceRuntime::new(SMELTING);
        furnace.set_slot(SLOT_INPUT, s("raw_iron", 1));
        furnace.set_slot(SLOT_OUTPUT, s("diamond", 1));
        furnace.burn_time = 5;
        furnace.cook_progress = 40;
        furnace.tick();
        assert_eq!(furnace.cook_progress, 0);
    }

    #[test]
    fn active_furnace_keeps_progress_when_input_has_no_recipe() {
        let mut furnace = FurnaceRuntime::new(SMELTING);
        furnace.set_slot(SLOT_INPUT, s("gravel", 1));
        furnace.burn_time = 5;
        furnace.cook_progress = 40;
        furnace.tick();
        assert_eq!(furnace.cook_progress, 40);
    }

    #[test]
    fn a_furnace_without_fuel_never_cooks() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 1));
        for _ in 0..400 {
            f.tick();
        }
        assert!(f.output.is_empty());
        assert_eq!(f.cook_progress, 0);
    }

    #[test]
    fn fuel_is_consumed_once_per_burn_cycle() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 1));
        f.set_slot(SLOT_FUEL, s("coal", 2));
        f.tick();
        assert_eq!(f.fuel.count, 1);
        // 原版顺序：先倒计时（此时 0），再点火 → 本 tick 结束仍是满时长。
        assert_eq!(f.burn_time, 1600);
        assert_eq!(f.burn_duration, fuel_ticks(id("coal")).unwrap());
    }

    #[test]
    fn a_blast_furnace_cooks_twice_as_fast() {
        let mut normal = FurnaceRuntime::new(SMELTING);
        let mut blast = FurnaceRuntime::new(BLASTING);
        for f in [&mut normal, &mut blast] {
            f.set_slot(SLOT_INPUT, s("raw_iron", 1));
            f.set_slot(SLOT_FUEL, s("coal", 1));
        }
        let half = recipe_for(SMELTING, id("raw_iron")).unwrap().cooking_time / 2;
        for _ in 0..half {
            normal.tick();
            blast.tick();
        }
        assert!(normal.output.is_empty());
        assert_eq!(blast.output.item, Some(id("iron_ingot")));
    }

    #[test]
    fn a_full_output_slot_stops_the_furnace() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 1));
        f.set_slot(SLOT_FUEL, s("coal", 1));
        f.set_slot(SLOT_OUTPUT, s("iron_ingot", 64));
        for _ in 0..400 {
            f.tick();
        }
        assert_eq!(f.output.count, 64);
        assert_eq!(f.input.count, 1, "input untouched while output is full");
    }

    #[test]
    fn experience_is_awarded_once_from_recipes_used() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 1));
        f.set_slot(SLOT_FUEL, s("coal", 1));
        for _ in 0..recipe_for(SMELTING, id("raw_iron")).unwrap().cooking_time {
            f.tick();
        }
        let recipe = recipe_for(SMELTING, id("raw_iron")).unwrap();
        assert_eq!(f.recipes_used.get(recipe.id), Some(&1));
        // createExperience: floor(1 * 0.7) = 0, frac 0.7 -> roll decides.
        let award = f.award_used_recipes(|| 0.5);
        assert_eq!(award.recipes, vec![recipe.id]);
        assert_eq!(award.experience_awards, vec![1]);
        assert_eq!(award.experience, 1, "0.7 x 1 with a 0.5 roll rounds up");
        assert!(f.recipes_used.is_empty(), "vanilla clears recipesUsed");
        assert_eq!(f.award_used_recipes(|| 0.5).experience, 0, "never twice");
    }

    #[test]
    fn fractional_experience_needs_the_vanilla_probability_roll() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 3));
        f.set_slot(SLOT_FUEL, s("coal", 1));
        let total = recipe_for(SMELTING, id("raw_iron")).unwrap().cooking_time;
        for _ in 0..total * 3 {
            f.tick();
        }
        let recipe = recipe_for(SMELTING, id("raw_iron")).unwrap();
        assert_eq!(f.recipes_used.get(recipe.id), Some(&3));
        // 3 * 0.7 = 2.1 -> floor 2 + a 0.1 roll.
        assert_eq!(f.award_used_recipes(|| 0.05).experience, 3);
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 3));
        f.set_slot(SLOT_FUEL, s("coal", 1));
        for _ in 0..total * 3 {
            f.tick();
        }
        assert_eq!(f.award_used_recipes(|| 0.5).experience, 2);
    }

    #[test]
    fn used_recipe_experience_keeps_each_recipe_batch_separate() {
        let mut f = FurnaceRuntime::new(SMELTING);
        let ids = [
            id("gold_ore"),
            id("deepslate_gold_ore"),
            id("nether_gold_ore"),
        ];
        for item in ids {
            let recipe = recipe_for(SMELTING, item).expect("gold recipe");
            assert_eq!(recipe.experience, 1.0);
            f.recipes_used.insert(recipe.id, 1);
        }

        let award = f.award_used_recipes(|| panic!("whole XP has no fractional roll"));
        assert_eq!(award.recipes.len(), 3);
        assert_eq!(award.experience_awards, vec![1, 1, 1]);
        assert_eq!(award.experience, 3);
        assert!(f.recipes_used.is_empty());
    }

    #[test]
    fn recipes_used_survives_the_sidecar_round_trip() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 2));
        f.set_slot(SLOT_FUEL, s("coal", 1));
        for _ in 0..recipe_for(SMELTING, id("raw_iron")).unwrap().cooking_time * 2 {
            f.tick();
        }
        let recipe = recipe_for(SMELTING, id("raw_iron")).unwrap();
        let entries = vec![(FurnaceKey::of(0, (1, 64, 1)), f)];
        let nbt = furnaces_to_nbt(&entries);
        let back = furnaces_from_nbt(&nbt);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].1.recipes_used.get(recipe.id), Some(&2));
        assert_eq!(back[0].1.legacy_experience, 0.0);
        // The vanilla-shaped compound must be present under `RecipesUsed`.
        let list = nbt.get_list("Furnaces").unwrap();
        let crate::nbt::Tag::Compound(c) = &list[0] else { panic!("compound") };
        let used = c.get_compound("RecipesUsed").expect("RecipesUsed compound");
        assert_eq!(used.get_int(recipe.id), Some(2));
    }

    #[test]
    fn r042d_legacy_experience_survives_sidecar_resave() {
        use crate::nbt::{Compound, Tag};

        // A pre-R04.2d world stored one aggregate XP value on the furnace.
        // Loading it is already supported; it must remain available if any
        // later autosave happens before a player takes the result.
        let mut old_furnace = Compound::new();
        old_furnace.put_byte("Dim", 0);
        old_furnace.put_int("X", 4);
        old_furnace.put_int("Y", 64);
        old_furnace.put_int("Z", 4);
        old_furnace.put_string("Id", "minecraft:furnace");
        old_furnace.put_list("Items", Vec::new());
        old_furnace.put_float("Experience", 1.75);
        let mut old_world = Compound::new();
        old_world.put_list("Furnaces", vec![Tag::Compound(old_furnace)]);

        let loaded = furnaces_from_nbt(&old_world);
        assert_eq!(loaded[0].1.legacy_experience, 1.75);

        let after_autosave = furnaces_to_nbt(&loaded);
        let after_restart = furnaces_from_nbt(&after_autosave);
        assert_eq!(
            after_restart[0].1.legacy_experience,
            1.75,
            "a save before result take must not discard legacy XP"
        );
    }

    #[test]
    fn lava_bucket_leaves_an_empty_bucket_in_the_fuel_slot() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 1));
        f.set_slot(SLOT_FUEL, s("lava_bucket", 1));
        let event = f.tick();
        assert_eq!(f.fuel, s("bucket", 1), "vanilla consumeFuel remainder");
        assert_eq!(f.burn_time, fuel_ticks(id("lava_bucket")).unwrap());
        assert!(event.remainder.is_none(), "one bucket stays in the fuel slot");
    }

    #[test]
    fn excess_fuel_remainder_is_dropped_beside_the_stove() {
        let mut f = FurnaceRuntime::new(SMELTING);
        f.set_slot(SLOT_INPUT, s("raw_iron", 1));
        f.set_slot(SLOT_FUEL, s("lava_bucket", 2));
        let event = f.tick();
        assert_eq!(f.fuel, s("lava_bucket", 1));
        assert_eq!(event.remainder, Some(s("bucket", 1)));
    }

    #[test]
    fn container_set_data_uses_varint_container_ids() {
        let payload = encode_container_set_data(1, 2, 137);
        assert_eq!(payload, vec![1, 0, 2, 0, 137]);
        assert_eq!(
            encode_container_set_data(300, 0, u16::MAX),
            vec![0xac, 0x02, 0, 0, 0xff, 0xff],
            "container id is a VarInt even after the one-byte range",
        );
    }

    #[test]
    fn the_cooking_table_and_fuels_are_loaded() {
        assert!(COOKING.len() >= 100);
        assert!(FUELS.len() >= 8);
        assert_eq!(fuel_ticks(id("coal")), Some(1600));
        assert_eq!(fuel_ticks(id("dirt")), None);
    }
}
