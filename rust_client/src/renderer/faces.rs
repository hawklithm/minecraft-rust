//! E125: 按面贴图（per-face sprites）+ 群系染色（biome tint）。
//!
//! HANDOFF_E124 §5.1 的第 1、2 条缺口：
//!   1. 一个方块只有一个 tile → 原木侧面=顶面、草方块侧面还是泥土色；
//!   2. 草地/树叶/水没有群系染色。
//!
//! 本模块把两个生成物读进来（都由 `work/` 下的脚本从真实资源/注册表产出）：
//!
//! * `work/mc-assets/face_sprites.bin`（`work/gen_face_sprites.py`）
//!   `magic "FSB1" | u32 state_count | u32 grid`
//!   然后 `state_count × 6 × u16`（面序 down,up,north,south,west,east）
//!   再 `state_count × 6 × u8`（`TintKind`）。
//!   来源：client-26.3.jar 的 `blockstates → model(parent 链) → faces[].texture`
//!   + `faces[].tintindex`；state id 由 `block_states.tsv` 的 base 累加得到。
//!
//! * `work/mc-assets/biome_tints.bin`（`work/gen_biome_tints.py`）
//!   `magic "BTN1" | u32 count`，每条 17 字节：
//!   `u32 biome_id | u8[3] grass | u8[3] foliage | u8[3] dry_foliage | u8[3] water | u8 modifier`。
//!   来源：server-26.3.jar 的 67 个 `data/minecraft/worldgen/biome/*.json`
//!   （temperature/downfall/effects）+ `textures/colormap/{grass,foliage,dry_foliage}.png`，
//!   按 `ColorMapColorUtil.get` 逐字求值。
//!
//! 两个文件缺失时全部回落到 E124 的单 tile 行为（不会 panic）。
//!
//! **如实保留的边界**：
//! * 只有"整立方体"模型被按面解析；楼梯/台阶/栅栏这类多 element 模型取第一个
//!   element 的六个面（形状仍是整块）。
//! * `dark_forest` 的草色修饰器用位置哈希近似 `BIOME_INFO_NOISE`（低频、确定性、
//!   但**不是**原版的 SimplexNoise）；swamp 的修饰器是逐字公式。
//! * `redstone_wire` / 作物茎的 tint 标记为 `Unsupported`（依赖 power/age，
//!   本实现不模拟），渲染为不染色。
//! * 群系混合按原版 `calculateBlockTint` 的 (2r+1)² 平均实现，r = 2。

use crate::world::{ChunkData, World};

/// 面数（整立方体）。
pub const FACE_COUNT: usize = 6;

/// 原版默认的 `biomeBlendRadius`（`ClientLevel.calculateBlockTint`）。
pub const BIOME_BLEND_RADIUS: i32 = 2;

/// `tintindex` 解析出来的染色种类（与生成脚本的常量一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TintKind {
    None,
    Grass,
    Foliage,
    DryFoliage,
    Water,
    /// 有 tint 但本实现不模拟（redstone wire 的 power 色、作物茎的 age 色）。
    Unsupported,
}

impl TintKind {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => TintKind::Grass,
            2 => TintKind::Foliage,
            3 => TintKind::DryFoliage,
            4 => TintKind::Water,
            5 => TintKind::Unsupported,
            255 => TintKind::Unsupported,
            _ => TintKind::None,
        }
    }

    /// 该 tint 是否需要一个真实的群系颜色（`false` 表示不染色或恒为白）。
    pub fn needs_biome_color(self) -> bool {
        matches!(
            self,
            TintKind::Grass | TintKind::Foliage | TintKind::DryFoliage | TintKind::Water
        )
    }
}

/// 一个群系的四套颜色（`Biome.getGrassColor` / `getFoliageColor` /
/// `getDryFoliageColor` / `getWaterColor`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BiomeColors {
    pub grass: [u8; 3],
    pub foliage: [u8; 3],
    pub dry_foliage: [u8; 3],
    pub water: [u8; 3],
    /// 0 = none, 1 = dark_forest, 2 = swamp（`GrassColorModifier` 枚举序）。
    pub modifier: u8,
}

impl BiomeColors {
    /// 群系表缺失时的兜底（plains 的值）。
    pub const DEFAULT: BiomeColors = BiomeColors {
        grass: [0x91, 0xBD, 0x59],
        foliage: [0x77, 0xAB, 0x2F],
        dry_foliage: [0x5C, 0x6B, 0x3C],
        water: [0x3F, 0x76, 0xE4],
        modifier: 0,
    };

    /// 按 `TintKind` 取对应颜色；`None`/`Unsupported` 返回白（不改变贴图）。
    pub fn color_for(self, kind: TintKind) -> [u8; 3] {
        match kind {
            TintKind::Grass => self.grass,
            TintKind::Foliage => self.foliage,
            TintKind::DryFoliage => self.dry_foliage,
            TintKind::Water => self.water,
            _ => [255, 255, 255],
        }
    }
}

// ── face_sprites.bin ────────────────────────────────────────────────────────

struct FaceTable {
    grid: u32,
    sprites: Vec<u16>,
    tints: Vec<u8>,
}

static FACE_TABLE: std::sync::OnceLock<Option<FaceTable>> = std::sync::OnceLock::new();

fn face_table() -> Option<&'static FaceTable> {
    FACE_TABLE
        .get_or_init(|| {
            let dir = crate::renderer::atlas::assets_dir()?;
            let bytes = std::fs::read(dir.join("face_sprites.bin")).ok()?;
            if bytes.len() < 12 || &bytes[0..4] != b"FSB1" {
                return None;
            }
            let state_count = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
            let grid = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
            let sprite_bytes = state_count.checked_mul(FACE_COUNT)?.checked_mul(2)?;
            let tint_bytes = state_count.checked_mul(FACE_COUNT)?;
            if bytes.len() < 12 + sprite_bytes + tint_bytes {
                return None;
            }
            let body = &bytes[12..12 + sprite_bytes];
            let sprites: Vec<u16> = body
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let tints = bytes[12 + sprite_bytes..12 + sprite_bytes + tint_bytes].to_vec();
            Some(FaceTable { grid, sprites, tints })
        })
        .as_ref()
}

/// 面表是否可用（资产缺失时返回 false，调用方回落到单 tile）。
pub fn face_table_available() -> bool {
    face_table().is_some()
}

/// `face_code`（1..=6，见 `mesher::Face::code`）→ 面表下标（0..6）。
/// 面表存的是 [down, up, north, south, west, east]，而 code 是
/// 1=NegX(west) 2=PosX(east) 3=NegY(down) 4=PosY(up) 5=NegZ(north) 6=PosZ(south)。
pub fn face_index(face_code: u32) -> usize {
    match face_code {
        1 => 4, // west
        2 => 5, // east
        3 => 0, // down
        4 => 1, // up
        5 => 2, // north
        6 => 3, // south
        _ => 0,
    }
}

/// 该 state 的某个面用哪个 tile。`None` = 面表里没有（调用方回落）。
pub fn face_sprite(state: u32, face_code: u32) -> Option<u16> {
    let table = face_table()?;
    let idx = (state as usize).checked_mul(FACE_COUNT)? + face_index(face_code);
    table.sprites.get(idx).copied().filter(|&s| s != 0)
}

/// 该 state 的某个面的染色种类。
pub fn face_tint_kind(state: u32, face_code: u32) -> TintKind {
    let Some(table) = face_table() else { return TintKind::None };
    let Some(idx) = (state as usize).checked_mul(FACE_COUNT) else { return TintKind::None };
    table
        .tints
        .get(idx + face_index(face_code))
        .copied()
        .map(TintKind::from_u8)
        .unwrap_or(TintKind::None)
}

/// 图集网格边长（面表里记录的 GRID，必须与 `pipeline::ATLAS_GRID` 一致）。
pub fn face_table_grid() -> u32 {
    face_table().map(|t| t.grid).unwrap_or(0)
}

// ── biome_tints.bin ─────────────────────────────────────────────────────────

static BIOME_TINTS: std::sync::OnceLock<Vec<BiomeColors>> = std::sync::OnceLock::new();

fn biome_tints() -> &'static [BiomeColors] {
    BIOME_TINTS.get_or_init(|| {
        let Some(dir) = crate::renderer::atlas::assets_dir() else { return Vec::new() };
        let Ok(bytes) = std::fs::read(dir.join("biome_tints.bin")) else { return Vec::new() };
        if bytes.len() < 8 || &bytes[0..4] != b"BTN1" {
            return Vec::new();
        }
        let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        const ENTRY: usize = 4 + 12 + 1; // id + 4×rgb + modifier
        if bytes.len() < 8 + count * ENTRY {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let o = 8 + i * ENTRY;
            let rgb = |at: usize| [bytes[at], bytes[at + 1], bytes[at + 2]];
            out.push(BiomeColors {
                grass: rgb(o + 4),
                foliage: rgb(o + 7),
                dry_foliage: rgb(o + 10),
                water: rgb(o + 13),
                modifier: bytes[o + 16],
            });
        }
        out
    })
}

/// 群系表是否可用。
pub fn biome_tints_available() -> bool {
    !biome_tints().is_empty()
}

/// 群系全局注册 id → 颜色（越界回落到 plains）。
pub fn biome_colors(biome: u32) -> BiomeColors {
    biome_tints().get(biome as usize).copied().unwrap_or(BiomeColors::DEFAULT)
}

/// `GrassColorModifier.SWAMP.modifyColor`：`(c & 0xFEFEFE) + 0x28340A >> 1`。
///
/// 证据：`javap net.minecraft.world.level.biome.BiomeSpecialEffects$GrassColorModifier$2`
/// —— `ldc 16711422 (0xFEFEFE)` / `iand` / `ldc 2634762 (0x28340A)` / `iadd` /
/// `iushr 1`，最后 `ARGB.opaque` 补 alpha。
pub fn apply_swamp_modifier(c: [u8; 3]) -> [u8; 3] {
    let v = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32;
    let m = ((v & 0x00FE_FEFE) + 0x0028_340A) >> 1;
    [((m >> 16) & 0xFF) as u8, ((m >> 8) & 0xFF) as u8, (m & 0xFF) as u8]
}

/// `GrassColorModifier.DARK_FOREST.modifyColor`：按
/// `BIOME_INFO_NOISE.get(x*0.0225, z*0.0225) < -0.1` 在两种深绿之间二选一
/// （`dark = -11766212 (0xFF4C6A0C)`、`normal = -9801671 (0xFF6A8A19)`）。
///
/// **边界**：原版用 `SimplexNoise(LegacyRandomSource(2345), true)`；客户端没有
/// 移植该噪声，这里用同一个"低频、按 1 格量化、确定性"的位置哈希近似。视觉上
/// 同样是深林里成片的深浅斑块，但**不是**原版噪声的逐点值。
pub fn apply_dark_forest_modifier(x: i32, z: i32) -> [u8; 3] {
    // 量化到 4 格（0.0225 的周期约 44 格，取 4 格步长形成成片斑块）。
    let qx = (x as i64).div_euclid(4);
    let qz = (z as i64).div_euclid(4);
    let mut h = qx.wrapping_mul(0x9E37_79B9_7F4A_7C15u64 as i64)
        ^ qz.wrapping_mul(0xC2B2_AE3D_27D4_EB4Fu64 as i64);
    h ^= ((h as u64) >> 29) as i64;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9u64 as i64);
    h ^= ((h as u64) >> 32) as i64;
    // 映射到 [-1, 1)
    let n = ((h & 0xFFFF) as f64 / 32768.0) - 1.0;
    if n < -0.1 {
        [0x4C, 0x6A, 0x0C] // -11766212
    } else {
        [0x6A, 0x8A, 0x19] // -9801671
    }
}

/// 单个方块位置的群系 id（section 的 4×4×4 生物群系单元）。
pub fn biome_at(chunk: &ChunkData, x: usize, y: usize, z: usize) -> u32 {
    match chunk.sections.get(y / 16) {
        Some(sec) => sec.biome(x % 16, y % 16, z % 16),
        None => 0,
    }
}

/// 世界坐标的群系 id（跨区块；未加载区块回落 0）。
pub fn biome_at_world(world: &World, wx: i32, wy: i32, wz: i32) -> u32 {
    world.biome(wx, wy, wz)
}

/// 一个位置的**未混合**群系颜色，套上 `GrassColorModifier`。
fn colors_with_modifier(biome: u32, wx: i32, wz: i32) -> BiomeColors {
    let mut c = biome_colors(biome);
    match c.modifier {
        2 => c.grass = apply_swamp_modifier(c.grass),          // swamp
        1 => c.grass = apply_dark_forest_modifier(wx, wz),     // dark_forest
        _ => {}
    }
    c
}

/// 原版 `ClientLevel.calculateBlockTint`：在 `(2r+1)²` 个方块上取各自群系颜色，
/// RGB 分量分别求和后整除 `(2r+1)²`（r = `biomeBlendRadius`，默认 2）。
pub fn blended_biome_colors(world: &World, wx: i32, wy: i32, wz: i32) -> BiomeColors {
    let r = BIOME_BLEND_RADIUS;
    let side = (2 * r + 1) as i64;
    let total = (side * side) as i64;
    let mut sum = [0i64; 12]; // grass(3) foliage(3) dry(3) water(3)
    for dz in -r..=r {
        for dx in -r..=r {
            let c = colors_with_modifier(
                world.biome(wx + dx, wy, wz + dz),
                wx + dx,
                wz + dz,
            );
            for (i, v) in c.grass.iter().enumerate() {
                sum[i] += *v as i64;
            }
            for (i, v) in c.foliage.iter().enumerate() {
                sum[3 + i] += *v as i64;
            }
            for (i, v) in c.dry_foliage.iter().enumerate() {
                sum[6 + i] += *v as i64;
            }
            for (i, v) in c.water.iter().enumerate() {
                sum[9 + i] += *v as i64;
            }
        }
    }
    let avg = |o: usize| {
        [
            (sum[o] / total) as u8,
            (sum[o + 1] / total) as u8,
            (sum[o + 2] / total) as u8,
        ]
    };
    BiomeColors {
        grass: avg(0),
        foliage: avg(3),
        dry_foliage: avg(6),
        water: avg(9),
        modifier: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_index_matches_the_generated_face_order() {
        // 面表按 [down, up, north, south, west, east] 存。
        assert_eq!(face_index(3), 0, "NegY 是 down");
        assert_eq!(face_index(4), 1, "PosY 是 up");
        assert_eq!(face_index(5), 2, "NegZ 是 north");
        assert_eq!(face_index(6), 3, "PosZ 是 south");
        assert_eq!(face_index(1), 4, "NegX 是 west");
        assert_eq!(face_index(2), 5, "PosX 是 east");
    }

    #[test]
    fn tint_kind_round_trips() {
        for (v, k) in [
            (0u8, TintKind::None),
            (1, TintKind::Grass),
            (2, TintKind::Foliage),
            (3, TintKind::DryFoliage),
            (4, TintKind::Water),
            (5, TintKind::Unsupported),
            (255, TintKind::Unsupported),
        ] {
            assert_eq!(TintKind::from_u8(v), k);
        }
        assert!(TintKind::Grass.needs_biome_color());
        assert!(!TintKind::None.needs_biome_color());
    }

    /// E125 核心断言：草方块的三组面必须拿到**三个不同的 tile**
    /// （顶=grass_block_top、侧=grass_block_side、底=dirt）。
    #[test]
    fn grass_block_uses_three_different_tiles_per_face() {
        if !face_table_available() {
            return;
        }
        let state = 9; // grass_block snowy=false（work/block_states.tsv）
        let top = face_sprite(state, 4).expect("up face");
        let side = face_sprite(state, 5).expect("north face");
        let bottom = face_sprite(state, 3).expect("down face");
        assert_ne!(top, side, "顶面与侧面必须不同图");
        assert_ne!(top, bottom, "顶面与底面必须不同图");
        assert_ne!(side, bottom, "侧面与底面必须不同图（侧面有草沿）");
    }

    /// 原木：顶面（年轮）与侧面（树皮）不同图。
    #[test]
    fn oak_log_top_and_side_differ() {
        if !face_table_available() {
            return;
        }
        // oak_log base=139（axis=x），默认状态 axis=y 是 140（work/block_states.tsv）。
        let default_state = 140;
        let top = face_sprite(default_state, 4).expect("up");
        let side = face_sprite(default_state, 5).expect("north");
        assert_ne!(top, side, "原木顶面(年轮)与侧面(树皮)必须不同图");
        // axis=x 时东/西两面才是年轮（旋转生效的直接证据）
        let east = face_sprite(139, 2).expect("axis=x east");
        assert_eq!(east, top, "axis=x 时东面应该是年轮，和 axis=y 的顶面同图");
        let up = face_sprite(139, 4).expect("axis=x up");
        assert_eq!(up, side, "axis=x 时顶面应该是树皮");
    }

    /// 只有一个 tile 的方块（石头）六面必须同图。
    #[test]
    fn stone_is_identical_on_all_six_faces() {
        if !face_table_available() {
            return;
        }
        let sprites: Vec<u16> = (1..=6).filter_map(|c| face_sprite(1, c)).collect();
        assert_eq!(sprites.len(), 6, "stone 六面都要有图");
        assert!(sprites.iter().all(|&s| s == sprites[0]), "stone 六面同图: {sprites:?}");
    }

    /// 面表里的 tile 必须落在图集容量内。
    #[test]
    fn face_tiles_are_inside_the_atlas() {
        if !face_table_available() {
            return;
        }
        let grid = face_table_grid();
        assert_eq!(grid, crate::renderer::pipeline::ATLAS_GRID);
        let cap = (grid * grid) as u16;
        for state in 1u32..4000 {
            for code in 1..=6 {
                if let Some(s) = face_sprite(state, code) {
                    assert!(s < cap, "state {state} face {code} -> sprite {s} >= {cap}");
                }
            }
        }
    }

    /// 草方块顶面必须是 Grass 染色，底面（泥土）不染色。
    #[test]
    fn grass_block_tints_only_the_top() {
        if !face_table_available() {
            return;
        }
        assert_eq!(face_tint_kind(9, 4), TintKind::Grass, "顶面要群系染色");
        assert_eq!(face_tint_kind(9, 3), TintKind::None, "底面是泥土，不染色");
    }

    /// 树叶走 foliage 染色；石头完全不染色。
    #[test]
    fn leaves_are_foliage_tinted_and_stone_is_not() {
        if !face_table_available() {
            return;
        }
        // oak_leaves 默认状态 294（base=267，28 个状态）。
        for code in 1..=6 {
            assert_eq!(face_tint_kind(294, code), TintKind::Foliage, "橡树叶六面都要 foliage 染色");
            assert_eq!(face_tint_kind(1, code), TintKind::None, "石头不能染色");
        }
    }

    #[test]
    fn biome_table_matches_vanilla_values() {
        if !biome_tints_available() {
            return;
        }
        // 26.3 wire registry order: desert=15, forest=22, plains=41, swamp=56.
        // (The earlier local-order IDs became stale when E180 aligned wire IDs.)
        let plains = biome_colors(41);
        assert_eq!(plains.grass, [0x91, 0xBD, 0x59], "plains 草色");
        assert_eq!(plains.foliage, [0x77, 0xAB, 0x2F], "plains 叶色");
        let forest = biome_colors(22);
        assert_eq!(forest.grass, [0x79, 0xC0, 0x5A], "forest 草色");
        let desert = biome_colors(15);
        assert_eq!(desert.grass, [0xBF, 0xB7, 0x55], "desert 草色");
        // 不同群系的草色必须不同（否则染色没生效）
        assert_ne!(plains.grass, desert.grass);
        assert_ne!(plains.grass, forest.grass);
        // 水的颜色：swamp 是 #617B64，其它是 #3F76E4
        assert_eq!(biome_colors(56).water, [0x61, 0x7B, 0x64], "swamp 水色");
        assert_eq!(biome_colors(41).water, [0x3F, 0x76, 0xE4], "plains 水色");
    }

    #[test]
    fn swamp_modifier_matches_the_vanilla_formula() {
        // (0x91BD59 & 0xFEFEFE) = 0x90BC58 ; + 0x28340A = 0xB8F062 ; >> 1 = 0x5C7831
        assert_eq!(apply_swamp_modifier([0x91, 0xBD, 0x59]), [0x5C, 0x78, 0x31]);
    }

    #[test]
    fn dark_forest_modifier_picks_one_of_two_vanilla_greens() {
        let dark = [0x4C, 0x6A, 0x0C];
        let normal = [0x6A, 0x8A, 0x19];
        let mut seen = std::collections::BTreeSet::new();
        for x in -40..40 {
            for z in -40..40 {
                let c = apply_dark_forest_modifier(x, z);
                assert!(c == dark || c == normal, "只能是原版两种深绿之一: {c:?}");
                seen.insert(c);
            }
        }
        assert_eq!(seen.len(), 2, "两种颜色都应出现（成片斑块，不是恒定值）");
    }

    #[test]
    fn color_for_maps_every_tint_kind() {
        let c = BiomeColors::DEFAULT;
        assert_eq!(c.color_for(TintKind::Grass), c.grass);
        assert_eq!(c.color_for(TintKind::Foliage), c.foliage);
        assert_eq!(c.color_for(TintKind::DryFoliage), c.dry_foliage);
        assert_eq!(c.color_for(TintKind::Water), c.water);
        assert_eq!(c.color_for(TintKind::None), [255, 255, 255]);
        assert_eq!(c.color_for(TintKind::Unsupported), [255, 255, 255]);
    }
}
