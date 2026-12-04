//! 原版 `PortalShape` 的玩家点燃传送门框搜索（26.3）。
//!
//! `FlintAndSteelItem#useOn` 只放置 FIRE；真正生成传送门的是
//! `BaseFireBlock#onPlace`，它调用
//! `PortalShape.findEmptyPortalShape(level, pos, Axis.X)`，若找到完整框架就
//! `createPortalBlocks` 并跳过火焰的 `canSurvive` 移除。
//!
//! 本模块按 `PortalShape.java:27-178` 的常量与算法实现纯查询 + 生成，
//! 不涉及跨维度传送（`PortalForcer` / 出口查找属于另一条路径）。

use crate::block_interaction::{BlockWorld, Pos};

/// `PortalShape.MAX_WIDTH` / `MAX_HEIGHT`（`PortalShape.java:28,30`）。
pub const MIN_WIDTH: i32 = 2;
pub const MAX_WIDTH: i32 = 21;
pub const MIN_HEIGHT: i32 = 3;
pub const MAX_HEIGHT: i32 = 21;

/// 搜索时优先考虑的水平轴（X / Z）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis { X, Z }

impl Axis {
    fn other(self) -> Self {
        match self { Axis::X => Axis::Z, Axis::Z => Axis::X }
    }
    fn name(self) -> &'static str {
        match self { Axis::X => "x", Axis::Z => "z" }
    }
    /// Public axis name for callers outside this module.
    pub fn axis_name(self) -> &'static str { self.name() }
}

/// 通过 `PortalShape` 找到的完整空框。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalShape {
    pub axis: Axis,
    /// 框架左下角（含 y 为最底层内部格）。
    pub bottom_left: Pos,
    /// 沿 rightDir 的宽度。
    pub width: i32,
    pub height: i32,
    /// 现有 nether_portal 方块数，空框必须为 0。
    pub portal_blocks: i32,
}

impl PortalShape {
    pub fn is_valid(&self) -> bool {
        (MIN_WIDTH..=MAX_WIDTH).contains(&self.width)
            && (MIN_HEIGHT..=MAX_HEIGHT).contains(&self.height)
    }
}

fn is_frame(world: &BlockWorld, pos: Pos) -> bool {
    let Some(id) = world.block(pos) else { return false };
    let name = crate::worldgen::block_name(id);
    let path = name.strip_prefix("minecraft:").unwrap_or(&name);
    // 原生 FRAME 谓词是 BlockTags.NETHER_PORTAL_FRAME。已核对
    // server.jar!/META-INF/versions/26.3/server-26.3.jar 内
    // data/minecraft/tags/block/nether_portal_frame.json：
    // 26.3 原生标签恰好只有 "minecraft:obsidian" 一项，不含 crying_obsidian。
    // 本仓库的 TagInventory/tags_data 只登记标签路径（857 个 TagKey 常量），
    // 不携带标签成员数据，无法在运行时查询标签内容；因此此处按已核对的
    // 原生 JSON 硬编码，保证 obsidian 接受、crying_obsidian 拒绝。
    path == "obsidian"
}

fn is_empty(world: &BlockWorld, pos: Pos) -> bool {
    let Some(id) = world.block(pos) else { return true };
    let name = crate::worldgen::block_name(id);
    let path = name.strip_prefix("minecraft:").unwrap_or(&name);
    path == "air" || path == "fire" || path == "soul_fire" || path == "nether_portal"
}

/// rightDir：`axis == X` 时为 WEST（-X），否则 SOUTH（+Z）(`PortalShape.java:68`)。
fn right_dir(axis: Axis) -> (i32, i32) {
    match axis { Axis::X => (-1, 0), Axis::Z => (0, 1) }
}
fn step(pos: Pos, dir: (i32, i32), n: i32) -> Pos {
    (pos.0 + dir.0 * n, pos.1, pos.2 + dir.1 * n)
}

/// `calculateBottomLeft` (`PortalShape.java:82-93`)。
fn calculate_bottom_left(world: &BlockWorld, right: (i32, i32), mut pos: Pos) -> Option<Pos> {
    let min_y = i32::max(world.min_y(), pos.1 - 21);
    while pos.1 > min_y && is_empty(world, (pos.0, pos.1 - 1, pos.2)) {
        pos.1 -= 1;
    }
    let left = (-right.0, -right.1);
    let edge = distance_until_edge(world, pos, left) - 1;
    if edge < 0 { return None; }
    Some(step(pos, left, edge))
}

/// `getDistanceUntilEdgeAboveFrame` (`PortalShape.java:103-120`)。
fn distance_until_edge(world: &BlockWorld, pos: Pos, dir: (i32, i32)) -> i32 {
    for width in 0..=MAX_WIDTH {
        let cell = step(pos, dir, width);
        if !is_empty(world, cell) {
            return if is_frame(world, cell) { width } else { 0 };
        }
        let below = (cell.0, cell.1 - 1, cell.2);
        if !is_frame(world, below) {
            return 0;
        }
    }
    0
}

/// `getDistanceUntilTop` + `calculateHeight` (`PortalShape.java:122-163`)。
fn calculate_height(
    world: &BlockWorld,
    bottom_left: Pos,
    right: (i32, i32),
    width: i32,
) -> (i32, i32) {
    let mut portal_blocks = 0;
    let mut height = 0;
    'outer: for h in 0..MAX_HEIGHT {
        let left_post = step((bottom_left.0, bottom_left.1 + h, bottom_left.2), right, -1);
        let right_post = step((bottom_left.0, bottom_left.1 + h, bottom_left.2), right, width);
        if !is_frame(world, left_post) || !is_frame(world, right_post) {
            break 'outer;
        }
        for i in 0..width {
            let cell = step((bottom_left.0, bottom_left.1 + h, bottom_left.2), right, i);
            if !is_empty(world, cell) {
                break 'outer;
            }
            if let Some(id) = world.block(cell) {
                if crate::worldgen::block_name(id).ends_with("nether_portal") {
                    portal_blocks += 1;
                }
            }
        }
        height = h + 1;
    }
    if height < MIN_HEIGHT || height > MAX_HEIGHT {
        return (0, portal_blocks);
    }
    // 顶框：在 height 处沿 rightDir 的 width 个格子都必须是框架。
    for i in 0..width {
        let top = step((bottom_left.0, bottom_left.1 + height, bottom_left.2), right, i);
        if !is_frame(world, top) {
            return (0, portal_blocks);
        }
    }
    (height, portal_blocks)
}

fn find_any_shape(world: &BlockWorld, pos: Pos, axis: Axis) -> PortalShape {
    let right = right_dir(axis);
    let Some(bottom_left) = calculate_bottom_left(world, right, pos) else {
        return PortalShape { axis, bottom_left: pos, width: 0, height: 0, portal_blocks: 0 };
    };
    let width = distance_until_edge(world, bottom_left, right);
    if !(MIN_WIDTH..=MAX_WIDTH).contains(&width) {
        return PortalShape { axis, bottom_left, width: 0, height: 0, portal_blocks: 0 };
    }
    let (height, portal_blocks) = calculate_height(world, bottom_left, right, width);
    PortalShape { axis, bottom_left, width, height, portal_blocks }
}

/// `PortalShape#findEmptyPortalShape`：先试 preferredAxis，再试另一水平轴，
/// 只接受完整且没有已有 portal 方块的空框。
pub fn find_empty_portal_shape(world: &BlockWorld, pos: Pos, preferred: Axis) -> Option<PortalShape> {
    for axis in [preferred, preferred.other()] {
        let shape = find_any_shape(world, pos, axis);
        if shape.portal_blocks == 0 && shape.is_valid() {
            return Some(shape);
        }
    }
    None
}

/// Remove portal blocks whose frame or interior was broken by a neighbouring
/// change. Defer a check if its connected portal touches an unloaded chunk:
/// missing data is not evidence that the player's frame was destroyed.
pub fn invalidate_after_change(world: &mut BlockWorld, changed: Pos) -> Vec<Pos> {
    let Some(portal) = crate::worldgen::block_id("nether_portal") else { return Vec::new() };
    let air = crate::worldgen::AIR;
    let mut queue = std::collections::VecDeque::from([changed]);
    let mut removed = Vec::new();
    while let Some(changed) = queue.pop_front() {
        if world.block(changed) == Some(portal) { continue; }
        for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
            let next = (changed.0 + dx, changed.1 + dy, changed.2 + dz);
            if world.block(next) != Some(portal) { continue; }
            let axis = match crate::state_props::state_value(world.state_at(next), "axis") {
                Some("x") => Axis::X,
                Some("z") => Axis::Z,
                _ => continue,
            };
            if (axis == Axis::X && dz != 0) || (axis == Axis::Z && dx != 0) { continue; }
            if !portal_neighbors_loaded(world, next, axis, portal) {
                world.deferred_portal_changes.insert(changed);
                continue;
            }
            let shape = find_any_shape(world, next, axis);
            if shape.is_valid() && shape.portal_blocks == shape.width * shape.height { continue; }
            if world.set_block_raw(next, air) {
                world.prop_broadcast.push((next, world.state_at(next)));
                removed.push(next);
                queue.push_back(next);
            }
        }
    }
    removed
}

fn portal_neighbors_loaded(world: &BlockWorld, start: Pos, axis: Axis, portal: u32) -> bool {
    let horizontal = if axis == Axis::X { (1, 0) } else { (0, 1) };
    let directions = [(horizontal.0, 0, horizontal.1), (-horizontal.0, 0, -horizontal.1), (0, 1, 0), (0, -1, 0)];
    let mut visited = std::collections::BTreeSet::new();
    let mut pending = vec![start];
    while let Some(pos) = pending.pop() {
        if !visited.insert(pos) { continue; }
        for (dx, dy, dz) in directions {
            let next = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
            if next.1 < world.min_y() || next.1 >= world.max_y() { continue; }
            if !world.chunks.contains_key(&(next.0 >> 4, next.2 >> 4)) { return false; }
            if world.block(next) == Some(portal) && !visited.contains(&next) { pending.push(next); }
        }
    }
    true
}

/// Recheck both sides of newly loaded chunk seams. A deferred in-memory
/// notification can be lost on shutdown, but the portal blocks and the
/// changed frame remain in the chunk files and can be checked on reload.
pub fn recheck_chunk_edges(world: &mut BlockWorld, cx: i32, cz: i32) {
    let Some(portal) = crate::worldgen::block_id("nether_portal") else { return };
    let (Some(base_x), Some(base_z)) = (cx.checked_mul(16), cz.checked_mul(16)) else { return };
    let mut candidates = std::collections::BTreeSet::new();
    for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
        let (Some(nx), Some(nz)) = (cx.checked_add(dx), cz.checked_add(dz)) else { continue };
        if !world.chunks.contains_key(&(nx, nz)) { continue; }
        let x_edge = if dx < 0 { base_x } else { base_x + 15 };
        let z_edge = if dz < 0 { base_z } else { base_z + 15 };
        for y in world.min_y()..world.max_y() {
            for offset in 0..16 {
                let here = if dx != 0 { (x_edge, y, base_z + offset) } else { (base_x + offset, y, z_edge) };
                let (Some(other_x), Some(other_z)) = (here.0.checked_add(dx), here.2.checked_add(dz)) else { continue };
                let there = (other_x, y, other_z);
                for pos in [here, there] {
                    if world.block(pos) == Some(portal) { candidates.insert(pos); }
                }
            }
        }
    }
    for pos in candidates {
        if world.block(pos) != Some(portal) { continue; }
        let axis = match crate::state_props::state_value(world.state_at(pos), "axis") {
            Some("x") => Axis::X, Some("z") => Axis::Z, _ => continue,
        };
        if !portal_neighbors_loaded(world, pos, axis, portal) { continue; }
        let shape = find_any_shape(world, pos, axis);
        if shape.is_valid() && shape.portal_blocks == shape.width * shape.height { continue; }
        let (dx, dz) = if axis == Axis::X { (1, 0) } else { (0, 1) };
        for (ox, oy, oz) in [(dx, 0, dz), (-dx, 0, -dz), (0, 1, 0), (0, -1, 0)] {
            let neighbor = (pos.0 + ox, pos.1 + oy, pos.2 + oz);
            if world.block(neighbor).is_some_and(|id| id != portal) {
                world.notify_block_change(neighbor);
                break;
            }
        }
    }
}

/// `PortalShape#createPortalBlocks`：把内部宽×高填充为
/// `nether_portal[axis=<axis>]`（原版 flag 18）。返回被放置的坐标列表，
/// 调用方负责广播 `Effect::BlockUpdate`。
pub fn create_portal_blocks(world: &mut BlockWorld, shape: &PortalShape) -> Vec<Pos> {
    let right = right_dir(shape.axis);
    let portal = match crate::worldgen::block_id("nether_portal") {
        Some(id) => id,
        None => return Vec::new(),
    };
    let mut placed = Vec::with_capacity((shape.width * shape.height) as usize);
    for h in 0..shape.height {
        for i in 0..shape.width {
            let pos = step(
                (shape.bottom_left.0, shape.bottom_left.1 + h, shape.bottom_left.2),
                right,
                i,
            );
            if world.set_block_with_props(pos, portal, &[("axis", shape.axis.name())]) {
                placed.push(pos);
            }
        }
    }
    placed
}

/// Locate a complete 12-frame End portal around the newly filled frame.
pub fn find_end_portal_center(world: &BlockWorld, frame_pos: Pos) -> Option<Pos> {
    let frame = crate::worldgen::block_id("end_portal_frame")?;
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let Some(x) = frame_pos.0.checked_add(dx) else { continue };
            let Some(z) = frame_pos.2.checked_add(dz) else { continue };
            let mut valid = true;
            for n in -1i32..=1 {
                for (ox, oz, facing) in [(n, -2, "south"), (n, 2, "north"),
                    (-2, n, "east"), (2, n, "west")] {
                    let (Some(px), Some(pz)) = (x.checked_add(ox), z.checked_add(oz)) else { valid = false; break };
                    let pos = (px, frame_pos.1, pz);
                    let state = world.state_at(pos);
                    if world.block(pos) != Some(frame)
                        || crate::state_props::state_value(state, "eye") != Some("true")
                        || crate::state_props::state_value(state, "facing") != Some(facing) {
                        valid = false;
                        break;
                    }
                }
                if !valid { break; }
            }
            if valid && (frame_pos.0 - x).abs() <= 2 && (frame_pos.2 - z).abs() <= 2 {
                return Some((x, frame_pos.1, z));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{AIR, STONE};

    fn frame_world_with(axis: Axis, frame_name: &str) -> BlockWorld {
        // 在 (0,64,0) 上方搭一个 4(宽)×5(高) 的框架，用指定框架方块：
        // 两列立柱 + 顶/底横梁，内部全空气。
        let mut w = BlockWorld::new(77);
        w.get_or_generate(0, 0);
        let frame = crate::worldgen::block_id(frame_name).unwrap();
        let right = right_dir(axis);
        let width = 4i32;
        let height = 5i32;
        let origin = (8, 64, 8);
        // 底部横梁（在内部第一行下方）。
        for i in -1..=width {
            let p = step(origin, right, i);
            w.set_block_raw((p.0, p.1 - 1, p.2), frame);
        }
        // 左右立柱 + 顶梁。
        for h in 0..height {
            let l = step(origin, right, -1);
            let r = step(origin, right, width);
            w.set_block_raw((l.0, origin.1 + h, l.2), frame);
            w.set_block_raw((r.0, origin.1 + h, r.2), frame);
        }
        for i in -1..=width {
            let p = step(origin, right, i);
            w.set_block_raw((p.0, origin.1 + height, p.2), frame);
        }
        // 内部清空。
        for h in 0..height {
            for i in 0..width {
                let p = step(origin, right, i);
                w.set_block_raw((p.0, origin.1 + h, p.2), AIR);
            }
        }
        w
    }

    fn frame_world(axis: Axis) -> BlockWorld {
        frame_world_with(axis, "obsidian")
    }

    #[test]
    fn end_portal_requires_all_eyes_and_inward_facing_frames() {
        let mut world = BlockWorld::new(42);
        let frame = crate::worldgen::block_id("end_portal_frame").unwrap();
        for n in -1..=1 {
            for (x, z, facing) in [(8+n,6,"south"),(8+n,10,"north"),(6,8+n,"east"),(10,8+n,"west")] {
                assert!(world.set_block_with_props((x,100,z), frame, &[("eye","true"),("facing",facing)]));
            }
        }
        assert_eq!(find_end_portal_center(&world, (8,100,6)), Some((8,100,8)));
        world.set_block_with_props((6,100,8), frame, &[("eye","true"),("facing","west")]);
        assert_eq!(find_end_portal_center(&world, (8,100,6)), None);
        world.set_block_with_props((6,100,8), frame, &[("eye","false"),("facing","east")]);
        assert_eq!(find_end_portal_center(&world, (8,100,6)), None);
    }

    #[test]
    fn constants_match_native_portal_shape() {
        assert_eq!(MIN_WIDTH, 2);
        assert_eq!(MAX_WIDTH, 21);
        assert_eq!(MIN_HEIGHT, 3);
        assert_eq!(MAX_HEIGHT, 21);
    }

    #[test]
    fn find_empty_shape_detects_a_built_frame_on_both_axes() {
        for axis in [Axis::X, Axis::Z] {
            let w = frame_world(axis);
            let shape = find_empty_portal_shape(&w, (8, 64, 8), axis)
                .unwrap_or_else(|| panic!("no shape for axis {axis:?}"));
            assert_eq!(shape.axis, axis);
            assert_eq!(shape.width, 4);
            assert_eq!(shape.height, 5);
            assert_eq!(shape.portal_blocks, 0);
        }
    }

    #[test]
    fn create_portal_blocks_fills_the_interior_with_axis_state() {
        let mut w = frame_world(Axis::Z);
        let shape = find_empty_portal_shape(&w, (8, 64, 8), Axis::Z).unwrap();
        let placed = create_portal_blocks(&mut w, &shape);
        assert_eq!(placed.len(), (shape.width * shape.height) as usize);
        let portal = crate::worldgen::block_id("nether_portal").unwrap();
        for pos in placed {
            assert_eq!(w.block(pos), Some(portal));
            assert_eq!(crate::state_props::state_value(w.state_at(pos), "axis"), Some("z"));
        }
        // 已有 portal 方块的框不再算空框。
        assert!(find_empty_portal_shape(&w, (8, 64, 8), Axis::Z).is_none());
    }

    #[test]
    fn breaking_a_portal_frame_removes_and_publishes_every_portal_cell() {
        for axis in [Axis::X, Axis::Z] {
            let mut world = frame_world(axis);
            let shape = find_empty_portal_shape(&world, (8, 64, 8), axis).unwrap();
            let cells = create_portal_blocks(&mut world, &shape);
            assert_eq!(cells.len(), 20);
            world.take_prop_broadcast();
            let outside_plane = match axis { Axis::X => (8, 64, 9), Axis::Z => (9, 64, 8) };
            assert!(world.set_block(outside_plane, STONE));
            let portal = crate::worldgen::block_id("nether_portal").unwrap();
            assert!(cells.iter().all(|&pos| world.block(pos) == Some(portal)),
                "changes perpendicular to the portal do not break it");
            assert!(world.set_block(cells[0], AIR));
            assert!(cells.iter().all(|&pos| world.block(pos) == Some(AIR)),
                "breaking one interior cell must collapse the remaining portal");
            let shape = find_empty_portal_shape(&world, (8, 64, 8), axis).unwrap();
            assert_eq!(create_portal_blocks(&mut world, &shape).len(), 20);
            world.take_prop_broadcast();
            assert!(world.set_block((8, 63, 8), AIR));
            assert!(cells.iter().all(|&pos| world.block(pos) == Some(AIR)),
                "frame removal must collapse the complete interior on {axis:?}");
            let updates = world.take_prop_broadcast();
            assert!(cells.iter().all(|pos| updates.iter().any(|(changed, state)|
                changed == pos && *state == crate::block_states::state_of(AIR))),
                "every removed block must be broadcast as air");
        }
    }

    #[test]
    fn portal_frame_check_defers_at_an_unloaded_chunk_boundary() {
        let mut world = BlockWorld::new(77);
        world.get_or_generate(0, 0);
        assert!(!world.chunks.contains_key(&(1, 0)));
        let portal = crate::worldgen::block_id("nether_portal").unwrap();
        let pos = (15, 64, 8);
        assert!(world.set_block_with_props(pos, portal, &[("axis", "x")]));
        assert!(world.set_block((15, 63, 8), AIR));
        assert_eq!(world.block(pos), Some(portal), "an unloaded neighbor is not a broken frame");
        assert!(!world.chunks.contains_key(&(1, 0)), "the check must not generate adjacent chunks");
        assert!(!world.deferred_portal_changes.is_empty());
        world.get_or_generate(1, 0);
        assert_eq!(world.block(pos), Some(AIR), "publication retries the deferred frame check");
    }

    #[test]
    fn chunk_seams_recheck_valid_and_broken_portals_after_cold_reopen() {
        let root = std::env::temp_dir().join(format!("re_minecraft_portal_seam_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&root).unwrap();
        let portal = crate::worldgen::block_id("nether_portal").unwrap();
        let obsidian = crate::worldgen::block_id("obsidian").unwrap();
        {
            let mut world = BlockWorld::with_storage(77, &root);
            world.get_or_generate(0, 0);
            world.get_or_generate(1, 0);
            for x in 14..=17 {
                world.set_block_raw((x, 99, 8), obsidian);
                world.set_block_raw((x, 103, 8), obsidian);
            }
            for y in 100..=102 {
                for x in [14, 17] { world.set_block_raw((x, y, 8), obsidian); }
                for x in [15, 16] { world.set_block_raw((x, y, 8), AIR); }
            }
            let shape = find_empty_portal_shape(&world, (15, 100, 8), Axis::X).unwrap();
            assert_eq!(create_portal_blocks(&mut world, &shape).len(), 6);
            world.save_world().expect("save complete seam portal");
        }
        {
            let mut world = BlockWorld::with_storage(77, &root);
            world.get_or_generate(0, 0);
            world.get_or_generate(1, 0);
            assert_eq!(world.block((15, 100, 8)), Some(portal), "complete portal must survive chunk load");
            assert_eq!(world.block((16, 100, 8)), Some(portal));
            world.chunks.remove(&(1, 0));
            assert!(world.set_block((15, 99, 8), AIR));
            assert_eq!(world.block((15, 100, 8)), Some(portal), "unloaded half defers collapse");
            world.save_world().expect("save the broken frame before its neighbor reloads");
        }
        for (index, order) in [[(0, 0), (1, 0)], [(1, 0), (0, 0)]].into_iter().enumerate() {
            let mut world = BlockWorld::with_storage(77, &root);
            for (x, z) in order { world.get_or_generate(x, z); }
            for x in [15, 16] { for y in 100..=102 {
                assert_eq!(world.block((x, y, 8)), Some(AIR), "broken portal survives order {order:?} at {x},{y}");
            } }
            if index == 1 { world.save_world().expect("persist collapsed portal"); }
        }
        {
            let mut world = BlockWorld::with_storage(77, &root);
            world.get_or_generate(0, 0);
            world.get_or_generate(1, 0);
            assert_eq!(world.block((15, 100, 8)), Some(AIR));
            assert_eq!(world.block((16, 100, 8)), Some(AIR));
        }
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp) && resolved != temp);
        assert!(resolved.file_name().unwrap().to_string_lossy().starts_with("re_minecraft_portal_seam_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn a_frame_without_a_top_beam_is_not_valid() {
        let mut w = frame_world(Axis::X);
        let right = right_dir(Axis::X);
        // 拆掉顶梁中央一格。
        let p = step((8, 64 + 5, 8), right, 1);
        w.set_block_raw(p, STONE);
        assert!(find_empty_portal_shape(&w, (8, 64, 8), Axis::X).is_none());
    }

    /// 生产路径验证：打火石点火（BaseFireBlock#onPlace）通过
    /// `BlockWorld::try_light_portal` → `find_empty_portal_shape` →
    /// `create_portal_blocks`。26.3 原生 nether_portal_frame 标签只含 obsidian，
    /// 所以 obsidian 框必须生成传送门，crying_obsidian 框必须不生成。
    #[test]
    fn frame_tag_predicate_matches_native_26_3_via_production_path() {
        // obsidian: 原生标签成员 → try_light_portal 应填充内部 portal 方块。
        let mut obsidian_world = frame_world_with(Axis::X, "obsidian");
        let placed = obsidian_world.try_light_portal((8, 64, 8));
        assert_eq!(
            placed.len(),
            20,
            "obsidian frame (4x5 interior) must produce 20 portal blocks via try_light_portal"
        );
        let portal = crate::worldgen::block_id("nether_portal").unwrap();
        for pos in &placed {
            assert_eq!(obsidian_world.block(*pos), Some(portal));
        }

        // crying_obsidian: 不属于原生标签 → try_light_portal 不得生成传送门。
        let mut crying_world = frame_world_with(Axis::X, "crying_obsidian");
        let placed = crying_world.try_light_portal((8, 64, 8));
        assert!(
            placed.is_empty(),
            "crying_obsidian must be rejected by the 26.3 nether_portal_frame predicate"
        );
        for h in 0..5i32 {
            for i in 0..4i32 {
                let p = step((8, 64 + h, 8), right_dir(Axis::X), i);
                assert_ne!(crying_world.block(p), Some(portal));
            }
        }
    }
}
