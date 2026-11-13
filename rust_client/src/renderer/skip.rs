//! E137: `Block#skipRendering` 互不渲染表 + `getFaceOcclusionShape` 空判定。
//!
//! 证据（`work/jadx-out/sources`，26.3）：
//! * `Block.shouldRenderFace`（Block.java L312-321）先看邻居的
//!   `getFaceOcclusionShape` 是否为 `Shapes.block()`，再问
//!   `state.skipRendering(neighborState, direction)`。
//! * `HalfTransparentBlock#skipRendering`（L14-18）：`neighbor.is(this)`；
//!   `TransparentBlock` 继承它 → 玻璃 / 染色玻璃 / 遮光玻璃 / 冰 / 蓝冰 /
//!   浮冰 / 黏液块 / 蜂蜜块 / 铜格栅只和**同一种方块**互不渲染。
//!   这些方块同时是 `noOcclusion`（面遮挡形状为空），所以「不同种」相邻时
//!   两个内面都要画。
//! * `IronBarsBlock#skipRendering`（L61-71）：栏杆族竖直面永远互不渲染；
//!   水平面需要两边都朝该方向连接（客户端未解码 state 属性，见边界）。
//! * `PowderSnowBlock` L52-57 / `MangroveRootsBlock` L27-29（仅 Y）/
//!   `LiquidBlock` L114-116（同种流体）。
//! * `LeavesBlock` L47-52 只在 `cutoutLeaves=false` 时生效；本客户端固定
//!   精细画质，故不参与。
//!
//! 表由 `work/gen_state_skip.py` 生成：`work/mc-assets/state_skip.bin`
//! （`SKP1` = magic + u32 state_count + state_count × u16：
//! bits 0..=11 组号，bit 15 = no-occlusion）。资产缺失时全部返回 0/false，
//! 渲染行为回落到 E136 之前（不会破坏既有场景）。
//!
//! **如实保留的边界**：栏杆水平面（需要 `east|north|south|west` 属性）与
//! 快画质树叶互不渲染未实现；`skip_rendering` 只作为**额外剔除**，从不
//! 反向放开已被遮挡的面。

const MAGIC: &[u8; 4] = b"SKP1";
/// 组号位数。
const GROUP_BITS: u16 = 0x0FFF;
/// `noOcclusion` 标志位。
const NO_OCCLUSION: u16 = 0x8000;

struct SkipTable {
    states: Vec<u16>,
}

static TABLE: std::sync::OnceLock<Option<SkipTable>> = std::sync::OnceLock::new();

fn table() -> Option<&'static SkipTable> {
    TABLE
        .get_or_init(|| {
            let dir = crate::renderer::atlas::assets_dir()?;
            let bytes = std::fs::read(dir.join("state_skip.bin")).ok()?;
            if bytes.len() < 8 || &bytes[0..4] != MAGIC {
                return None;
            }
            let count = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
            if bytes.len() < 8 + count * 2 {
                return None;
            }
            let states = bytes[8..8 + count * 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Some(SkipTable { states })
        })
        .as_ref()
}

/// 表是否加载成功（测试/诊断）。
pub fn table_available() -> bool {
    table().is_some()
}

/// 原始 16 位（组号 + no-occlusion 位）；缺失为 0。
pub fn raw(state: u32) -> u16 {
    table()
        .and_then(|t| t.states.get(state as usize).copied())
        .unwrap_or(0)
}

/// `skipRendering` 组号（0 = 不参与）。
pub fn group(state: u32) -> u16 {
    raw(state) & GROUP_BITS
}

/// 该 state 的面遮挡形状是否为空（`noOcclusion` 满块）。
///
/// 只对**整块路径**有意义：玻璃/冰这类满立方体的内面必须画出来。
pub fn no_occlusion(state: u32) -> bool {
    raw(state) & NO_OCCLUSION != 0
}

/// `Block#skipRendering(state, neighborState, direction)`。
///
/// `face` 是 `mesher::Face::code()`（1=west 2=east 3=down 4=up 5=north 6=south）。
pub fn skip_rendering(state: u32, neighbor: u32, face: u8) -> bool {
    let a = group(state);
    if a == 0 || a != group(neighbor) {
        return false;
    }
    match a >> 8 {
        // 半透明方块：同一种方块全方向互不渲染。
        0 => true,
        // 栏杆族：只有竖直面（UP/DOWN）无条件互不渲染。
        1 => matches!(face, 3 | 4),
        // 细雪。
        2 => true,
        // 红树根：仅 Y 轴。
        3 => matches!(face, 3 | 4),
        // 同种流体。
        4 => true,
        _ => true,
    }
}

/// 整块路径的可见性：邻居是否遮挡这个面（`getFaceOcclusionShape` 近似）。
///
/// 空气/流体不遮挡；标了 no-occlusion 的满块（玻璃/冰…）也不遮挡。
pub fn blocks_face(state: u32) -> bool {
    state != crate::renderer::mesher::AIR && !crate::renderer::mesher::is_fluid_state(state)
        && !no_occlusion(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 26.3 registry 的默认 state id（`work/block_states.tsv`）。
    const GLASS: u32 = 661;
    const ICE: u32 = 8597;
    const WATER: u32 = 89;
    const LAVA: u32 = 105;
    const IRON_BARS: u32 = 9723;
    const STONE: u32 = 1;

    #[test]
    fn half_transparent_blocks_only_skip_against_the_same_block() {
        if !table_available() {
            return;
        }
        assert_ne!(group(GLASS), 0);
        assert!(no_occlusion(GLASS), "玻璃的面遮挡形状为空");
        // 同种方块：六个方向都互不渲染。
        for face in 1..=6 {
            assert!(skip_rendering(GLASS, GLASS, face), "face {face}");
        }
        // 不同种半透明方块：不互不渲染（两个内面都要画）。
        assert!(!skip_rendering(GLASS, ICE, 2));
        assert!(!skip_rendering(ICE, GLASS, 1));
        // 石头没有 skip 组，且照常遮挡。
        assert_eq!(group(STONE), 0);
        assert!(blocks_face(STONE));
        assert!(!blocks_face(GLASS));
    }

    #[test]
    fn bars_skip_vertically_only() {
        if !table_available() {
            return;
        }
        assert_eq!(group(IRON_BARS), 0x0100);
        assert!(skip_rendering(IRON_BARS, IRON_BARS, 3), "down");
        assert!(skip_rendering(IRON_BARS, IRON_BARS, 4), "up");
        // 水平需要两边都连接（属性未建模）→ 这里保守不出。
        assert!(!skip_rendering(IRON_BARS, IRON_BARS, 5));
        assert!(!skip_rendering(IRON_BARS, IRON_BARS, 1));
    }

    #[test]
    fn liquids_only_skip_against_the_same_fluid() {
        if !table_available() {
            return;
        }
        assert_eq!(group(WATER), 0x0400);
        assert!(skip_rendering(WATER, WATER, 4));
        assert!(!skip_rendering(WATER, LAVA, 4));
        assert_ne!(group(WATER), group(LAVA));
    }
}
