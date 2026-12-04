//! `LoomMenu` (26.3): banner pattern selection and application, replicated from
//! `LoomMenu` / `BannerPatternLayers` in the pinned `server-26.3.jar`.
//!
//! Evidence:
//!  - `LoomMenu` slots: banner 0, dye 1, pattern 2, result 3 (derived, no
//!    placement), then the standard 36 player slots; data slot 0 is
//!    `selectedBannerPatternIndex`.
//!  - `slotsChanged` clears the result when the banner or dye slot is empty,
//!    resolves the selectable patterns from the pattern item (or
//!    `#minecraft:banner_pattern/no_item_required` when the slot is empty),
//!    auto-selects a single candidate, and refuses to apply once the banner
//!    already carries six layers.
//!  - `setupResultSlot` copies the banner with count 1 and appends
//!    `(pattern, dyeColor)` to `BANNER_PATTERNS`.
//!  - `onTake` removes one banner and one dye; `clickMenuButton` selects an
//!    index into the current candidate list.
//!
//! The pattern/item tables are extracted verbatim from the pinned jar into
//! `data/banner_patterns_26_3.json`.

use std::collections::BTreeMap;

/// `LoomMenu` container slots: banner, dye, pattern, result.
pub const LOOM_SLOTS: usize = 4;
pub const LOOM_BANNER_SLOT: i16 = 0;
pub const LOOM_DYE_SLOT: i16 = 1;
pub const LOOM_PATTERN_SLOT: i16 = 2;
pub const LOOM_RESULT_SLOT: i16 = 3;
/// `BannerPatternLayers` refuses more than six layers.
pub const MAX_BANNER_LAYERS: usize = 6;

/// `DyeColor` ordinals in the pinned `DyeColor` declaration order; the wire and
/// component use these ids.
pub const DYE_COLORS: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink",
    "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red",
    "black",
];

#[derive(serde::Deserialize)]
struct RawData {
    no_item_required: Vec<String>,
    pattern_items: BTreeMap<String, Vec<String>>,
    loom_patterns: Vec<String>,
    dyes: Vec<String>,
}

pub struct BannerPatternData {
    /// `#minecraft:banner_pattern/no_item_required` in registry order.
    pub no_item_required: Vec<String>,
    /// `PROVIDES_BANNER_PATTERNS` per pattern-item, in tag order.
    pattern_items: BTreeMap<String, Vec<String>>,
    /// `#minecraft:item/loom_patterns` (the 10 pattern items).
    pub loom_patterns: Vec<String>,
    /// `#minecraft:item/dyes` (the 16 dye items).
    pub dyes: Vec<String>,
}

impl BannerPatternData {
    pub fn builtin() -> Self {
        let raw: RawData = serde_json::from_str(include_str!("../data/banner_patterns_26_3.json"))
            .expect("pinned banner pattern data must be valid JSON");
        Self {
            no_item_required: raw.no_item_required,
            // The pinned per-pattern tags are keyed by pattern name; the loom
            // receives the *item* (`<pattern>_banner_pattern`).
            pattern_items: raw.pattern_items.into_iter()
                .map(|(pattern, values)| (format!("{pattern}_banner_pattern"), values))
                .collect(),
            loom_patterns: raw.loom_patterns,
            dyes: raw.dyes,
        }
    }

    /// `LoomMenu.getSelectablePatterns`: the candidates for the current pattern
    /// stack. An empty stack offers every `no_item_required` pattern.
    pub fn selectable(&self, pattern_item: Option<&str>) -> Vec<String> {
        match pattern_item {
            None => self.no_item_required.clone(),
            Some(name) => self.pattern_items.get(name).cloned().unwrap_or_default(),
        }
    }

    /// `LoomMenu.isPatternItem`: `#loom_patterns` **and** the
    /// `provides_banner_patterns` component.
    pub fn is_pattern_item(&self, name: &str) -> bool {
        self.loom_patterns.iter().any(|item| item == name)
    }

    /// `LoomMenu.isDyeItem`: `#loom_dyes` (`#dyes`) **and** the `dye` component.
    pub fn is_dye_item(&self, name: &str) -> bool {
        self.dyes.iter().any(|item| item == name)
    }

    /// `DyeColor` id for a dye item (`white_dye` -> 0).
    pub fn dye_color_id(&self, name: &str) -> Option<u32> {
        let color = name.strip_suffix("_dye")?;
        DYE_COLORS.iter().position(|entry| *entry == color).map(|id| id as u32)
    }

    /// `BannerPatternLayers` in its native NBT shape:
    /// `[{pattern: "minecraft:<path>", color: "<DyeColor name>"}]`.
    pub fn banner_layers(stack: &crate::inventory::Stack) -> Vec<(String, String)> {
        let Some(component_core::Value::Component(component_core::Tag::List(_, entries))) =
            stack.effective_value(component_core::component_ids::BANNER_PATTERNS) else {
            return Vec::new();
        };
        entries.iter().filter_map(|entry| {
            let component_core::Tag::Compound(fields) = entry else { return None };
            let key = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
            let text = |name: &str| match fields.get(&key(name)) {
                Some(component_core::Tag::String(value)) => String::from_utf16(value).ok(),
                _ => None,
            };
            Some((text("pattern")?, text("color")?))
        }).collect()
    }

    /// `BannerPatternLayers.Builder().addAll(layers).add(pattern, color)`.
    pub fn with_added_layer(
        stack: &crate::inventory::Stack,
        pattern: &str,
        color: &str,
    ) -> Option<crate::inventory::Stack> {
        let mut layers = match stack.effective_value(component_core::component_ids::BANNER_PATTERNS) {
            Some(component_core::Value::Component(component_core::Tag::List(_, entries))) => entries.clone(),
            _ => Vec::new(),
        };
        if layers.len() >= MAX_BANNER_LAYERS { return None; }
        let mut entry: std::collections::BTreeMap<Vec<u16>, component_core::Tag> = Default::default();
        entry.insert("pattern".encode_utf16().collect(),
            component_core::Tag::literal(&format!("minecraft:{pattern}")));
        entry.insert("color".encode_utf16().collect(),
            component_core::Tag::literal(color));
        layers.push(component_core::Tag::Compound(entry));
        let mut patch = crate::inventory::component_patch(stack);
        patch.set(component_core::component_ids::BANNER_PATTERNS,
            component_core::Value::Component(component_core::Tag::List(10, layers)));
        let mut result = crate::inventory::Stack::with_patch(stack.item?, 1, patch);
        result.set_repair_cost(stack.repair_cost());
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_banner_tables_match_the_jar() {
        let data = BannerPatternData::builtin();
        assert_eq!(data.no_item_required.len(), 32);
        assert_eq!(data.loom_patterns.len(), 10);
        assert_eq!(data.dyes.len(), 16);
        assert!(data.is_pattern_item("flower_banner_pattern"));
        assert!(!data.is_pattern_item("white_banner"));
        assert!(data.is_dye_item("red_dye"));
        assert_eq!(data.dye_color_id("red_dye"), Some(14));
        assert_eq!(data.dye_color_id("black_dye"), Some(15));
        assert_eq!(data.dye_color_id("netherite_ingot"), None);
        // An empty pattern slot offers the 32 no-item patterns; a pattern item
        // offers only the patterns its tag provides.
        assert_eq!(data.selectable(None).len(), 32);
        assert_eq!(data.selectable(Some("flower_banner_pattern")),
            vec!["flower".to_string()]);
        // The pinned tag maps the `bordure_indented` pattern item onto the
        // legacy `curly_border` banner pattern.
        assert_eq!(data.selectable(Some("bordure_indented_banner_pattern")),
            vec!["curly_border".to_string()]);
        assert_eq!(data.selectable(Some("field_masoned_banner_pattern")),
            vec!["bricks".to_string()]);
    }
}
