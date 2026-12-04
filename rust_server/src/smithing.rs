//! `SmithingMenu` (26.3): `smithing_transform` and `smithing_trim` recipes,
//! replicated from `SmithingMenu` / `SmithingTransformRecipe` /
//! `SmithingTrimRecipe` / `RecipePropertySet` in the pinned `server-26.3.jar`.
//!
//! Evidence:
//!  - `SmithingMenu.TEMPLATE_SLOT=0`, `BASE_SLOT=1`, `ADDITIONAL_SLOT=2`,
//!    `RESULT_SLOT=3`, placements x=8/26/44/98 at y=48; the result slot is
//!    derived and `mayPlace` is false.
//!  - `createResult` resolves a recipe through `RecipeType.SMITHING`; a missing
//!    match clears the result and `slotsChanged` raises `hasRecipeError` when
//!    all three inputs are filled with no result.
//!  - `onTake` shrinks each input by one and plays
//!    `LevelEvent.SOUND_SMITHING_TABLE_USED`.
//!  - `smithing_transform` keeps the base stack's components (durability,
//!    enchantments, custom name) and only swaps the item id; `smithing_trim`
//!    copies the base and adds the `TRIM` component.
//!
//! The recipe table and its three `RecipePropertySet`s are extracted verbatim
//! from the pinned jar into `data/smithing_26_3.json`; unsupported recipe
//! shapes are rejected rather than guessed.

use crate::inventory::Stack;
use std::collections::BTreeMap;

/// One `RecipePropertySet` member: a plain item or a nested `#tag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ingredient {
    Item(String),
    Tag(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmithingRecipe {
    Transform {
        template: String,
        base: Ingredient,
        addition: Ingredient,
        result: String,
    },
    Trim {
        template: String,
        base: Ingredient,
        addition: Ingredient,
        pattern: String,
    },
}

#[derive(serde::Deserialize)]
struct RawIngredient {
    #[serde(default)]
    item: Option<String>,
    #[serde(default)]
    tag: Option<String>,
}

impl RawIngredient {
    fn to_ingredient(&self) -> Option<Ingredient> {
        match (&self.item, &self.tag) {
            (Some(item), None) => Some(Ingredient::Item(bare(item).to_string())),
            (None, Some(tag)) => Some(Ingredient::Tag(bare(tag).to_string())),
            _ => None,
        }
    }
}

#[derive(serde::Deserialize)]
struct RawResult {
    id: String,
}

#[derive(serde::Deserialize)]
struct RawRecipe {
    #[serde(rename = "type")]
    kind: String,
    template: String,
    base: serde_json::Value,
    addition: serde_json::Value,
    #[serde(default)]
    result: Option<RawResult>,
    #[serde(default)]
    pattern: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawData {
    tags: BTreeMap<String, Vec<String>>,
    recipes: BTreeMap<String, RawRecipe>,
}

fn bare(value: &str) -> &str {
    value.strip_prefix("minecraft:").unwrap_or(value)
}

/// `RecipePropertySet`: the template/base/addition item sets a menu slot accepts.
#[derive(Debug, Clone, Default)]
pub struct SmithingSets {
    pub template: Vec<String>,
    pub base: Vec<String>,
    pub addition: Vec<String>,
}

pub struct SmithingData {
    pub recipes: Vec<SmithingRecipe>,
    pub sets: SmithingSets,
    /// Resolved nested tags (`#minecraft:trimmable_armor` -> its 29 members).
    tags: BTreeMap<String, Vec<String>>,
    /// `minecraft:provides_trim_material` for the eleven trim material items,
    /// pinned from `Items.java` (`*.providesTrimMaterial(...)`).
    trim_materials: BTreeMap<String, String>,
}

/// The eleven `#minecraft:trim_materials` items and the `minecraft:trim_material`
/// each provides (`Items.java` `providesTrimMaterial` registrations).
pub const TRIM_MATERIAL_PROVIDERS: [(&str, &str); 11] = [
    ("amethyst_shard", "minecraft:amethyst"),
    ("copper_ingot", "minecraft:copper"),
    ("diamond", "minecraft:diamond"),
    ("emerald", "minecraft:emerald"),
    ("gold_ingot", "minecraft:gold"),
    ("iron_ingot", "minecraft:iron"),
    ("lapis_lazuli", "minecraft:lapis"),
    ("netherite_ingot", "minecraft:netherite"),
    ("quartz", "minecraft:quartz"),
    ("redstone", "minecraft:redstone"),
    ("resin_brick", "minecraft:resin"),
];

fn read_ingredient(value: &serde_json::Value) -> Option<Ingredient> {
    if let Some(text) = value.as_str() {
        if let Some(tag) = text.strip_prefix('#') {
            return Some(Ingredient::Tag(bare(tag).to_string()));
        }
        return Some(Ingredient::Item(bare(text).to_string()));
    }
    serde_json::from_value::<RawIngredient>(value.clone()).ok()?.to_ingredient()
}

impl SmithingData {
    pub fn builtin() -> Self {
        let raw: RawData = serde_json::from_str(include_str!("../data/smithing_26_3.json"))
            .expect("pinned smithing recipe data must be valid JSON");
        let mut tags: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, values) in &raw.tags {
            tags.insert(bare(name).to_string(), values.iter().map(|v| bare(v).to_string()).collect());
        }
        let mut recipes = Vec::new();
        for (name, recipe) in &raw.recipes {
            let kind = bare(&recipe.kind);
            let Some(template) = recipe.template.strip_prefix("minecraft:").map(str::to_string) else {
                eprintln!("smithing recipe {name} has a non-vanilla template; ignored");
                continue;
            };
            let (Some(base), Some(addition)) = (read_ingredient(&recipe.base), read_ingredient(&recipe.addition)) else {
                eprintln!("smithing recipe {name} has an unsupported ingredient shape; ignored");
                continue;
            };
            match kind {
                "smithing_transform" => {
                    let Some(result) = recipe.result.as_ref()
                        .and_then(|result| result.id.strip_prefix("minecraft:").map(str::to_string)) else {
                        eprintln!("smithing recipe {name} lacks a vanilla result; ignored");
                        continue;
                    };
                    recipes.push(SmithingRecipe::Transform { template, base, addition, result });
                }
                "smithing_trim" => {
                    let Some(pattern) = recipe.pattern.as_deref()
                        .and_then(|pattern| pattern.strip_prefix("minecraft:").map(str::to_string)) else {
                        eprintln!("smithing recipe {name} lacks a vanilla trim pattern; ignored");
                        continue;
                    };
                    recipes.push(SmithingRecipe::Trim { template, base, addition, pattern });
                }
                other => eprintln!("unsupported smithing recipe type {other} in {name}; ignored"),
            }
        }
        let resolve = |tag: &str| -> Vec<String> {
            let mut out = Vec::new();
            for value in tags.get(tag).cloned().unwrap_or_default() {
                if let Some(nested) = tags.get(&value) {
                    out.extend(nested.iter().cloned());
                } else {
                    out.push(value);
                }
            }
            out
        };
        let sets = SmithingSets {
            template: recipes.iter().map(|recipe| match recipe {
                SmithingRecipe::Transform { template, .. } | SmithingRecipe::Trim { template, .. } => template.clone(),
            }).collect(),
            base: {
                let mut base: Vec<String> = recipes.iter().flat_map(|recipe| match recipe {
                    SmithingRecipe::Transform { base, .. } | SmithingRecipe::Trim { base, .. } => match base {
                        Ingredient::Item(item) => vec![item.clone()],
                        Ingredient::Tag(tag) => resolve(tag),
                    },
                }).collect();
                base.sort();
                base.dedup();
                base
            },
            addition: {
                let mut addition: Vec<String> = recipes.iter().flat_map(|recipe| match recipe {
                    SmithingRecipe::Transform { addition, .. } | SmithingRecipe::Trim { addition, .. } => match addition {
                        Ingredient::Item(item) => vec![item.clone()],
                        Ingredient::Tag(tag) => resolve(tag),
                    },
                }).collect();
                addition.sort();
                addition.dedup();
                addition
            },
        };
        let trim_materials = TRIM_MATERIAL_PROVIDERS.iter()
            .map(|(item, material)| ((*item).to_string(), (*material).to_string()))
            .collect();
        Self { recipes, sets, tags, trim_materials }
    }

    fn ingredient_matches(&self, ingredient: &Ingredient, item_name: &str) -> bool {
        match ingredient {
            Ingredient::Item(item) => item == item_name,
            Ingredient::Tag(tag) => self.tags.get(tag)
                .is_some_and(|values| values.iter().any(|value| value == item_name)
                    || values.iter().any(|value| self.tags.get(value)
                        .is_some_and(|nested| nested.iter().any(|v| v == item_name)))),
        }
    }

    /// The recipe a full template/base/addition triple matches, if any.
    pub fn find(&self, template: &Stack, base: &Stack, addition: &Stack) -> Option<&SmithingRecipe> {
        let name_of = |stack: &Stack| stack.item
            .and_then(|id| crate::items::item_registry().name_of(id as usize));
        let (Some(template_name), Some(base_name), Some(addition_name)) =
            (name_of(template), name_of(base), name_of(addition)) else { return None };
        self.recipes.iter().find(|recipe| {
            let (recipe_template, recipe_base, recipe_addition) = match recipe {
                SmithingRecipe::Transform { template, base, addition, .. }
                | SmithingRecipe::Trim { template, base, addition, .. } =>
                    (template, base, addition),
            };
            recipe_template == template_name
                && self.ingredient_matches(recipe_base, base_name)
                && self.ingredient_matches(recipe_addition, addition_name)
        })
    }

    /// `SmithingTransformRecipe#assemble`: the base stack keeps every component
    /// and only its item id changes. `SmithingTrimRecipe#assemble` copies the
    /// base and stamps the `TRIM` component from the pattern and the addition's
    /// `minecraft:provides_trim_material` component.
    pub fn assemble(
        &self,
        recipe: &SmithingRecipe,
        base: &Stack,
        addition: &Stack,
        context: &component_core::registry_context::RegistryContext,
    ) -> Option<Stack> {
        match recipe {
            SmithingRecipe::Transform { result, .. } => {
                let id = crate::items::item_registry().id_of(result)? as u32;
                Some(Stack::with_patch(id, base.count.max(1),
                    crate::inventory::component_patch(base)))
            }
            SmithingRecipe::Trim { pattern, .. } => {
                let addition_name = crate::items::item_registry()
                    .name_of(addition.item? as usize)?;
                let material = self.trim_materials.get(addition_name)?;
                let pattern_id = context.id_by_registry(
                    "minecraft:trim_pattern", &format!("minecraft:{pattern}"))?;
                let material_id = context.id_by_registry(
                    "minecraft:trim_material", material)?;
                let mut patch = crate::inventory::component_patch(base);
                patch.set(component_core::component_ids::TRIM,
                    component_core::Value::ArmorTrim(component_core::ArmorTrim {
                        material: material_id, pattern: pattern_id,
                    }));
                Some(Stack::with_patch(base.item?, base.count.max(1), patch))
            }
        }
    }

    /// `SmithingMenu.canMoveIntoInputSlots`: which input slot accepts `stack`.
    pub fn accepted_slot(&self, item_name: &str) -> Option<usize> {
        if self.sets.template.iter().any(|name| name == item_name) { return Some(0); }
        if self.sets.base.iter().any(|name| name == item_name) { return Some(1); }
        if self.sets.addition.iter().any(|name| name == item_name) { return Some(2); }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_recipe_table_resolves_nested_armor_tags() {
        let data = SmithingData::builtin();
        assert_eq!(data.recipes.len(), 30, "12 transform + 18 trim recipes");
        assert_eq!(data.sets.template.len(), 30, "one template entry per recipe");
        assert!(data.sets.base.contains(&"diamond_sword".to_string()));
        assert!(data.sets.base.contains(&"diamond_chestplate".to_string()),
            "trimmable_armor resolves through the four armor slot tags");
        assert!(data.sets.addition.contains(&"netherite_ingot".to_string()));
        assert!(data.sets.addition.contains(&"redstone".to_string()));
        assert_eq!(data.accepted_slot("netherite_upgrade_smithing_template"), Some(0));
        assert_eq!(data.accepted_slot("diamond_sword"), Some(1));
        assert_eq!(data.accepted_slot("netherite_ingot"), Some(2));
        assert_eq!(data.accepted_slot("dirt"), None);
    }
}
