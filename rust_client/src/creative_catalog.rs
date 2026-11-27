//! Fixed Minecraft Java 26.3 creative catalog generated from the pinned official oracle.
//!
//! Stack wire bytes are authoritative. `component_core` currently decodes only a
//! subset of official component kinds; unsupported entries remain in order with
//! their complete wire bytes and are intentionally not convertible to `Stack`.

use base64::Engine as _;
use serde::Deserialize;
use std::sync::OnceLock;

use crate::inventory::Stack;

const RESOURCE: &[u8] = include_bytes!("../data/creative_catalog_26_3.json");
const COMPONENT_COUNT: u32 = 122;

static OFFICIAL: OnceLock<Result<CreativeCatalog, CatalogError>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError(pub String);

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CatalogError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeCatalog {
    /// All native tab records in official registration order, including the hidden operator tab.
    pub all_tabs: Vec<CreativeTab>,
    /// Indices into `all_tabs` in the exact order exposed by `CreativeModeTabs.tabs()`.
    pub visible_tabs: Vec<usize>,
    /// Native Search tab contents in official order; duplicates are preserved.
    pub search: Vec<CreativeStack>,
    pub item_registry_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeTab {
    pub key: String,
    pub visible: bool,
    pub type_key: String,
    pub row: String,
    pub column: i32,
    pub display_name: String,
    pub display_name_component: serde_json::Value,
    pub background_texture: String,
    pub show_title: bool,
    pub can_scroll: bool,
    pub aligned_right: bool,
    pub icon: CreativeStack,
    /// Native display stacks; order and repeated item IDs are significant.
    pub entries: Vec<CreativeStack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeStack {
    pub item_key: String,
    pub item_id: u32,
    pub count: u32,
    /// Exact official ItemStack.STREAM_CODEC body (count, item ID, component patch).
    /// The serverbound creative-slot packet's slot field is separate.
    pub stack_wire: Vec<u8>,
    /// Present only when the production decoder succeeds and re-encodes byte-for-byte.
    pub decoded: Option<Stack>,
    /// IDs of component kinds the current production decoder explicitly does not support.
    pub unsupported_component_ids: Vec<u32>,
    /// English display label from the bundled language table, or stable item key fallback.
    pub display_name: String,
    /// Native tabs whose `getSearchTabDisplayItems()` contains this item and
    /// component identity. Count is ignored by the official identity check.
    pub search_tab_keys: Vec<String>,
    /// Lowercase identifiers, official English label and component strings for local filtering.
    pub search_terms: Vec<String>,
}

#[derive(Deserialize)]
struct RawCatalog {
    schema_version: u32,
    source_version: String,
    item_registry_count: u32,
    counts: RawCounts,
    tabs: Vec<RawTab>,
    search: Vec<RawStack>,
}

#[derive(Deserialize)]
struct RawCounts {
    all_tabs: usize,
    visible_tabs: usize,
    display_entries: usize,
    search_entries: usize,
    icons: usize,
    positions_with_unsupported_components: usize,
    all_stack_positions: usize,
}

#[derive(Deserialize)]
struct RawTab {
    key: String,
    visible: bool,
    type_key: String,
    row: String,
    column: i32,
    display_name: String,
    display_name_component: serde_json::Value,
    background_texture: String,
    show_title: bool,
    can_scroll: bool,
    aligned_right: bool,
    icon: RawStack,
    entries: Vec<RawStack>,
}

#[derive(Deserialize)]
struct RawStack {
    item_key: String,
    item_id: u32,
    count: u32,
    display_name_key: String,
    search_tab_keys: Vec<String>,
    search_terms: Vec<String>,
    unsupported_component_ids: Vec<u32>,
    stack_wire_base64: String,
}

/// Load and validate the bundled official catalog once. Any malformed wire,
/// count drift, or supported-stack roundtrip mismatch is returned to the caller.
pub fn official() -> Result<&'static CreativeCatalog, CatalogError> {
    match OFFICIAL.get_or_init(load_official) {
        Ok(catalog) => Ok(catalog),
        Err(error) => Err(error.clone()),
    }
}

impl CreativeCatalog {
    pub fn visible_tabs(&self) -> impl Iterator<Item = &CreativeTab> {
        self.visible_tabs.iter().map(|&index| &self.all_tabs[index])
    }

    /// Filter the native Search contents in their original order. The official
    /// oracle exports search contents, not the client SearchTree's tag index;
    /// terms therefore cover item identifiers, bundled English labels and
    /// component names/strings, but do not claim native tag-alias parity.
    pub fn search_items(&self, query: &str) -> Vec<&CreativeStack> {
        let query = query.to_lowercase();
        let terms: Vec<&str> = query.split_whitespace().collect();
        if terms.is_empty() {
            return self.search.iter().collect();
        }
        self.search
            .iter()
            .filter(|entry| {
                terms
                    .iter()
                    .all(|term| entry.search_terms.iter().any(|value| value.contains(term)))
            })
            .collect()
    }
}

fn load_official() -> Result<CreativeCatalog, CatalogError> {
    let raw: RawCatalog = serde_json::from_slice(RESOURCE)
        .map_err(|error| CatalogError(format!("creative catalog JSON: {error}")))?;
    if raw.schema_version != 2 || raw.source_version != "Minecraft Java 26.3 / protocol 777" {
        return Err(CatalogError(
            "creative catalog version/schema mismatch".into(),
        ));
    }
    if raw.item_registry_count != 1658 {
        return Err(CatalogError(format!(
            "unexpected item registry count {}",
            raw.item_registry_count
        )));
    }
    let mut positions = 0usize;
    let mut unsupported_positions = 0usize;
    let mut tabs = Vec::with_capacity(raw.tabs.len());
    let mut visible_tabs = Vec::new();
    let mut display_entries = 0usize;
    for tab in raw.tabs {
        let index = tabs.len();
        if tab.visible {
            visible_tabs.push(index);
        }
        let icon = decode_stack(tab.icon, &mut positions, &mut unsupported_positions)?;
        let entries = tab
            .entries
            .into_iter()
            .map(|entry| decode_stack(entry, &mut positions, &mut unsupported_positions))
            .collect::<Result<Vec<_>, _>>()?;
        display_entries += entries.len();
        tabs.push(CreativeTab {
            key: tab.key,
            visible: tab.visible,
            type_key: tab.type_key,
            row: tab.row,
            column: tab.column,
            display_name: tab.display_name,
            display_name_component: tab.display_name_component,
            background_texture: tab.background_texture,
            show_title: tab.show_title,
            can_scroll: tab.can_scroll,
            aligned_right: tab.aligned_right,
            icon,
            entries,
        });
    }
    let search = raw
        .search
        .into_iter()
        .map(|entry| decode_stack(entry, &mut positions, &mut unsupported_positions))
        .collect::<Result<Vec<_>, _>>()?;
    if tabs.len() != raw.counts.all_tabs
        || visible_tabs.len() != raw.counts.visible_tabs
        || display_entries != raw.counts.display_entries
        || search.len() != raw.counts.search_entries
        || tabs
            .iter()
            .filter(|tab| !tab.icon.item_key.is_empty())
            .count()
            != raw.counts.icons
        || positions != raw.counts.all_stack_positions
        || unsupported_positions != raw.counts.positions_with_unsupported_components
    {
        return Err(CatalogError(format!(
            "creative catalog count mismatch: tabs={}/{}, visible={}/{}, entries={}/{}, search={}/{}, positions={}/{}, unsupported={}/{}",
            tabs.len(), raw.counts.all_tabs, visible_tabs.len(), raw.counts.visible_tabs,
            display_entries, raw.counts.display_entries, search.len(), raw.counts.search_entries,
            positions, raw.counts.all_stack_positions, unsupported_positions,
            raw.counts.positions_with_unsupported_components
        )));
    }
    Ok(CreativeCatalog {
        all_tabs: tabs,
        visible_tabs,
        search,
        item_registry_count: raw.item_registry_count,
    })
}

fn decode_stack(
    raw: RawStack,
    positions: &mut usize,
    unsupported_positions: &mut usize,
) -> Result<CreativeStack, CatalogError> {
    *positions += 1;
    let wire = base64::engine::general_purpose::STANDARD
        .decode(raw.stack_wire_base64.as_bytes())
        .map_err(|error| CatalogError(format!("{} base64: {error}", raw.item_key)))?;
    let mut offset = 0;
    let wire_stack = match component_core::read_stack(&wire, &mut offset, 1658) {
        Ok(stack) => {
            if offset != wire.len() {
                return Err(CatalogError(format!(
                    "{} stack wire has {} trailing bytes",
                    raw.item_key,
                    wire.len() - offset
                )));
            }
            if !raw.unsupported_component_ids.is_empty() {
                return Err(CatalogError(format!(
                    "{} decoder support changed; regenerate catalog metadata",
                    raw.item_key
                )));
            }
            if stack.item != Some(raw.item_id) || stack.count != raw.count {
                return Err(CatalogError(format!(
                    "{} decoded item/count mismatch",
                    raw.item_key
                )));
            }
            let mut encoded = Vec::new();
            component_core::write_stack_checked(&mut encoded, &stack, 1658)
                .map_err(|error| CatalogError(format!("{} re-encode: {error:?}", raw.item_key)))?;
            if encoded != wire {
                return Err(CatalogError(format!(
                    "{} production stack roundtrip mismatch",
                    raw.item_key
                )));
            }
            let damage = match stack
                .patch
                .added_value(component_core::component_ids::DAMAGE)
            {
                Some(component_core::Value::Int(value)) => *value as u32,
                _ => 0,
            };
            Some(Stack {
                item: raw.item_id,
                count: raw.count,
                damage,
                patch: std::sync::Arc::new(stack.patch),
            })
        }
        Err(component_core::Error::Unsupported(id)) => {
            if !raw.unsupported_component_ids.contains(&id) {
                return Err(CatalogError(format!(
                    "{} has unrecorded unsupported component {id}",
                    raw.item_key
                )));
            }
            *unsupported_positions += 1;
            None
        }
        Err(error) => {
            return Err(CatalogError(format!(
                "{} production stack decode: {error:?}",
                raw.item_key
            )))
        }
    };
    if wire_stack.is_none() != !raw.unsupported_component_ids.is_empty() {
        return Err(CatalogError(format!(
            "{} unsupported-component metadata mismatch",
            raw.item_key
        )));
    }
    let display_name = crate::lang::translate(&raw.display_name_key)
        .map(str::to_owned)
        .unwrap_or_else(|| raw.item_key.clone());
    let mut search_terms = raw.search_terms;
    search_terms.push(display_name.to_lowercase());
    search_terms.sort();
    search_terms.dedup();
    Ok(CreativeStack {
        item_key: raw.item_key,
        item_id: raw.item_id,
        count: raw.count,
        stack_wire: wire,
        decoded: wire_stack,
        unsupported_component_ids: raw.unsupported_component_ids,
        display_name,
        search_tab_keys: raw.search_tab_keys,
        search_terms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_catalog_counts_and_order_are_complete() {
        let catalog = official().expect("official creative catalog loads");
        assert_eq!(catalog.all_tabs.len(), 14);
        assert_eq!(catalog.visible_tabs.len(), 13);
        assert_eq!(
            catalog
                .all_tabs
                .iter()
                .map(|tab| tab.entries.len())
                .sum::<usize>(),
            4_123
        );
        assert_eq!(catalog.search.len(), 2_000);
        assert_eq!(
            catalog
                .all_tabs
                .iter()
                .filter(|tab| tab.icon.item_id > 0)
                .count(),
            14
        );
        assert_eq!(catalog.item_registry_count, 1_658);
        assert_eq!(catalog.search_items("").len(), 2_000);
        let door = catalog
            .all_tabs
            .iter()
            .flat_map(|tab| tab.entries.iter())
            .find(|entry| entry.item_key == "minecraft:spruce_door")
            .expect("native spruce door display entry");
        assert_eq!(door.display_name, "Spruce Door");
        assert!(door.search_tab_keys.iter().any(|key| key == "minecraft:building_blocks"));
        let chest = catalog
            .all_tabs
            .iter()
            .flat_map(|tab| tab.entries.iter())
            .find(|entry| entry.item_key == "minecraft:chest")
            .expect("native chest display entry");
        assert!(chest.search_tab_keys.iter().any(|key| key == "minecraft:functional_blocks"));
    }

    #[test]
    fn same_item_variants_preserve_wire_and_unsupported_status() {
        let catalog = official().expect("official creative catalog loads");
        let paintings: Vec<_> = catalog
            .all_tabs
            .iter()
            .flat_map(|tab| &tab.entries)
            .filter(|entry| entry.item_key == "minecraft:painting")
            .collect();
        let painting_variants: Vec<_> = paintings
            .iter()
            .copied()
            .filter(|entry| entry.unsupported_component_ids.contains(&109))
            .collect();
        let plain_paintings: Vec<_> = paintings
            .iter()
            .copied()
            .filter(|entry| !entry.unsupported_component_ids.contains(&109))
            .collect();
        // The official tab has both unpatched default paintings and distinct
        // component-bearing painting/variant stacks; item ID alone is not a
        // sufficient acceptance key.
        assert_eq!(paintings.len(), 96);
        assert_eq!(painting_variants.len(), 94);
        assert_eq!(plain_paintings.len(), 2);
        assert!(painting_variants
            .iter()
            .all(|entry| entry.decoded.is_none()));
        assert!(plain_paintings.iter().all(|entry| entry.decoded.is_some()));
        assert!(painting_variants
            .windows(2)
            .any(|pair| pair[0].stack_wire != pair[1].stack_wire));

        let enchanted_books: Vec<_> = catalog
            .all_tabs
            .iter()
            .flat_map(|tab| &tab.entries)
            .filter(|entry| entry.item_key == "minecraft:enchanted_book")
            .collect();
        assert!(enchanted_books.len() > 2);
        assert!(enchanted_books.iter().all(|entry| entry.decoded.is_some()));
        assert!(enchanted_books.windows(2).any(|pair| {
            pair[0].item_id == pair[1].item_id && pair[0].stack_wire != pair[1].stack_wire
        }));
    }

    #[test]
    fn unsupported_positions_remain_present_but_non_decodable() {
        let catalog = official().expect("official creative catalog loads");
        let entries = catalog
            .all_tabs
            .iter()
            .flat_map(|tab| std::iter::once(&tab.icon).chain(tab.entries.iter()))
            .chain(catalog.search.iter());
        let mut total = 0;
        let mut unsupported = 0;
        for entry in entries {
            total += 1;
            if entry.unsupported_component_ids.is_empty() {
                assert!(entry.decoded.is_some());
            } else {
                unsupported += 1;
                assert!(entry.decoded.is_none());
                assert!(!entry.stack_wire.is_empty());
            }
        }
        assert_eq!(total, 6_137);
        assert_eq!(unsupported, 215);
    }
}
