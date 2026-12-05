//! Server-side piercing ray selection for the currently modeled living entities.
use crate::block_interaction::{BlockWorld, PLAYER_EYE_HEIGHT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target { Player(u64), Mob(u32) }

fn entry(start: [f64; 3], end: [f64; 3], min: [f64; 3], max: [f64; 3]) -> Option<f64> {
    let mut near: f64 = 0.0;
    let mut far: f64 = 1.0;
    for axis in 0..3 {
        let d = end[axis] - start[axis];
        if d.abs() < 1e-12 {
            if start[axis] < min[axis] || start[axis] > max[axis] { return None; }
        } else {
            let a = (min[axis] - start[axis]) / d;
            let b = (max[axis] - start[axis]) / d;
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far { return None; }
        }
    }
    (far >= 0.0 && near <= 1.0).then_some(near.clamp(0.0, 1.0))
}

fn interpolate(start: [f64; 3], end: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| start[i] + (end[i] - start[i]) * t)
}

/// Clip against state-derived collision boxes. Unloaded/unknown collision cells
/// intersected by the ray conservatively stop it; no chunk is generated here.
fn block_clip(state_at: &impl Fn((i32, i32, i32)) -> Option<u32>, start: [f64; 3], end: [f64; 3]) -> Option<f64> {
    let table = match component_core::voxel::table() { Ok(table) => table, Err(_) => return Some(0.0) };
    let max_off = table.max_offset();
    let min_off = table.min_offset();
    let low: [i32; 3] = std::array::from_fn(|i| (start[i].min(end[i]) - max_off[i] - 1e-7).floor() as i32);
    let high: [i32; 3] = std::array::from_fn(|i| (start[i].max(end[i]) - min_off[i] + 1e-7).floor() as i32);
    let mut first: Option<f64> = None;
    for x in low[0]..=high[0] { for y in low[1]..=high[1] { for z in low[2]..=high[2] {
        let origin = [x as f64, y as f64, z as f64];
        let Some(state) = state_at((x, y, z)) else {
            if let Some(t) = entry(start, end, origin, origin.map(|v| v + 1.0)) {
                first = Some(first.map_or(t, |old| old.min(t)));
            }
            continue;
        };
        let Some(shape) = table.shape_at(state, [x, y, z]) else {
            if let Some(t) = entry(start, end, origin, origin.map(|v| v + 1.0)) {
                first = Some(first.map_or(t, |old| old.min(t)));
            }
            continue;
        };
        for bounds in shape.boxes() {
            let offset = shape.offset();
            let min = std::array::from_fn(|i| origin[i] + offset[i] + bounds.min[i]);
            let max = std::array::from_fn(|i| origin[i] + offset[i] + bounds.max[i]);
            if let Some(t) = entry(start, end, min, max) {
                first = Some(first.map_or(t, |old| old.min(t)));
            }
        }
    } } }
    first
}

/// CollisionGetter.clipIncludingBorder clamps the block hit (or miss endpoint)
/// only when the ray starts inside the world border and ends outside it.
fn clip_including_border_with(world: &BlockWorld, state_at: &impl Fn((i32, i32, i32)) -> Option<u32>,
    start: [f64; 3], end: [f64; 3]) -> [f64; 3] {
    let mut hit = interpolate(start, end, block_clip(state_at, start, end).unwrap_or(1.0));
    if world.border_contains(start[0], start[2]) && !world.border_contains(hit[0], hit[2]) {
        let (x, z) = world.border_clamp(hit[0], hit[2]);
        hit[0] = x;
        hit[2] = z;
    }
    hit
}

#[cfg(test)]
fn clip_including_border(world: &BlockWorld, start: [f64; 3], end: [f64; 3]) -> [f64; 3] {
    clip_including_border_with(world, &|pos| world.block(pos).map(|_| world.state_at(pos)), start, end)
}

pub(crate) fn dimension_living_targets(worlds: &crate::world_set::WorldSet, attacker: u64) -> Vec<Target> {
    use crate::storage::DimensionKey;
    let world = worlds.legacy_overworld();
    let dimension = world.player_dimension(attacker);
    let state_at = |pos| match dimension {
        DimensionKey::Overworld => world.block(pos).map(|_| world.state_at(pos)),
        DimensionKey::TheNether => worlds.nether_state(pos),
        DimensionKey::TheEnd => worlds.end_state(pos),
    };
    living_targets_with(world, attacker, &state_at)
}

/// `ProjectileUtil.getHitEntitiesAlong`: attack starts at the minimum range,
/// clips to the first block, and can hit multiple living entities on the ray.
/// Dynamic shapes and nonliving entity
/// interactions are not yet fully represented by the server's world model.
pub(crate) fn living_targets(world: &BlockWorld, attacker: u64) -> Vec<Target> {
    // This ray currently reads the legacy Overworld's block and entity maps.
    // Do not attack through another level's terrain until it accepts a
    // dimension-owned collision view.
    if world.player_dimension(attacker) != crate::storage::DimensionKey::Overworld { return Vec::new(); }
    living_targets_with(world, attacker, &|pos| world.block(pos).map(|_| world.state_at(pos)))
}

fn living_targets_with(world: &BlockWorld, attacker: u64, state_at: &impl Fn((i32, i32, i32)) -> Option<u32>) -> Vec<Target> {
    let Some(&(x, y, z)) = world.players.get(&attacker) else { return Vec::new() };
    let (yaw, pitch) = world.player_rot.get(&attacker).copied().unwrap_or((0.0, 0.0));
    if !yaw.is_finite() || !pitch.is_finite() { return Vec::new(); }
    let yaw = f64::from(yaw).to_radians();
    let pitch = f64::from(pitch).to_radians();
    let look = [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()];
    let eye = [x, y + PLAYER_EYE_HEIGHT, z];
    let creative = world.player_vitals(attacker).is_some_and(|v| v.game_mode == crate::vitals::GameMode::Creative);
    let range = world.main_hand_attack_range(attacker, creative);
    let (min, base_max) = (range.effective_min_range(creative), range.effective_max_range(creative));
    if !min.is_finite() || !base_max.is_finite() || min < 0.0 || base_max < min || base_max > 64.0 { return Vec::new(); }
    let movement = world.player_known_movement.get(&attacker).copied().unwrap_or((0.0, 0.0, 0.0));
    let forward = movement.0 * look[0] + movement.1 * look[1] + movement.2 * look[2];
    if !forward.is_finite() { return Vec::new(); }
    let max = base_max + forward.max(0.0);
    // This server does not yet enforce Native's moved-too-quickly rejection;
    // bound the scan until movement admission supplies that guarantee.
    if max > 64.0 { return Vec::new(); }
    let from = std::array::from_fn(|i| eye[i] + look[i] * min);
    let end = std::array::from_fn(|i| eye[i] + look[i] * max);
    let to = clip_including_border_with(world, state_at, eye, end);
    let distance_sq = |point: [f64; 3]| (0..3).map(|i| (point[i] - eye[i]).powi(2)).sum::<f64>();
    if distance_sq(to) < distance_sq(from) { return Vec::new(); }
    let mut targets = Vec::new();
    let mut add = |target, bounds: crate::core::Aabb| {
        let min = [bounds.min_x, bounds.min_y, bounds.min_z];
        let max = [bounds.max_x, bounds.max_y, bounds.max_z];
        let exact = entry(from, to, min, max);
        let margin = range.hitbox_margin.max(0.0);
        let hit = exact.or_else(|| {
            let inflated_min = min.map(|v| v - margin);
            let inflated_max = max.map(|v| v + margin);
            let t = entry(from, to, inflated_min, inflated_max)?;
            let outside = interpolate(from, to, t);
            let center = std::array::from_fn(|i| (min[i] + max[i]) * 0.5);
            let clipped = clip_including_border_with(world, state_at, outside, center);
            entry(outside, clipped, min, max).map(|_| t)
        });
        if let Some(t) = hit { targets.push((t, target)); }
    };
    for (&key, &id) in &world.player_entity_ids {
        if key == attacker || !world.arrow_can_hit_player(Some(attacker), key) { continue; }
        if world.player_vitals(key).is_some_and(|v| v.is_dead() || v.game_mode == crate::vitals::GameMode::Spectator) { continue; }
        if let Some((_, bounds, _)) = world.attack_target_facts(attacker, id) { add(Target::Player(key), bounds); }
    }
    if world.player_dimension(attacker) == crate::storage::DimensionKey::Overworld {
        for (&id, mob) in &world.mobs {
            if !world.is_mob_dying(id) { add(Target::Mob(id), crate::block_interaction::mob_aabb(mob.pos(), mob.entity_type)); }
        }
    }
    targets.sort_by(|a, b| a.0.total_cmp(&b.0));
    targets.into_iter().map(|(_, target)| target).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_known_movement_extends_spear_range_but_backward_does_not() {
        let mut world = BlockWorld::new(9);
        world.get_or_generate(0, 0);
        for x in 6..=10 { for y in 99..=103 { for z in 6..=15 {
            world.set_block((x, y, z), crate::worldgen::AIR);
        } } }
        let (attacker, victim) = (21, 22);
        for (key, z) in [(attacker, 8.0), (victim, 13.0)] {
            world.set_player_pos(key, (8.0, 100.0, z));
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
        }
        let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, crate::inventory::Stack::of(spear, 1));
        world.set_player_rot(attacker, 0.0, 0.0);
        assert!(living_targets(&world, attacker).is_empty());
        world.player_known_movement.insert(attacker, (0.0, 0.0, 0.5));
        assert_eq!(living_targets(&world, attacker), vec![Target::Player(victim)]);
        world.player_known_movement.insert(attacker, (0.0, 0.0, -0.5));
        assert!(living_targets(&world, attacker).is_empty());
        world.player_known_movement.insert(attacker, (0.0, 0.0, 1000.0));
        assert!(living_targets(&world, attacker).is_empty(), "unvalidated movement cannot trigger unbounded scans");
    }

    #[test]
    fn piercing_clip_uses_native_world_border_clamp() {
        let mut world = BlockWorld::new(9);
        world.get_or_generate(0, 0);
        for x in 6..=14 { for y in 99..=103 { for z in 6..=15 {
            world.set_block((x, y, z), crate::worldgen::AIR);
        } } }
        let (attacker, victim) = (21, 22);
        for (key, z) in [(attacker, 8.0), (victim, 12.0)] {
            world.set_player_pos(key, (8.0, 100.0, z));
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
        }
        let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, crate::inventory::Stack::of(spear, 1));
        world.border.center_x = 8.0;
        world.border.center_z = 8.0;
        world.border_extent = crate::world_border_saved_data::BorderExtent::static_size(7.0);
        assert!(living_targets(&world, attacker).is_empty(), "victim beyond border is not hit");
        world.set_player_pos(victim, (8.0, 100.0, 10.7));
        assert_eq!(living_targets(&world, attacker), vec![Target::Player(victim)]);
        let start = [8.0, 101.62, 8.0];
        let end = [12.0, 101.62, 14.0];
        let clipped = clip_including_border(&world, start, end);
        assert!((clipped[0] - (11.5 - 1e-5)).abs() < 1e-9);
        assert!((clipped[2] - (11.5 - 1e-5)).abs() < 1e-9);
        // Starting outside the border does not trigger the border clamp.
        let outside = [12.0, 101.62, 12.0];
        assert_eq!(clip_including_border(&world, outside, [13.0, 101.62, 13.0]), [13.0, 101.62, 13.0]);
    }
}
