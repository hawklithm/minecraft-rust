//! E144：矿车（`AbstractMinecart` / `NewMinecartBehavior` 的最小直线轨道运行时）。
//!
//! 反编译依据（`work/jadx-out/sources/net/minecraft/`，26.3）：
//!  - `ServerEntity#handleMinecartPosRot`：矿车每 tick 把
//!    `NewMinecartBehavior.lerpSteps` 打包成 CB 56；没有 step 时每 60 tick
//!    补一条 `(position, deltaMovement, yRot, xRot, 1.0)`；
//!  - `NewMinecartBehavior`：`ON_RAIL_Y_OFFSET = 0.1`；
//!    朝向 `yRot = 180 - degrees(atan2(dz, dx))`（L297 / L379）；
//!  - `MinecartStep.STREAM_CODEC`：Vec3 ×2 + ROTATION_BYTE ×2 + f32。
//!
//! 如实保留的边界：只支持**直轨**（`shape=north_south|east_west`）；
//! 坡道 / 弯道 / 动力铁轨加速 / 碰撞 / 骑乘 / 掉落物都是后续工作。

use crate::block_interaction::BlockWorld;
use crate::game_packets_extra::MinecartStep;

/// `NewMinecartBehavior.ON_RAIL_Y_OFFSET`。
pub const ON_RAIL_Y_OFFSET: f64 = 0.1;
/// `EntityType.MINECART` 的尺寸（0.98 × 0.7）。
pub const MINECART_WIDTH: f64 = 0.98;
pub const MINECART_HEIGHT: f64 = 0.7;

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
    pub age: u32,
}

impl Cart {
    pub fn pos(&self) -> (f64, f64, f64) {
        (self.x, self.y, self.z)
    }
}

fn rail_name_ok(name: &str) -> bool {
    matches!(name, "rail" | "powered_rail" | "detector_rail" | "activator_rail")
}

/// `shape` → 移动轴（只认两条直轨）。
fn shape_axis(shape: &str) -> Option<char> {
    match shape {
        "north_south" => Some('z'),
        "east_west" => Some('x'),
        _ => None,
    }
}

/// `180 - degrees(atan2(dz, dx))`（`NewMinecartBehavior` L297）。
pub fn cart_yaw(dx: f64, dz: f64) -> f32 {
    180.0 - dz.atan2(dx).to_degrees() as f32
}

impl BlockWorld {
    /// 在 `pos`（轨道方块坐标）上方放一列矿车，`(vx, vz)` 是格/tick 初速度。
    pub fn spawn_minecart(&mut self, pos: (i32, i32, i32), vx: f64, vz: f64) -> u32 {
        let id = self.take_entity_id();
        let y = pos.1 as f64 + ON_RAIL_Y_OFFSET;
        self.minecarts.insert(
            id,
            Cart {
                id,
                x: pos.0 as f64 + 0.5,
                y,
                z: pos.2 as f64 + 0.5,
                vx,
                vz,
                y_rot: cart_yaw(vx, vz),
                age: 0,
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
        self.minecarts.remove(&id).is_some()
    }

    fn rail_shape_at(&self, pos: (i32, i32, i32)) -> Option<&'static str> {
        let id = self.block(pos)?;
        let name = crate::worldgen::block_name(id);
        let bare = name.strip_prefix("minecraft:").unwrap_or(&name);
        if !rail_name_ok(bare) {
            return None;
        }
        crate::state_props::state_value(self.state_at(pos), "shape").or(Some("north_south"))
    }

    /// 20 Hz 门控（与其他运行时相同的补帧模式）。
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
            for (id, step) in self.tick_minecarts() {
                match out.iter_mut().find(|(existing, _)| *existing == id) {
                    Some((_, steps)) => steps.push(step),
                    None => out.push((id, vec![step])),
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

    /// 单 tick：沿当前直轨前进；前方没有同轴直轨时停在当前方块中心。
    pub fn tick_minecarts(&mut self) -> Vec<(u32, MinecartStep)> {
        let ids: Vec<u32> = self.minecarts.keys().copied().collect();
        let mut out = Vec::new();
        for id in ids {
            let Some(mut cart) = self.minecarts.get(&id).cloned() else { continue };
            cart.age += 1;
            let rail_y = (cart.y - ON_RAIL_Y_OFFSET).floor() as i32;
            let cx = cart.x.floor() as i32;
            let cz = cart.z.floor() as i32;
            let Some(shape) = self.rail_shape_at((cx, rail_y, cz)) else {
                // 不在轨道上：停住（vanilla 会掉落，本服无掉落物矿车）。
                cart.vx = 0.0;
                cart.vz = 0.0;
                self.minecarts.insert(id, cart);
                continue;
            };
            let Some(axis) = shape_axis(shape) else {
                cart.vx = 0.0;
                cart.vz = 0.0;
                self.minecarts.insert(id, cart);
                continue;
            };
            let mut moved = false;
            if axis == 'x' {
                cart.vz = 0.0;
                if cart.vx != 0.0 {
                    let nx = cart.x + cart.vx;
                    let bx = nx.floor() as i32;
                    if bx != cx && self.rail_shape_at((bx, rail_y, cz)).and_then(shape_axis) != Some('x') {
                        cart.x = cx as f64 + 0.5;
                        cart.vx = 0.0;
                        moved = true;
                    } else {
                        cart.x = nx;
                        moved = true;
                    }
                }
            } else {
                cart.vx = 0.0;
                if cart.vz != 0.0 {
                    let nz = cart.z + cart.vz;
                    let bz = nz.floor() as i32;
                    if bz != cz && self.rail_shape_at((cx, rail_y, bz)).and_then(shape_axis) != Some('z') {
                        cart.z = cz as f64 + 0.5;
                        cart.vz = 0.0;
                        moved = true;
                    } else {
                        cart.z = nz;
                        moved = true;
                    }
                }
            }
            cart.y = rail_y as f64 + ON_RAIL_Y_OFFSET;
            cart.y_rot = cart_yaw(cart.vx, cart.vz);
            let step = MinecartStep {
                position: cart.pos(),
                movement: (cart.vx, 0.0, cart.vz),
                y_rot: cart.y_rot,
                x_rot: 0.0,
                weight: 1.0,
            };
            self.minecarts.insert(id, cart);
            if moved {
                out.push((id, step));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rail_world() -> BlockWorld {
        let mut w = BlockWorld::new(21);
        w.get_or_generate(0, 0);
        for x in 10..=13 {
            w.set_block((x, 61, 8), 1); // stone
            w.set_block_with_props((x, 62, 8), crate::worldgen::block_id("rail").unwrap(), &[("shape", "east_west")]);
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
    fn cart_moves_along_an_east_west_rail_and_stops_at_the_end() {
        let mut w = rail_world();
        let id = w.spawn_minecart((10, 62, 8), 0.5, 0.0);
        // 10.5 -> 11.0 -> 11.5 -> 12.0 -> 12.5 -> 13.0 -> 13.5 -> 13.5（末端的
        // 第 7 tick 被拦回方块中心并清零速度）。
        let mut xs = Vec::new();
        for _ in 0..7 {
            let steps = w.tick_minecarts();
            let (_, step) = steps.iter().find(|(i, _)| *i == id).expect("step");
            xs.push(step.position.0);
            assert_eq!(step.position.1, 62.1);
        }
        assert_eq!(xs, vec![11.0, 11.5, 12.0, 12.5, 13.0, 13.5, 13.5]);
        // 末端速度归零，之后没有 step。
        assert_eq!(w.minecart_speed(id), Some((0.0, 0.0)));
        assert!(w.tick_minecarts().is_empty());
    }

    #[test]
    fn north_south_ignores_the_x_velocity() {
        let mut w = BlockWorld::new(22);
        w.get_or_generate(0, 0);
        for z in 8..=10 {
            w.set_block((5, 61, z), 1);
            w.set_block_with_props((5, 62, z), crate::worldgen::block_id("rail").unwrap(), &[("shape", "north_south")]);
        }
        let id = w.spawn_minecart((5, 62, 8), 1.0, 0.2);
        let steps = w.tick_minecarts();
        let step = &steps.iter().find(|(i, _)| *i == id).unwrap().1;
        assert_eq!(step.position.0, 5.5, "x 不变");
        assert!((step.position.2 - 8.7).abs() < 1e-9, "沿 +z: {}", step.position.2);
        assert_eq!(step.movement.0, 0.0);
        assert_eq!(step.movement.2, 0.2);
    }

    #[test]
    fn no_rail_means_no_movement() {
        let mut w = BlockWorld::new(23);
        w.get_or_generate(0, 0);
        let id = w.spawn_minecart((3, 100, 3), 0.5, 0.0);
        assert!(w.tick_minecarts().is_empty());
        assert_eq!(w.minecart_speed(id), Some((0.0, 0.0)));
    }
}
