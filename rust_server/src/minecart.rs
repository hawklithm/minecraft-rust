//! E144/E148：矿车运行时（`AbstractMinecart` / `NewMinecartBehavior` 的有界复刻）。
//!
//! 反编译依据（`work/jadx-out/sources/net/minecraft/`，26.3）：
//!  - `ServerEntity#handleMinecartPosRot`：矿车每 tick 把
//!    `NewMinecartBehavior.lerpSteps` 打包成 CB 56；没有 step 时每 60 tick
//!    补一条 `(position, deltaMovement, yRot, xRot, 1.0)`；
//!  - `NewMinecartBehavior.tick / moveAlongTrack / calculateTrackSpeed`：
//!    坡道下滑 `calculateSlopeSpeed`、未激活动力铁轨 `calculateHaltTrackSpeed`、
//!    自然阻尼 `applyNaturalSlowdown`（空车 0.975）、限速 `getMaxSpeed`
//!    （gamerule `maxMinecartSpeed` 8 → 0.4 格/tick）、动力铁轨
//!    `calculateBoostTrackSpeed`（+0.06/tick，静止时按红石方向 +0.2）；
//!  - `AbstractMinecart.EXITS`：10 种 `RailShape` 的两个出口向量（含坡道
//!    的 ±1 y 偏移）；
//!  - `ON_RAIL_Y_OFFSET = 0.1`；朝向 `yRot = 180 - degrees(atan2(dz, dx))`
//!    （L297 / L379）；`xRot = 90 - degrees(atan2(horizontal, dy))`（L380）。
//!
//! E148 覆盖：坡道（`ascending_*` 的 y 线性插值 + 下滑加速）、弯道
//! （`south_east` 等 4 种对角出口）、动力铁轨加速/刹车、速度管线。
//!
//! 如实保留的边界：无碰撞/骑乘/掉落物；`powered` 只认方块状态（不模拟
//! 红石网络，红石方向仅看四邻的实心方块）；不做 `restAtVShape` 的 V 形
//! 坡道静止判定；`movementLeft` 的余量重分配只做单 tick 近似（每次迭代
//! 最多 8 段）。

use crate::block_interaction::BlockWorld;
use crate::game_packets_extra::MinecartStep;

/// `NewMinecartBehavior.ON_RAIL_Y_OFFSET`。
pub const ON_RAIL_Y_OFFSET: f64 = 0.1;
/// `EntityType.MINECART` 的尺寸（0.98 × 0.7）。
pub const MINECART_WIDTH: f64 = 0.98;
pub const MINECART_HEIGHT: f64 = 0.7;

/// `calculateSlopeSpeed`：坡道最小下滑加速度。
const SLOPE_SLIDE_MIN: f64 = 0.0078125;
/// `getSlowdownFactor`：空车每 tick 的自然阻尼。
const NATURAL_SLOWDOWN: f64 = 0.975;
/// E151：`getSlowdownFactor` 的载人分支（`isVehicle ? 0.997 : 0.975`）。
const RIDDEN_SLOWDOWN: f64 = 0.997;
/// `getMaxSpeed`：`maxMinecartSpeed` 8 格/秒 ÷ 20。
const MAX_CART_SPEED: f64 = 8.0 / 20.0;
/// `calculateBoostTrackSpeed`：每次迭代的加速度。
const BOOST_PER_TICK: f64 = 0.06;
/// `calculateHaltTrackSpeed`：低于该速度直接停住。
const HALT_SPEED: f64 = 0.03;
/// 静止时动力铁轨按红石方向给出的起步速度偏移。
const BOOST_FROM_REST_EPS: f64 = 0.01;
/// 位置/速度的数值零阈值。
const MOVE_EPS: f64 = 1.0e-9;
/// 跨过方块边界时的微小前推（vanilla `9.999999747378752E-6`）。
const EXIT_EPS: f64 = 1.0e-6;

/// `EntityType` 注册表里的 minecart（不硬编码 id）。
pub fn minecart_entity_type_id() -> u32 {
    crate::entity_types::ENTITY_TYPES
        .id_of("minecart")
        .unwrap_or(0) as u32
}

/// 一列在轨道上的矿车。
#[derive(Debug, Clone)]
pub struct Cart {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vz: f64,
    pub y_rot: f32,
    pub x_rot: f32,
    pub age: u32,
    /// E151：骑乘者（连接 key）。vanilla `isVehicle` 时阻尼从 0.975 变 0.997。
    pub rider: Option<u64>,
    /// E152：离开轨道后的竖直速度与落地标记（`comeOffTrack`）。
    pub vy: f64,
    pub on_ground: bool,
}

impl Cart {
    pub fn pos(&self) -> (f64, f64, f64) {
        (self.x, self.y, self.z)
    }
}

/// 一个轨道方块的状态（`RailShape` + 动力铁轨的 `powered`）。
#[derive(Debug, Clone, Copy)]
struct Rail {
    shape: &'static str,
    powered_rail: bool,
    powered: bool,
}

fn rail_name_ok(name: &str) -> bool {
    matches!(name, "rail" | "powered_rail" | "detector_rail" | "activator_rail")
}

/// `AbstractMinecart.EXITS`（L62-72）：每个 `RailShape` 的两个出口矢量，
/// 坡道的低端带 `y = -1`。返回 `(exit0, exit1)`。
pub fn rail_exits(shape: &str) -> Option<((i32, i32, i32), (i32, i32, i32))> {
    Some(match shape {
        "north_south" => ((0, 0, -1), (0, 0, 1)),
        "east_west" => ((-1, 0, 0), (1, 0, 0)),
        "ascending_east" => ((-1, -1, 0), (1, 0, 0)),
        "ascending_west" => ((-1, 0, 0), (1, -1, 0)),
        "ascending_north" => ((0, 0, -1), (0, -1, 1)),
        "ascending_south" => ((0, -1, -1), (0, 0, 1)),
        "south_east" => ((0, 0, 1), (1, 0, 0)),
        "south_west" => ((0, 0, 1), (-1, 0, 0)),
        "north_west" => ((0, 0, -1), (-1, 0, 0)),
        "north_east" => ((0, 0, -1), (1, 0, 0)),
        _ => return None,
    })
}

fn is_slope_shape(shape: &str) -> bool {
    shape.starts_with("ascending_")
}

/// `180 - degrees(atan2(dz, dx))`（`NewMinecartBehavior` L297）。
pub fn cart_yaw(dx: f64, dz: f64) -> f32 {
    180.0 - dz.atan2(dx).to_degrees() as f32
}

impl BlockWorld {
    /// 在 `pos`（轨道方块坐标）上方放一列矿车，`(vx, vz)` 是格/tick 初速度。
    /// 坡道方块上按 y 插值取初始高度（中心 = 半坡）。
    pub fn spawn_minecart(&mut self, pos: (i32, i32, i32), vx: f64, vz: f64) -> u32 {
        let id = self.take_entity_id();
        let (cx, cz) = (pos.0 as f64 + 0.5, pos.2 as f64 + 0.5);
        let y = match self.rail_at(pos) {
            Some(rail) => self.rail_y_at(rail.shape, pos, cx, cz),
            None => pos.1 as f64 + ON_RAIL_Y_OFFSET,
        };
        self.minecarts.insert(
            id,
            Cart {
                id,
                x: cx,
                y,
                z: cz,
                vx,
                vz,
                y_rot: cart_yaw(vx, vz),
                x_rot: 0.0,
                age: 0,
                rider: None,
                vy: 0.0,
                on_ground: false,
            },
        );
        id
    }

    pub fn minecart_pos(&self, id: u32) -> Option<(f64, f64, f64)> {
        self.minecarts.get(&id).map(|c| c.pos())
    }

    pub fn minecart_speed(&self, id: u32) -> Option<(f64, f64)> {
        self.minecarts.get(&id).map(|c| (c.vx, c.vz))
    }

    pub fn stop_minecart(&mut self, id: u32) -> bool {
        match self.minecarts.get_mut(&id) {
            Some(c) => {
                c.vx = 0.0;
                c.vz = 0.0;
                true
            }
            None => false,
        }
    }

    pub fn remove_minecart(&mut self, id: u32) -> bool {
        self.minecart_pending_steps.remove(&id);
        self.minecart_sync_ticks.remove(&id);
        self.minecarts.remove(&id).is_some()
    }

    /// E151：当前骑乘者。
    pub fn minecart_rider(&self, id: u32) -> Option<u64> {
        self.minecarts.get(&id).and_then(|c| c.rider)
    }

    /// E151：该连接正在骑的矿车（下车时用）。
    pub fn cart_ridden_by(&self, key: u64) -> Option<u32> {
        self.minecarts
            .values()
            .find(|c| c.rider == Some(key))
            .map(|c| c.id)
    }

    /// E151：`ServerPlayer#startRiding`。返回 `Some(true)` = 本次成功上车，
    /// `Some(false)` = 已被别人占用，`None` = 没有这辆车。
    pub fn seat_minecart(&mut self, id: u32, key: u64) -> Option<bool> {
        let cart = self.minecarts.get_mut(&id)?;
        match cart.rider {
            Some(existing) => Some(existing == key),
            None => {
                cart.rider = Some(key);
                Some(true)
            }
        }
    }

    /// E151：`Entity#stopRiding`（仅当骑乘者匹配）。
    pub fn dismount_minecart(&mut self, id: u32, key: u64) -> bool {
        match self.minecarts.get_mut(&id) {
            Some(cart) if cart.rider == Some(key) => {
                cart.rider = None;
                true
            }
            _ => false,
        }
    }

    /// E151：断线时清掉该连接的骑乘状态。
    pub fn clear_minecart_rider(&mut self, key: u64) {
        for cart in self.minecarts.values_mut() {
            if cart.rider == Some(key) {
                cart.rider = None;
            }
        }
    }

    /// E151：被玩家破坏（`Minecart#destroy`）——移除并返回坐标（掉落物由
    /// 连接层生成）。
    pub fn destroy_minecart(&mut self, id: u32) -> Option<(f64, f64, f64)> {
        self.minecart_pending_steps.remove(&id);
        self.minecart_sync_ticks.remove(&id);
        self.minecarts.remove(&id).map(|c| c.pos())
    }

    /// E151：`NewMinecartBehavior.pushAndPickupEntities` 的近似 —— 车身
    /// AABB（0.98 × 0.7）膨胀 0.2 内的生物沿远离车心的方向被推开。
    fn push_entities(&mut self, cart: &Cart) {
        const PUSH: f64 = 0.1;
        let dying: std::collections::BTreeSet<u32> = self.mobs.keys().copied()
            .filter(|id| self.is_mob_dying(*id)).collect();
        for mob in self.mobs.values_mut() {
            if dying.contains(&mob.id) {
                continue;
            }
            let (dx, dz) = (mob.x - cart.x, mob.z - cart.z);
            if dx.abs() > MINECART_WIDTH * 0.5 + 0.2 || dz.abs() > MINECART_WIDTH * 0.5 + 0.2 {
                continue;
            }
            if (mob.y - cart.y).abs() > 1.2 {
                continue;
            }
            let len = (dx * dx + dz * dz).sqrt();
            if len < 1e-6 {
                mob.x += PUSH;
            } else {
                mob.x += dx / len * PUSH;
                mob.z += dz / len * PUSH;
            }
        }
    }

    fn rail_at(&self, pos: (i32, i32, i32)) -> Option<Rail> {
        let id = self.block(pos)?;
        let name = crate::worldgen::block_name(id);
        let bare = name.strip_prefix("minecraft:").unwrap_or(&name);
        if !rail_name_ok(bare) {
            return None;
        }
        let state = self.state_at(pos);
        let shape = crate::state_props::state_value(state, "shape").unwrap_or("north_south");
        let powered_rail = bare == "powered_rail";
        let powered = powered_rail
            && crate::state_props::state_value(state, "powered")
                .map(|v| v == "true")
                .unwrap_or(false);
        Some(Rail { shape, powered_rail, powered })
    }

    /// `AbstractMinecart#getCurrentBlockPosOrRailBelow`：先看脚下（`y-1`），
    /// 再看脚位所在方块。
    fn rail_block_near(&self, x: f64, y: f64, z: f64) -> Option<((i32, i32, i32), Rail)> {
        let bx = x.floor() as i32;
        let by = y.floor() as i32;
        let bz = z.floor() as i32;
        if let Some(r) = self.rail_at((bx, by - 1, bz)) {
            return Some(((bx, by - 1, bz), r));
        }
        self.rail_at((bx, by, bz)).map(|r| ((bx, by, bz), r))
    }

    /// 轨道平面高度：平轨/弯道 = 方块 y + 0.1；坡道按坡向线性插值。
    fn rail_y_at(&self, shape: &str, block: (i32, i32, i32), x: f64, z: f64) -> f64 {
        let (bx, by, bz) = (block.0 as f64, block.1 as f64, block.2 as f64);
        let t = match shape {
            "ascending_east" => x - bx,
            "ascending_west" => bx + 1.0 - x,
            "ascending_north" => bz + 1.0 - z,
            "ascending_south" => z - bz,
            _ => 0.0,
        };
        by + ON_RAIL_Y_OFFSET + t.clamp(0.0, 1.0)
    }

    /// `AbstractMinecart#isRedstoneConductor` 的近似：非空气/非铁轨/非流体。
    fn is_redstone_conductor(&self, pos: (i32, i32, i32)) -> bool {
        match self.block(pos) {
            Some(id) => {
                let name = crate::worldgen::block_name(id);
                let bare = name.strip_prefix("minecraft:").unwrap_or(&name);
                bare != "air" && !rail_name_ok(bare) && bare != "water" && bare != "lava"
            }
            None => false,
        }
    }

    /// E152：落地判定用的“实心方块”（铁轨/有效轨道不参与）。
    fn is_solid_block(&self, pos: (i32, i32, i32)) -> bool {
        match self.block(pos) {
            Some(id) => {
                let name = crate::worldgen::block_name(id);
                let bare = name.strip_prefix("minecraft:").unwrap_or(&name);
                bare != "air" && !rail_name_ok(bare) && bare != "water" && bare != "lava"
            }
            None => false,
        }
    }

    /// Resolve horizontal movement against the full-cube block approximation
    /// using the minecart's 0.98 × 0.7 bounding box. Partial block shapes are
    /// not represented by this server world model yet.
    fn clip_minecart_horizontal(
        &self,
        x: f64,
        y: f64,
        z: f64,
        dx: f64,
        dz: f64,
    ) -> (f64, f64) {
        let half = MINECART_WIDTH * 0.5;
        let min_y = y.floor() as i32;
        let max_y = (y + MINECART_HEIGHT - MOVE_EPS).floor() as i32;
        let mut move_x = dx;
        let min_x = (x - half).min(x - half + dx).floor() as i32;
        let max_x = (x + half).max(x + half + dx).floor() as i32;
        let min_z = (z - half).floor() as i32;
        let max_z = (z + half - MOVE_EPS).floor() as i32;
        for bx in min_x..=max_x {
            for by in min_y..=max_y {
                for bz in min_z..=max_z {
                    if !self.is_solid_block((bx, by, bz))
                        || y + MINECART_HEIGHT <= by as f64
                        || y >= by as f64 + 1.0
                        || z + half <= bz as f64
                        || z - half >= bz as f64 + 1.0
                    {
                        continue;
                    }
                    if move_x > 0.0
                        && x + half <= bx as f64
                        && x + half + move_x > bx as f64
                    {
                        move_x = move_x.min(bx as f64 - (x + half));
                    } else if move_x < 0.0
                        && x - half >= bx as f64 + 1.0
                        && x - half + move_x < bx as f64 + 1.0
                    {
                        move_x = move_x.max(bx as f64 + 1.0 - (x - half));
                    }
                }
            }
        }

        let moved_x = x + move_x;
        let mut move_z = dz;
        let min_x = (moved_x - half).floor() as i32;
        let max_x = (moved_x + half - MOVE_EPS).floor() as i32;
        let min_z = (z - half).min(z - half + dz).floor() as i32;
        let max_z = (z + half).max(z + half + dz).floor() as i32;
        for bx in min_x..=max_x {
            for by in min_y..=max_y {
                for bz in min_z..=max_z {
                    if !self.is_solid_block((bx, by, bz))
                        || y + MINECART_HEIGHT <= by as f64
                        || y >= by as f64 + 1.0
                        || moved_x + half <= bx as f64
                        || moved_x - half >= bx as f64 + 1.0
                    {
                        continue;
                    }
                    if move_z > 0.0
                        && z + half <= bz as f64
                        && z + half + move_z > bz as f64
                    {
                        move_z = move_z.min(bz as f64 - (z + half));
                    } else if move_z < 0.0
                        && z - half >= bz as f64 + 1.0
                        && z - half + move_z < bz as f64 + 1.0
                    {
                        move_z = move_z.max(bz as f64 + 1.0 - (z - half));
                    }
                }
            }
        }
        (move_x, move_z)
    }

    /// `Entity#isInWater` approximation: any water-fluid surface intersecting
    /// the minecart AABB counts. Flowing-fluid height uses its stored amount.
    fn minecart_in_water(&self, x: f64, y: f64, z: f64) -> bool {
        let half = MINECART_WIDTH * 0.5;
        let min_x = (x - half).floor() as i32;
        let max_x = (x + half - MOVE_EPS).floor() as i32;
        let min_y = y.floor() as i32;
        let max_y = (y + MINECART_HEIGHT - MOVE_EPS).floor() as i32;
        let min_z = (z - half).floor() as i32;
        let max_z = (z + half - MOVE_EPS).floor() as i32;
        for bx in min_x..=max_x {
            for by in min_y..=max_y {
                for bz in min_z..=max_z {
                    let pos = (bx, by, bz);
                    let Some(state) = self.fluid_occupancy_state(pos) else { continue };
                    if state.kind != crate::fluids::FluidKind::Water {
                        continue;
                    }
                    let mut height = state.own_height() as f64;
                    if self
                        .fluid_occupancy_state((bx, by + 1, bz))
                        .map(|above| above.kind == state.kind)
                        .unwrap_or(false)
                    {
                        height = 1.0;
                    }
                    if y + MINECART_HEIGHT > by as f64
                        && y < by as f64 + height
                    {
                        return true;
                    }
                }
            }
        }
        false
    }


    /// `AbstractMinecart#getRedstoneDirection`：动力铁轨静止时由相邻实心
    /// 方块决定起步方向（只认直线轨道）。
    fn redstone_direction(&self, pos: (i32, i32, i32), shape: &str) -> Option<(f64, f64)> {
        match shape {
            "east_west" => {
                if self.is_redstone_conductor((pos.0 - 1, pos.1, pos.2)) {
                    Some((1.0, 0.0))
                } else if self.is_redstone_conductor((pos.0 + 1, pos.1, pos.2)) {
                    Some((-1.0, 0.0))
                } else {
                    None
                }
            }
            "north_south" => {
                if self.is_redstone_conductor((pos.0, pos.1, pos.2 - 1)) {
                    Some((0.0, 1.0))
                } else if self.is_redstone_conductor((pos.0, pos.1, pos.2 + 1)) {
                    Some((0.0, -1.0))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// 20 Hz 门控（与其他运行时相同的补帧模式）。
    ///
    /// E149：按 `EntityType.MINECART.update_interval`（默认 3）整批 flush ——
    /// vanilla `ServerEntity.sendChanges` 只在 `updateInterval.test(tickCount)`
    /// 时把累积的 `lerpSteps` 一次发出，中间 tick 的 step 不丢。
    pub fn tick_minecarts_at(&mut self, now: std::time::Instant) -> Vec<(u32, Vec<MinecartStep>)> {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut out: Vec<(u32, Vec<MinecartStep>)> = Vec::new();
        let Some(mut last) = self.last_minecart_tick else {
            self.last_minecart_tick = Some(now);
            return out;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            let step = self.tick_minecarts_one_simulation_step();
            for (id, steps) in step {
                match out.iter_mut().find(|(existing, _)| *existing == id) {
                    Some((_, merged)) => merged.extend(steps),
                    None => out.push((id, steps)),
                }
            }
            last += STEP;
            ran += 1;
        }
        if ran > 0 {
            self.last_minecart_tick = Some(last);
        }
        out
    }

    /// Advance minecarts and their per-entity movement-sync cadence once.
    /// Shared-world simulation calls this exactly once inside each logical tick.
    pub(crate) fn tick_minecarts_one_simulation_step(
        &mut self,
    ) -> Vec<(u32, Vec<MinecartStep>)> {
        let interval = crate::entity_types::update_interval_of("minecart");
        let mut due_ids = std::collections::BTreeSet::new();
        for id in self.minecarts.keys().copied() {
            let ticks = self.minecart_sync_ticks.entry(id).or_insert(0);
            if interval != u32::MAX && (interval == 1 || *ticks % interval == 0) {
                due_ids.insert(id);
            }
            *ticks = ticks.wrapping_add(1);
        }
        for (id, step) in self.tick_minecarts() {
            self.minecart_pending_steps.entry(id).or_default().push(step);
        }
        let mut out = Vec::new();
        for id in due_ids {
            if let Some(steps) = self.minecart_pending_steps.remove(&id) {
                out.push((id, steps));
            }
        }
        self.minecart_sync_ticks.retain(|id, _| self.minecarts.contains_key(id));
        out
    }

    /// 单 tick：速度管线 → 沿轨道线前进（坡道/弯道）。
    pub fn tick_minecarts(&mut self) -> Vec<(u32, MinecartStep)> {
        let ids: Vec<u32> = self.minecarts.keys().copied().collect();
        let mut out = Vec::new();
        for id in ids {
            let Some(mut cart) = self.minecarts.get(&id).cloned() else { continue };
            cart.age += 1;
            let moved = self.tick_one_minecart(&mut cart);
            // E152: 掉出世界（`Entity#checkOutOfWorld` 的近似）。
            if cart.y < -128.0 {
                self.minecarts.remove(&id);
                self.minecart_pending_steps.remove(&id);
                self.minecart_sync_ticks.remove(&id);
                continue;
            }
            let step = MinecartStep {
                position: cart.pos(),
                movement: (cart.vx, cart.vy, cart.vz),
                y_rot: cart.y_rot,
                x_rot: cart.x_rot,
                weight: 1.0,
            };
            self.minecarts.insert(id, cart);
            if moved {
                out.push((id, step));
            }
        }
        out
    }

    fn tick_one_minecart(&mut self, cart: &mut Cart) -> bool {
        let old = cart.pos();
        let Some((rail_pos, rail)) = self.rail_block_near(cart.x, cart.y, cart.z) else {
            // E152: `AbstractMinecart.comeOffTrack` —— 重力 + 水平摩擦 + 落地。
            let (move_x, move_z) = self.clip_minecart_horizontal(
                cart.x,
                cart.y,
                cart.z,
                cart.vx,
                cart.vz,
            );
            let blocked_x = (move_x - cart.vx).abs() > MOVE_EPS;
            let blocked_z = (move_z - cart.vz).abs() > MOVE_EPS;
            cart.x += move_x;
            cart.z += move_z;
            if blocked_x { cart.vx = 0.0; }
            if blocked_z { cart.vz = 0.0; }
            let bx = cart.x.floor() as i32;
            let bz = cart.z.floor() as i32;
            cart.vy -= 0.04;
            let next_y = cart.y + cart.vy;
            let mut landed = false;
            if cart.vy <= 0.0 {
                // 从上往下扫：只接受“旧脚位在方块顶面之上、新脚位穿过顶面”
                // 的落地，避免矿车卡在实心方块里时每 tick 被抬高 1 格。
                let from = cart.y.floor() as i32;
                let to = next_y.floor() as i32;
                for by in (to..=from).rev() {
                    let top = by as f64 + 1.0;
                    if self.is_solid_block((bx, by, bz)) && cart.y >= top && next_y < top {
                        cart.y = top;
                        landed = true;
                        break;
                    }
                }
            }
            if !landed {
                cart.y = next_y;
            }
            if landed {
                cart.vy = 0.0;
                // 落地后水平速度减半（vanilla `onGround -> scale(0.5)`）。
                cart.vx *= 0.5;
                cart.vz *= 0.5;
                cart.on_ground = true;
                if cart.vx.abs() < 0.01 {
                    cart.vx = 0.0;
                }
                if cart.vz.abs() < 0.01 {
                    cart.vz = 0.0;
                }
            } else {
                // 空中水平阻尼。
                cart.vx *= 0.95;
                cart.vz *= 0.95;
                cart.on_ground = false;
            }
            let (mx, my, mz) = (cart.x - old.0, cart.y - old.1, cart.z - old.2);
            let h = (mx * mx + mz * mz).sqrt();
            if h > MOVE_EPS {
                cart.y_rot = cart_yaw(mx, mz);
                cart.x_rot = (90.0 - h.atan2(my).to_degrees()) as f32;
            }
            return (mx.abs() + my.abs() + mz.abs()) > MOVE_EPS;
        };
        // ---- `calculateTrackSpeed`：每 tick 一次的速度管线 ----------------
        let mut vx = cart.vx;
        let mut vz = cart.vz;
        // 1. 坡道下滑（calculateSlopeSpeed，仅一次）。
        let slide = f64::max(SLOPE_SLIDE_MIN, (vx * vx + vz * vz).sqrt() * 0.02);
        match rail.shape {
            "ascending_east" => vx -= slide,
            "ascending_west" => vx += slide,
            "ascending_north" => vz += slide,
            "ascending_south" => vz -= slide,
            _ => {}
        }
        // 2. 未激活动力铁轨刹车（calculateHaltTrackSpeed）。
        if rail.powered_rail && !rail.powered {
            let len = (vx * vx + vz * vz).sqrt();
            if len < HALT_SPEED {
                vx = 0.0;
                vz = 0.0;
            } else {
                vx *= 0.5;
                vz *= 0.5;
            }
        }
        // 3. 自然阻尼 + 限速（applyNaturalSlowdown + getMaxSpeed）。
        let raw = (vx * vx + vz * vz).sqrt();
        if raw > 0.0 {
            let mut slowdown = if cart.rider.is_some() { RIDDEN_SLOWDOWN } else { NATURAL_SLOWDOWN };
            // `AbstractMinecart.applyNaturalSlowdown` multiplies by
            // WATER_SLOWDOWN_FACTOR (0.949999988...) while `isInWater`.
            if self.minecart_in_water(cart.x, cart.y, cart.z) {
                slowdown *= 0.949_999_988_079_071;
            }
            let len = (raw * slowdown).min(MAX_CART_SPEED);
            let scale = len / raw;
            vx *= scale;
            vz *= scale;
        }
        // 4. 动力铁轨加速（calculateBoostTrackSpeed）。
        if rail.powered_rail && rail.powered {
            let len = (vx * vx + vz * vz).sqrt();
            if len > BOOST_FROM_REST_EPS {
                let scale = (len + BOOST_PER_TICK) / len;
                vx *= scale;
                vz *= scale;
            } else if let Some((dx, dz)) = self.redstone_direction(rail_pos, rail.shape) {
                vx = dx * 0.2;
                vz = dz * 0.2;
            }
        }
        cart.vx = vx;
        cart.vz = vz;
        let speed = (vx * vx + vz * vz).sqrt();
        if speed < MOVE_EPS {
            return false;
        }
        // ---- `stepAlongTrack`：沿当前轨道的出口线前进 ----------------------
        let mut remaining = speed;
        let mut iterations = 0;
        while remaining > MOVE_EPS && iterations < 8 {
            iterations += 1;
            let Some((bpos, r)) = self.rail_block_near(cart.x, cart.y, cart.z) else { break };
            let Some((e0, e1)) = rail_exits(r.shape) else { break };
            // 出口矢量按 0.5 缩放到方块边界（vanilla `exit.scale(0.5)`）。
            let dx = (e1.0 - e0.0) as f64 * 0.5;
            let dz = (e1.2 - e0.2) as f64 * 0.5;
            let line_len = (dx * dx + dz * dz).sqrt();
            if line_len <= 0.0 {
                break;
            }
            let (ox, oz) = (bpos.0 as f64 + 0.5, bpos.2 as f64 + 0.5);
            let (x0, z0) = (ox + e0.0 as f64 * 0.5, oz + e0.2 as f64 * 0.5);
            // 出口方向由速度与 exit0→exit1 的点积决定（vanilla `flip`）。
            let flip = cart.vx * (e1.0 - e0.0) as f64 + cart.vz * (e1.2 - e0.2) as f64;
            let forward = flip >= 0.0;
            let p = if dx == 0.0 {
                (cart.z - z0) / dz
            } else if dz == 0.0 {
                (cart.x - x0) / dx
            } else {
                ((cart.x - x0) * dx + (cart.z - z0) * dz) / (line_len * line_len)
            };
            let p = p.clamp(0.0, 1.0);
            let p_far = if forward { 1.0 } else { 0.0 };
            let dist = (p_far - p).abs() * line_len;
            let dir_sign = if forward { 1.0 } else { -1.0 };
            let ux = dx / line_len * dir_sign;
            let uz = dz / line_len * dir_sign;
            if dist <= MOVE_EPS {
                // 已经在出口：前推一小步，交给下一轮查新方块。
                cart.x = x0 + dx * p_far + ux * EXIT_EPS;
                cart.z = z0 + dz * p_far + uz * EXIT_EPS;
                cart.y = self.rail_y_at(r.shape, bpos, x0 + dx * p_far, z0 + dz * p_far);
                break;
            }
            if remaining < dist {
                let np = p + dir_sign * (remaining / line_len);
                cart.x = x0 + dx * np;
                cart.z = z0 + dz * np;
                cart.y = self.rail_y_at(r.shape, bpos, cart.x, cart.z);
                remaining = 0.0;
            } else {
                let ex = x0 + dx * p_far;
                let ez = z0 + dz * p_far;
                cart.y = self.rail_y_at(r.shape, bpos, ex, ez);
                cart.x = ex + ux * EXIT_EPS;
                cart.z = ez + uz * EXIT_EPS;
                remaining -= dist;
            }
        }
        // 实际位移决定朝向与俯仰（vanilla L378-381）。
        let (mx, my, mz) = (cart.x - old.0, cart.y - old.1, cart.z - old.2);
        let h = (mx * mx + mz * mz).sqrt();
        if h > MOVE_EPS {
            cart.y_rot = cart_yaw(mx, mz);
            let sp = (cart.vx * cart.vx + cart.vz * cart.vz).sqrt();
            // `setDeltaMovement(movement2)`：速度方向跟随轨道线。
            cart.vx = mx / h * sp;
            cart.vz = mz / h * sp;
            cart.x_rot = (90.0 - h.atan2(my).to_degrees()) as f32;
        }
        let moved = (mx.abs() + my.abs() + mz.abs()) > MOVE_EPS;
        if moved {
            // E151: 车身推挤附近的生物（`pushAndPickupEntities`）。
            self.push_entities(cart);
        }
        moved
    }

    /// E151：骑乘者的服务端位置跟随矿车（chunk 视图/实体跟踪随之移动）。
    pub fn sync_minecart_riders(&mut self) {
        let riders: Vec<(u64, (f64, f64, f64))> = self
            .minecarts
            .values()
            .filter_map(|c| c.rider.map(|key| (key, c.pos())))
            .collect();
        for (key, pos) in riders {
            if self.players.contains_key(&key) {
                self.players.insert(key, pos);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_rails(xs: std::ops::RangeInclusive<i32>, y: i32, z: i32) -> BlockWorld {
        let mut w = BlockWorld::new(21);
        w.get_or_generate(0, 0);
        for x in xs {
            w.set_block((x, y - 1, z), 1); // stone
            w.set_block_with_props(
                (x, y, z),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "east_west")],
            );
        }
        w
    }

    #[test]
    fn registry_ids_match_the_generated_table() {
        // E144 修正：arrow 是 6（不是 7），minecart 是 86。
        assert_eq!(crate::projectile::arrow_entity_type_id(), 6);
        assert_eq!(minecart_entity_type_id(), 86);
    }

    #[test]
    fn yaw_matches_the_vanilla_formula() {
        assert_eq!(cart_yaw(1.0, 0.0), 180.0);
        assert_eq!(cart_yaw(-1.0, 0.0), 0.0);
        assert_eq!(cart_yaw(0.0, 1.0), 90.0);
        assert_eq!(cart_yaw(0.0, -1.0), 270.0);
    }

    #[test]
    fn exits_match_the_vanilla_table() {
        assert_eq!(rail_exits("north_south"), Some(((0, 0, -1), (0, 0, 1))));
        assert_eq!(rail_exits("ascending_east"), Some(((-1, -1, 0), (1, 0, 0))));
        assert_eq!(rail_exits("south_west"), Some(((0, 0, 1), (-1, 0, 0))));
        assert_eq!(rail_exits("bogus"), None);
    }

    #[test]
    fn cart_moves_along_an_east_west_rail_and_stops_at_the_end() {
        let mut w = flat_rails(10..=13, 62, 8);
        let id = w.spawn_minecart((10, 62, 8), 0.5, 0.0);
        // E148：0.5 → 自然阻尼 0.4875 → 限速 0.4；末端停在 13 号轨的东边界
        // （x = 14.0），之后速度归零。
        let mut xs = Vec::new();
        for _ in 0..10 {
            let steps = w.tick_minecarts();
            if let Some((_, step)) = steps.iter().find(|(i, _)| *i == id) {
                xs.push(step.position.0);
                assert_eq!(step.position.1, 62.1);
            }
        }
        assert!(xs.len() >= 6, "{xs:?}");
        assert!(xs.windows(2).all(|p| p[1] >= p[0]), "{xs:?}");
        assert!((xs[0] - 10.9).abs() < 1e-9, "{xs:?}");
        assert!((xs[xs.len() - 1] - 14.0).abs() < 1e-4, "{xs:?}");
        // E152: 轨道尽头 = `comeOffTrack`（不再原地冻结）。
        let off = w.tick_minecarts();
        assert!(off.iter().any(|(i, _)| *i == id), "离轨后仍应有 step");
        for _ in 0..60 {
            w.tick_minecarts();
        }
        // E152: 离轨后进入 `comeOffTrack`：水平速度被空气阻尼衰减；若落在
        // 实心地面则归零，掉出世界则整辆车被移除。
        if let Some((vx, vz)) = w.minecart_speed(id) {
            assert!(vx.abs() < 0.05 && vz.abs() < 1e-9, "空中水平速度应衰减: {vx} {vz}");
        }
    }

    #[test]
    fn cart_without_rail_falls_and_lands() {
        let mut w = BlockWorld::new(23);
        w.get_or_generate(0, 0);
        // 平台在 y=99（y=100 是空气），矿车从 100.1 落下。
        w.set_block((3, 99, 3), 1);
        let id = w.spawn_minecart((3, 100, 3), 0.0, 0.0);
        let mut ys = Vec::new();
        for _ in 0..40 {
            for (i, step) in w.tick_minecarts() {
                if i == id {
                    ys.push(step.position.1);
                }
            }
        }
        assert!(!ys.is_empty(), "无轨道应坠落");
        assert!(ys.iter().all(|y| *y >= 100.0 - 1e-9), "{ys:?}");
        assert_eq!(*ys.last().unwrap(), 100.0, "{ys:?}");
        assert_eq!(w.minecart_speed(id), Some((0.0, 0.0)));
    }

    #[test]
    fn north_south_track_redirects_the_velocity_to_z() {
        let mut w = BlockWorld::new(22);
        w.get_or_generate(0, 0);
        for z in 8..=10 {
            w.set_block((5, 61, z), 1);
            w.set_block_with_props(
                (5, 62, z),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "north_south")],
            );
        }
        let id = w.spawn_minecart((5, 62, 8), 1.0, 0.2);
        let steps = w.tick_minecarts();
        let step = &steps.iter().find(|(i, _)| *i == id).unwrap().1;
        assert_eq!(step.position.0, 5.5, "x 不变");
        // 速度管线把 |v| 限到 0.4，并全部投影到轨道轴。
        assert!((step.position.2 - 8.9).abs() < 1e-9, "沿 +z: {}", step.position.2);
        assert_eq!(step.movement.0, 0.0);
        assert!((step.movement.2 - 0.4).abs() < 1e-9, "{:?}", step.movement);
    }

    #[test]
    fn no_rail_means_no_forward_movement() {
        let mut w = BlockWorld::new(23);
        w.get_or_generate(0, 0);
        let id = w.spawn_minecart((3, 100, 3), 0.5, 0.0);
        // E152: 无轨道只受重力（comeOffTrack），水平初速被空气阻尼衰减。
        let steps = w.tick_minecarts();
        let (_, step) = steps.iter().find(|(i, _)| *i == id).expect("falls");
        assert!(step.position.1 < 100.1);
        assert!(w.minecart_speed(id).map(|(vx, _)| vx.abs() < 0.5).unwrap_or(true));
    }

    #[test]
    fn off_track_horizontal_collision_uses_cart_aabb_and_stops_velocity() {
        let mut w = BlockWorld::new(231);
        w.get_or_generate(0, 0);
        // Full-height wall just ahead of the 0.98-wide cart.
        w.set_block((9, 65, 8), 1);
        w.set_block((9, 66, 8), 1);
        let id = w.spawn_minecart((8, 65, 8), 0.3, 0.0);
        let steps = w.tick_minecarts();
        let (_, step) = steps.iter().find(|(i, _)| *i == id).expect("gravity step");
        assert!(step.position.0 <= 8.51 + 1.0e-6, "{step:?}");
        assert_eq!(step.movement.0, 0.0, "blocked horizontal velocity is cleared");
    }

    #[test]
    fn water_intersecting_the_cart_aabb_adds_natural_slowdown() {
        let mut dry = flat_rails(8..=14, 62, 8);
        let mut wet = flat_rails(8..=14, 62, 8);
        // Adjacent water intersects the cart's 0.98-wide AABB while leaving
        // the east-west rail in place.
        dry.set_block((8, 62, 9), crate::worldgen::AIR);
        wet.set_block((8, 62, 9), crate::worldgen::WATER);
        let dry_id = dry.spawn_minecart((8, 62, 8), 0.2, 0.0);
        let wet_id = wet.spawn_minecart((8, 62, 8), 0.2, 0.0);
        // The rail remains centered in z=8; shifting within that block makes
        // the 0.98-wide body overlap the neighboring water cell at z=9.
        dry.minecarts.get_mut(&dry_id).unwrap().z = 8.9;
        wet.minecarts.get_mut(&wet_id).unwrap().z = 8.9;
        assert!(!dry.minecart_in_water(8.5, 62.1, 8.9));
        assert!(wet.minecart_in_water(8.5, 62.1, 8.9));
        dry.tick_minecarts();
        wet.tick_minecarts();
        let (dry_x, dry_z) = dry.minecart_speed(dry_id).unwrap();
        let (wet_x, wet_z) = wet.minecart_speed(wet_id).unwrap();
        let dry_speed = (dry_x * dry_x + dry_z * dry_z).sqrt();
        let wet_speed = (wet_x * wet_x + wet_z * wet_z).sqrt();
        assert!(wet_speed < dry_speed, "wet={wet_speed}, dry={dry_speed}");
        assert!(
            (dry_speed * 0.95 - wet_speed).abs() < 1.0e-6,
            "wet={wet_speed}, dry={dry_speed}, expected={}",
            dry_speed * 0.95
        );
    }

    #[test]
    fn waterlogged_stairs_count_as_water_for_cart_aabb_without_becoming_fluid_blocks() {
        let mut dry = flat_rails(8..=14, 62, 8);
        let mut wet = flat_rails(8..=14, 62, 8);
        let stairs = crate::worldgen::block_id("oak_stairs").expect("oak stairs");
        dry.set_block((8, 62, 9), stairs);
        assert!(wet.set_block_with_props((8, 62, 9), stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));
        let dry_state = dry.state_at((8, 62, 9));
        let wet_state = wet.state_at((8, 62, 9));

        assert_eq!(dry.fluid_occupancy_state((8, 62, 9)), None);
        assert_eq!(wet.fluid_occupancy_state((8, 62, 9)), Some(crate::fluid_dynamics::FluidState::source(crate::fluids::FluidKind::Water)));
        assert_eq!(dry.fluid_kind_at((8, 62, 9)), None);
        assert_eq!(wet.fluid_kind_at((8, 62, 9)), None,
            "fluid scheduler consumers keep waterlogged solids separate");
        assert!(dry.fluid_state((8, 62, 9)).is_none());
        assert!(wet.fluid_state((8, 62, 9)).is_none(), "waterlogged solid must stay outside fluid tick cells");
        assert!(!dry.minecart_in_water(8.5, 62.1, 8.9));
        assert!(wet.minecart_in_water(8.5, 62.1, 8.9));

        dry.tick_fluids();
        wet.tick_fluids();
        assert_eq!(dry.state_at((8, 62, 9)), dry_state);
        assert_eq!(wet.state_at((8, 62, 9)), wet_state);
        assert_eq!(crate::state_props::state_value(wet.state_at((8, 62, 9)), "waterlogged"), Some("true"));
    }

    fn slope_world() -> BlockWorld {
        let mut w = BlockWorld::new(24);
        w.get_or_generate(0, 0);
        // 8..9 平轨，10 上坡，11..12 高台平轨。
        for x in 8..=9 {
            w.set_block((x, 61, 8), 1);
            w.set_block_with_props(
                (x, 62, 8),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "east_west")],
            );
        }
        w.set_block((10, 61, 8), 1);
        w.set_block_with_props(
            (10, 62, 8),
            crate::worldgen::block_id("rail").unwrap(),
            &[("shape", "ascending_east")],
        );
        for x in 11..=12 {
            w.set_block((x, 62, 8), 1);
            w.set_block_with_props(
                (x, 63, 8),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "east_west")],
            );
        }
        w
    }

    #[test]
    fn ascending_rail_raises_the_cart_one_block() {
        let mut w = slope_world();
        let id = w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        let mut track = Vec::new();
        for _ in 0..12 {
            let steps = w.tick_minecarts();
            if let Some((_, step)) = steps.iter().find(|(i, _)| *i == id) {
                track.push((step.position.0, step.position.1, step.x_rot));
            }
        }
        let slope: Vec<_> = track.iter().filter(|p| p.0 >= 10.0 && p.0 < 11.0).collect();
        assert!(!slope.is_empty(), "{track:?}");
        // 坡上 y ∈ (62.1, 63.1)；首条 step 跨了平轨→坡道，俯仰从 0 渐到
        // +45°，之后稳定在 +45°。
        for p in &slope {
            assert!(p.1 > 62.1 && p.1 < 63.1 + 1e-9, "{track:?}");
            assert!((0.0..=45.0 + 1e-3).contains(&p.2), "{track:?}");
        }
        assert!(
            slope.iter().filter(|p| (p.2 - 45.0).abs() < 1e-3).count() >= 2,
            "{track:?}"
        );
        let top = track.iter().find(|p| p.0 > 11.0).expect("过坡顶");
        assert!((top.1 - 63.1).abs() < 1e-9, "{track:?}");
    }

    #[test]
    fn descending_the_same_slope_drops_the_cart() {
        let mut w = slope_world();
        let id = w.spawn_minecart((12, 63, 8), -0.4, 0.0);
        let mut ys = Vec::new();
        for _ in 0..14 {
            let steps = w.tick_minecarts();
            if let Some((_, step)) = steps.iter().find(|(i, _)| *i == id) {
                ys.push((step.position.0, step.position.1, step.x_rot));
            }
        }
        // 下坡段 x ∈ [10,11)：y 递减且 xRot = -45°。
        let slope: Vec<_> = ys.iter().filter(|p| p.0 > 10.0 && p.0 < 11.0).collect();
        assert!(!slope.is_empty(), "{ys:?}");
        for p in &slope {
            assert!(p.2 < 0.0, "{ys:?}");
        }
        let bottom = ys.iter().find(|p| p.0 < 10.0).expect("过坡底");
        assert!((bottom.1 - 62.1).abs() < 1e-9, "{ys:?}");
    }

    #[test]
    fn corner_turns_the_cart_south() {
        let mut w = BlockWorld::new(25);
        w.get_or_generate(0, 0);
        for x in 8..=9 {
            w.set_block((x, 61, 8), 1);
            w.set_block_with_props(
                (x, 62, 8),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "east_west")],
            );
        }
        w.set_block((10, 61, 8), 1);
        w.set_block_with_props(
            (10, 62, 8),
            crate::worldgen::block_id("rail").unwrap(),
            &[("shape", "south_west")],
        );
        for z in 9..=10 {
            w.set_block((10, 61, z), 1);
            w.set_block_with_props(
                (10, 62, z),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "north_south")],
            );
        }
        let id = w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        let mut track = Vec::new();
        for _ in 0..14 {
            let steps = w.tick_minecarts();
            if let Some((_, step)) = steps.iter().find(|(i, _)| *i == id) {
                track.push((step.position.0, step.position.2, step.y_rot));
            }
        }
        let after: Vec<_> = track.iter().filter(|p| p.1 > 8.6).collect();
        assert!(!after.is_empty(), "{track:?}");
        // 转南后 x 停在 10.5 附近，朝向 ≤ 90°（南）。
        let last = track.last().unwrap();
        assert!((last.0 - 10.5).abs() < 0.2, "{track:?}");
        assert!((last.2 - 90.0).abs() < 1.0, "{track:?}");
    }

    fn powered_rails(xs: std::ops::RangeInclusive<i32>, powered: bool, z: i32) -> BlockWorld {
        let mut w = BlockWorld::new(26);
        w.get_or_generate(0, 0);
        let p = if powered { "true" } else { "false" };
        for x in xs {
            w.set_block((x, 61, z), 1);
            w.set_block_with_props(
                (x, 62, z),
                crate::worldgen::block_id("powered_rail").unwrap(),
                &[("shape", "east_west"), ("powered", p)],
            );
        }
        w
    }

    #[test]
    fn powered_rail_accelerates_the_cart() {
        let mut w = powered_rails(8..=14, true, 8);
        let id = w.spawn_minecart((8, 62, 8), 0.1, 0.0);
        let mut speeds = Vec::new();
        for _ in 0..4 {
            let steps = w.tick_minecarts();
            if let Some((_, step)) = steps.iter().find(|(i, _)| *i == id) {
                speeds.push(step.movement.0);
            }
        }
        assert!(speeds.len() >= 3, "{speeds:?}");
        assert!(speeds.windows(2).all(|p| p[1] > p[0]), "{speeds:?}");
        assert!(speeds[speeds.len() - 1] > 0.2, "{speeds:?}");
    }

    #[test]
    fn unpowered_rail_halts_the_cart() {
        let mut w = powered_rails(8..=14, false, 8);
        let id = w.spawn_minecart((8, 62, 8), 0.1, 0.0);
        let mut speeds = Vec::new();
        for _ in 0..4 {
            let steps = w.tick_minecarts();
            if let Some((_, step)) = steps.iter().find(|(i, _)| *i == id) {
                speeds.push(step.movement.0);
            }
        }
        // 0.1*0.5*0.975 = 0.04875 → 0.024 < 0.03 → 第二 tick 直接停住。
        assert!(speeds.len() <= 2, "{speeds:?}");
        assert_eq!(w.minecart_speed(id), Some((0.0, 0.0)));
        assert!(w.tick_minecarts().is_empty());
    }

    #[test]
    fn cart_steps_are_flushed_every_update_interval() {
        let mut w = flat_rails(8..=13, 62, 8);
        let id = w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        let t0 = std::time::Instant::now();
        assert!(w.tick_minecarts_at(t0).is_empty()); // 初始化计时
        // 3 个 tick：tick1 到期（发放 1 步），tick2/3 只累积。
        let out = w.tick_minecarts_at(t0 + std::time::Duration::from_millis(150));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, id);
        assert_eq!(out[0].1.len(), 1);
        // tick4 到期：把 tick2..4 的 3 步一次发出。
        let out = w.tick_minecarts_at(t0 + std::time::Duration::from_millis(200));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1.len(), 3);
        assert!(out[0].1.iter().all(|s| s.position.0 > 8.0));
    }

    #[test]
    fn each_cart_uses_its_own_update_interval_phase() {
        let mut w = flat_rails(8..=20, 62, 8);
        for x in 8..=20 {
            w.set_block((x, 61, 10), 1);
            w.set_block_with_props(
                (x, 62, 10),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "east_west")],
            );
        }
        let first = w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        let t0 = std::time::Instant::now();
        assert!(w.tick_minecarts_at(t0).is_empty());
        let out = w.tick_minecarts_at(t0 + std::time::Duration::from_millis(50));
        assert_eq!(out.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![first]);

        let second = w.spawn_minecart((8, 62, 10), 0.4, 0.0);
        let out = w.tick_minecarts_at(t0 + std::time::Duration::from_millis(100));
        assert_eq!(out.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![second]);

        assert!(w.tick_minecarts_at(t0 + std::time::Duration::from_millis(150)).is_empty());
        let out = w.tick_minecarts_at(t0 + std::time::Duration::from_millis(200));
        assert_eq!(out.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![first]);
        assert_eq!(out[0].1.len(), 3);
    }

    #[test]
    fn riding_and_destroying_a_cart() {
        let mut w = flat_rails(8..=13, 62, 8);
        let id = w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        assert_eq!(w.minecart_rider(id), None);
        assert_eq!(w.seat_minecart(id, 7), Some(true));
        assert_eq!(w.minecart_rider(id), Some(7));
        assert_eq!(w.cart_ridden_by(7), Some(id));
        // 别人再上同一辆车失败。
        assert_eq!(w.seat_minecart(id, 8), Some(false));
        assert!(w.dismount_minecart(id, 7));
        assert_eq!(w.minecart_rider(id), None);
        assert_eq!(w.destroy_minecart(id), Some((8.5, 62.1, 8.5)));
        assert!(w.minecarts.is_empty());
    }

    #[test]
    fn ridden_cart_keeps_more_speed_0975_vs_0997() {
        let mut w = flat_rails(8..=13, 62, 8);
        // 第二辆车在相邻轨道上。
        for x in 8..=13 {
            w.set_block((x, 61, 10), 1);
            w.set_block_with_props(
                (x, 62, 10),
                crate::worldgen::block_id("rail").unwrap(),
                &[("shape", "east_west")],
            );
        }
        let ridden = w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        let empty = w.spawn_minecart((8, 62, 10), 0.4, 0.0);
        w.seat_minecart(ridden, 7);
        for _ in 0..3 {
            w.tick_minecarts();
        }
        let (rvx, _) = w.minecart_speed(ridden).unwrap();
        let (evx, _) = w.minecart_speed(empty).unwrap();
        assert!(rvx > evx, "载人 0.997 阻尼应更快: {rvx} vs {evx}");
    }

    #[test]
    fn moving_cart_pushes_mobs_out_of_its_body() {
        let mut w = flat_rails(8..=13, 62, 8);
        let zombie_type = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap() as u32;
        w.mobs.insert(
            9001,
            crate::mob_spawn::Mob {
                id: 9001,
                entity_type: zombie_type,
                category: crate::entity_types::MobCategory::Monster,
                x: 9.0,
                y: 62.1,
                z: 8.5,
                age: 0,
            },
        );
        let id = w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        w.tick_minecarts();
        let mob = w.mobs.get(&9001).unwrap();
        assert!(mob.x > 9.0, "矿车应把生物推开: {}", mob.x);
        let _ = id;
    }

    #[test]
    fn moving_cart_does_not_push_mob_during_death_window() {
        let mut w = flat_rails(8..=13, 62, 8);
        let zombie_type = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap() as u32;
        w.mobs.insert(9002, crate::mob_spawn::Mob {
            id: 9002,
            entity_type: zombie_type,
            category: crate::entity_types::MobCategory::Monster,
            x: 9.0,
            y: 62.1,
            z: 8.5,
            age: 0,
        });
        let mut vitals = crate::vitals::Vitals::default();
        vitals.health = 0.1;
        w.mob_vitals.insert(9002, vitals);
        assert!(w.hurt_mob(9002, 10.0, &crate::damage::DamageSource::of_type("player_attack"))
            .expect("lethal hit").died);
        let before = (w.mobs[&9002].x, w.mobs[&9002].y, w.mobs[&9002].z);

        w.spawn_minecart((8, 62, 8), 0.4, 0.0);
        w.tick_minecarts();
        let mob = &w.mobs[&9002];
        assert_eq!((mob.x, mob.y, mob.z), before, "dying entity remains in place");
        assert!(w.is_mob_dying(9002));
    }

    #[test]
    fn slope_slide_pushes_a_resting_cart_downhill() {
        let mut w = slope_world();
        let id = w.spawn_minecart((10, 62, 8), 0.0, 0.0);
        let steps = w.tick_minecarts();
        let (_, step) = steps.iter().find(|(i, _)| *i == id).expect("下滑");
        // ASCENDING_EAST 的下坡方向是 -x。
        assert!(step.position.0 < 10.5, "{step:?}");
        assert!(is_slope_shape("ascending_east"));
    }
}
