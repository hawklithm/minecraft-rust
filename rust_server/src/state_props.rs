//! E97 (M4-2): `(block, props) -> wire state id` — the reverse of
//! `block_states.rs`.
//!
//! `work/DumpStateProps.java` proved the layout: within a block, state ids are
//! the cartesian product of its declared properties with the **last declared
//! property varying fastest**, i.e.
//!
//! ```text
//! index = Σ index_i · Π(len_{i+1..n})
//! state = state_of(block) + index
//! ```
//!
//! Verified on the dumped samples:
//! `redstone_wall_torch` 8557 = (north, lit), 8558 = (north, unlit),
//! 8559 = (south, lit).
//!
//! The table ships as one flat string (`state_props_data::BLOCK_PROPS_RAW`) and
//! is parsed once into a `OnceLock` — a literal array of 884 nested
//! `&[&str]` values kept rustc busy for 20+ minutes.

use std::collections::HashMap;
use std::sync::OnceLock;

/// One block's state definition.
#[derive(Debug)]
pub struct BlockProps {
    pub block_id: u32,
    pub name: &'static str,
    /// Declared order; the last entry varies fastest in the state id.
    pub props: Vec<(&'static str, Vec<&'static str>)>,
    /// `stateCount` from the block-state registry (checksum for the table).
    pub state_count: u32,
}

struct Table {
    by_id: HashMap<u32, BlockProps>,
    by_name: HashMap<&'static str, u32>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut by_id: HashMap<u32, BlockProps> = HashMap::new();
        for line in crate::state_props_data::BLOCK_PROPS_RAW.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut cells = line.split('|');
            let Some(block_id) = cells.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Some(name) = cells.next() else { continue };
            let rest: Vec<&'static str> = cells.collect();
            let mut props: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
            let mut state_count = 0u32;
            for (i, cell) in rest.iter().enumerate() {
                if i + 1 == rest.len() {
                    state_count = cell.parse().unwrap_or(0);
                } else if let Some((pname, values)) = cell.split_once('=') {
                    props.push((pname, values.split(',').collect()));
                }
            }
            by_id.insert(
                block_id,
                BlockProps {
                    block_id,
                    name,
                    props,
                    state_count,
                },
            );
        }
        let by_name = by_id.values().map(|b| (b.name, b.block_id)).collect();
        Table { by_id, by_name }
    })
}

/// The state definition of `block_id`, when the block has any properties.
pub fn block_props(block_id: u32) -> Option<&'static BlockProps> {
    table().by_id.get(&block_id)
}

/// Look up a block by its registry name (with or without the `minecraft:` prefix).
pub fn block_props_by_name(name: &str) -> Option<&'static BlockProps> {
    let t = table();
    if let Some(id) = t.by_name.get(name) {
        return t.by_id.get(id);
    }
    let full: &'static str = t
        .by_name
        .keys()
        .copied()
        .find(|n| n.strip_prefix("minecraft:") == Some(name))?;
    t.by_name.get(full).and_then(|id| t.by_id.get(id))
}

/// Cartesian index of `props` inside `def`.
///
/// Returns `None` when a property is missing, unknown or holds an invalid value
/// — callers then fall back to the block's default state instead of guessing.
pub fn prop_index(def: &BlockProps, props: &[(&str, &str)]) -> Option<u32> {
    let mut index = 0u32;
    for (name, values) in def.props.iter() {
        let want = props.iter().find(|(n, _)| *n == *name).map(|(_, v)| *v)?;
        let pos = values.iter().position(|v| *v == want)? as u32;
        index = index * values.len() as u32 + pos;
    }
    Some(index)
}

/// E101: first state id of `block_id` (running sum of `STATE_COUNT`).
///
/// This is **not** `state_of(block)`: 677 of the 884 multi-state blocks have
/// their default state at a non-zero cartesian index (`oak_stairs`: base 5463,
/// default 5474 → defaultIndex 11; `oak_wall_sign`: base 7415, default 7416).
pub fn base_state(block_id: u32) -> Option<u32> {
    crate::block_states_data::STATE_BASE
        .get(block_id as usize)
        .copied()
}

/// `(block, props)` -> wire state id. Properties missing from `props` are
/// filled from the block's **default** state, so a partial list like
/// `oak_fence[north=true,south=true]` still resolves — matching vanilla's
/// `BlockState#setValue`, where you name only what you change.
///
/// Returns `None` when the block has no property table, when a supplied
/// property name does not exist on the block, or when a supplied value is not
/// one of that property's allowed values.
pub fn state_id(block_id: u32, props: &[(&str, &str)]) -> Option<u32> {
    let def = block_props(block_id)?;
    // Defaults for every declared property, in declaration order.
    let defaults: Vec<(&'static str, &'static str)> =
        state_values(crate::block_states::state_of(block_id))
            .map(|(_, v)| v)
            .unwrap_or_default();
    // Reject property names the block does not have.
    for (n, _) in props {
        if !def.props.iter().any(|(dn, _)| dn == n) {
            return None;
        }
    }
    // Same cartesian fold as `prop_index`, but with per-property fallback.
    let mut index = 0u32;
    for (name, values) in def.props.iter() {
        let value: &str = match props.iter().find(|(n, _)| *n == *name) {
            Some((_, v)) => {
                if !values.contains(v) {
                    return None;
                }
                v
            }
            None => *defaults.iter().find(|(n, _)| *n == *name).map(|(_, v)| v)?,
        };
        let pos = values.iter().position(|v| *v == value)? as u32;
        index = index * values.len() as u32 + pos;
    }
    Some(base_state(block_id)? + index)
}

/// `(block, props)` → wire state id, falling back to the default state when the
/// property list does not match the definition (missing / unknown / mistyped).
pub fn state_id_or_default(block_id: u32, props: &[(&str, &str)]) -> u32 {
    state_id(block_id, props).unwrap_or_else(|| crate::block_states::state_of(block_id))
}

/// One state's property values, in declaration order.
pub fn state_values(state_id: u32) -> Option<(&'static str, Vec<(&'static str, &'static str)>)> {
    let block_id = crate::block_states::block_of_state(state_id)?;
    let def = block_props(block_id)?;
    let base = base_state(block_id)?;
    let mut idx = state_id.checked_sub(base)?;
    let mut pairs: Vec<(&'static str, &'static str)> = Vec::with_capacity(def.props.len());
    for (name, values) in def.props.iter().rev() {
        let len = values.len() as u32;
        let pos = (idx % len) as usize;
        idx /= len;
        pairs.push((*name, values[pos]));
    }
    pairs.reverse();
    Some((def.name, pairs))
}

/// Parse the Native 26.3 palette spelling `block[prop=value,...]` into its
/// registered block id and global state id. Bare block names mean the default
/// state. Invalid syntax or any unknown/duplicate property fails closed.
pub fn parse_native_state_name(name: &str) -> Result<(u32, u32), String> {
    let Some(open) = name.find('[') else {
        if name.contains(']') {
            return Err(format!("malformed Native block state {name:?}"));
        }
        let block = crate::worldgen::block_id(name)
            .ok_or_else(|| format!("unknown Native block {name}"))?;
        return Ok((block, crate::block_states::state_of(block)));
    };
    if !name.ends_with(']') || name[open + 1..name.len() - 1].chars().any(|c| c == '[' || c == ']') {
        return Err(format!("malformed Native block state {name:?}"));
    }
    let block_name = &name[..open];
    let def = block_props_by_name(block_name)
        .ok_or_else(|| format!("unknown or propertyless Native block {block_name}"))?;
    let body = &name[open + 1..name.len() - 1];
    if body.is_empty() {
        return Err(format!("empty property list in Native block state {name:?}"));
    }
    let mut props = Vec::new();
    for item in body.split(',') {
        let Some((key, value)) = item.split_once('=') else {
            return Err(format!("malformed property {item:?} in Native block state {name:?}"));
        };
        if key.is_empty() || value.is_empty() || value.contains('=')
            || props.iter().any(|(seen, _)| *seen == key)
        {
            return Err(format!("invalid or duplicate property {key:?} in Native block state {name:?}"));
        }
        props.push((key, value));
    }
    let state = state_id(def.block_id, &props)
        .ok_or_else(|| format!("invalid properties in Native block state {name:?}"))?;
    Ok((def.block_id, state))
}

/// Canonical Native palette spelling for a global state ID.
pub fn native_state_name(state_id: u32) -> Result<String, String> {
    let block = crate::block_states::block_of_state(state_id)
        .ok_or_else(|| format!("unknown Native block state id {state_id}"))?;
    let block_name = crate::worldgen::block_name(block);
    if crate::block_states::state_of(block) == state_id {
        return Ok(block_name);
    }
    let Some((_, props)) = state_values(state_id) else {
        return Err(format!("state id {state_id} has no registered property definition"));
    };
    Ok(format!("{}[{}]", block_name, props.iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>().join(",")))
}

/// Property value of `state_id` by name.
pub fn state_value(state_id: u32, prop: &str) -> Option<&'static str> {
    state_values(state_id)
        .and_then(|(_, pairs)| pairs.into_iter().find(|(n, _)| *n == prop).map(|(_, v)| v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wall_torch() -> u32 {
        crate::worldgen::block_id("wall_torch").expect("wall_torch")
    }

    #[test]
    fn facing_maps_to_the_dumped_ids() {
        let b = wall_torch();
        // Dump: 4927=north 4928=south 4929=west 4930=east.
        assert_eq!(state_id(b, &[("facing", "north")]), Some(4927));
        assert_eq!(state_id(b, &[("facing", "south")]), Some(4928));
        assert_eq!(state_id(b, &[("facing", "west")]), Some(4929));
        assert_eq!(state_id(b, &[("facing", "east")]), Some(4930));
        // The default state (no props) is the same as `state_of`.
        assert_eq!(crate::block_states::state_of(b), 4927);
    }

    #[test]
    fn base_is_the_running_sum_not_the_default_state() {
        let stairs = crate::worldgen::block_id("oak_stairs").expect("oak_stairs");
        // base 5463, default 5474 (defaultIndex 11).
        assert_eq!(base_state(stairs), Some(5463));
        assert_eq!(crate::block_states::state_of(stairs), 5474);
        // The default property combination must land back on the default state.
        assert_eq!(
            state_id(
                stairs,
                &[
                    ("facing", "north"),
                    ("half", "bottom"),
                    ("shape", "straight"),
                    ("waterlogged", "false"),
                ]
            ),
            Some(5474)
        );
        // And a distinct combination moves off it.
        assert_eq!(
            state_id(
                stairs,
                &[
                    ("facing", "north"),
                    ("half", "top"),
                    ("shape", "straight"),
                    ("waterlogged", "true"),
                ]
            ),
            Some(5463)
        );
    }

    #[test]
    fn wall_signs_land_on_the_dumped_ids() {
        let sign = crate::worldgen::block_id("oak_wall_sign").expect("oak_wall_sign");
        // base 7415, default (north, waterlogged=false) = 7416.
        assert_eq!(base_state(sign), Some(7415));
        assert_eq!(
            state_id(sign, &[("facing", "north"), ("waterlogged", "false")]),
            Some(7416)
        );
        assert_eq!(
            state_id(sign, &[("facing", "north"), ("waterlogged", "true")]),
            Some(7415)
        );
    }

    #[test]
    fn two_property_blocks_vary_the_last_one_fastest() {
        let b = crate::worldgen::block_id("redstone_wall_torch").expect("redstone_wall_torch");
        // Dump: 8557=north/lit 8558=north/unlit 8559=south/lit.
        assert_eq!(state_id(b, &[("facing", "north"), ("lit", "true")]), Some(8557));
        assert_eq!(state_id(b, &[("facing", "north"), ("lit", "false")]), Some(8558));
        assert_eq!(state_id(b, &[("facing", "south"), ("lit", "true")]), Some(8559));
    }

    #[test]
    fn missing_props_are_filled_from_the_default_state() {
        let b = wall_torch();
        let dflt = crate::block_states::state_of(b);
        // An empty list resolves to the default state (every prop defaulted).
        assert_eq!(state_id(b, &[]), Some(dflt));
        // A bad *value* is still rejected, and `_or_default` falls back.
        assert_eq!(state_id(b, &[("facing", "up")]), None);
        assert_eq!(state_id_or_default(b, &[("facing", "up")]), dflt);
        // A bogus *name* is rejected too.
        assert_eq!(state_id(b, &[("bogus", "north")]), None);
        assert_eq!(state_id_or_default(b, &[("bogus", "north")]), dflt);
    }

    /// E133: a partial list must resolve to the state it describes, not fall
    /// back to the default. This is what made fences lose their arms:
    /// `oak_fence[north=true,south=true,east=false,west=false]` names 4 of the
    /// 5 properties, so the old `props.len() == def.props.len()` check failed.
    #[test]
    fn partial_prop_lists_resolve_instead_of_falling_back() {
        let fence = crate::worldgen::block_id("oak_fence").expect("oak_fence");
        let dflt = crate::block_states::state_of(fence);

        let none = state_id(fence, &[
            ("north", "false"), ("south", "false"),
            ("east", "false"), ("west", "false"),
        ]).expect("all-false fence");
        assert_eq!(none, dflt, "all-false is the default state");

        let ns = state_id(fence, &[("north", "true"), ("south", "true")])
            .expect("north+south fence");
        assert_ne!(ns, dflt, "a partial list must not fall back");
        let (_, pairs) = state_values(ns).expect("props of the resolved state");
        assert!(pairs.contains(&("north", "true")), "{pairs:?}");
        assert!(pairs.contains(&("south", "true")), "{pairs:?}");
        assert!(pairs.contains(&("east", "false")), "{pairs:?}");
        // `waterlogged` was not supplied, so it must come from the default.
        assert!(pairs.contains(&("waterlogged", "false")), "{pairs:?}");

        // Four-way connection differs from the two-way one.
        let all = state_id(fence, &[
            ("north", "true"), ("south", "true"),
            ("east", "true"), ("west", "true"),
        ]).expect("four-way fence");
        assert_ne!(all, ns, "four-way must differ from two-way");
    }

    #[test]
    fn state_values_round_trips() {
        let (name, pairs) = state_values(8559).expect("state 8559");
        assert_eq!(name, "minecraft:redstone_wall_torch");
        assert!(pairs.contains(&("facing", "south")), "{pairs:?}");
        assert!(pairs.contains(&("lit", "true")), "{pairs:?}");
        assert_eq!(state_value(8558, "lit"), Some("false"));
        assert_eq!(state_value(4927, "facing"), Some("north"));
    }

    #[test]
    fn native_palette_state_names_round_trip_all_registered_states() {
        let total: u32 = crate::block_states_data::STATE_COUNT.iter().map(|n| *n as u32).sum();
        for state in 0..total {
            let name = native_state_name(state).unwrap_or_else(|e| panic!("state {state}: {e}"));
            let (block, parsed) = parse_native_state_name(&name).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(crate::block_states::block_of_state(state), Some(block), "{name}");
            assert_eq!(parsed, state, "{name}");
        }
    }

    #[test]
    fn native_palette_rejects_malformed_or_unknown_properties() {
        for bad in [
            "minecraft:grass_block[snowy=maybe]",
            "minecraft:grass_block[snowy=true,snowy=false]",
            "minecraft:grass_block[unknown=true]",
            "minecraft:grass_block[snowy=true",
            "minecraft:grass_block[]",
        ] {
            assert!(parse_native_state_name(bad).is_err(), "accepted {bad}");
        }
        assert_eq!(parse_native_state_name("minecraft:grass_block[snowy=true]").unwrap().1, 8);
    }

    #[test]
    fn lookup_by_name_handles_both_forms() {
        assert!(block_props_by_name("wall_torch").is_some());
        assert!(block_props_by_name("minecraft:wall_torch").is_some());
        assert!(block_props_by_name("stone").is_none(), "stone has no props");
    }

    #[test]
    fn the_table_covers_every_block_with_properties() {
        let t = table();
        assert_eq!(t.by_id.len(), 884, "blocks with properties");
        let total: u32 = t.by_id.values().map(|b| b.state_count).sum();
        assert_eq!(total, 35_321, "states covered by the table");
    }
}
