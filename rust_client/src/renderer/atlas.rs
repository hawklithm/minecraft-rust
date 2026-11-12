//! C3-3 procedural block texture atlas.
//!
//! The real 26.3 client loads Minecraft's resource pack (block textures,
//! mipmaps, animated tiles) and resolves sprite ids through an atlas rectangle
//! buffer (Pomme `shaders/atlas_sprite.glsl`). This module is a **bounded
//! substitute**: a deterministic 16×16 grid of 16×16 RGBA tiles generated in
//! memory, so C3-4 can upload one image and the C3-2 vertex shader's
//! `(sprite % 16, sprite / 16)` cell arithmetic works without an SSBO.
//!
//! Evidence for the grid size: `renderer/pipeline.rs` `ATLAS_GRID = 16` and the
//! WGSL vertex shader's `cell = vec2(sprite % 16, sprite / 16)`. Layout here
//! must stay in lockstep with those.
//!
//! Bounded boundary (honest): sprite 0 is a missing tile; the 255 remaining
//! slots are shared by all 1286+ block-state registry ids via a modulo, and
//! colours come from a small known-id table plus a deterministic hash, NOT from
//! the vanilla texture pack. Two different blocks can therefore share a tile.

use crate::renderer::pipeline::{ATLAS_GRID, SPRITE_BITS};

/// Pixels per sprite tile (one square tile).
pub const TILE_PX: u32 = 16;
/// Tiles per atlas axis — must equal `pipeline::ATLAS_GRID`.
pub const GRID: u32 = ATLAS_GRID;
/// Atlas side length in pixels.
pub const ATLAS_PX: u32 = TILE_PX * GRID;
/// Total sprite slots.
pub const SPRITE_COUNT: u32 = GRID * GRID;
/// Reserved slot for the "missing texture" tile.
pub const MISSING_SPRITE: u16 = 0;

/// A CPU-side RGBA8 atlas (uploaded to a Vulkan image in C3-4).
#[derive(Debug, Clone)]
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, row-major, RGBA8.
    pub rgba: Vec<u8>,
}

/// Deterministic colour for a block-state registry id. The first few ids match
/// the well-known 26.3 registry order (air / stone / grass / dirt / …); the
/// rest come from a stable integer hash.
pub fn block_color(block: u32) -> [u8; 4] {
    match block {
        0 => [0, 0, 0, 0],           // air — never meshed
        1 => [125, 125, 125, 255],   // stone, grey
        2 => [108, 166, 75, 255],    // grass block, green
        3 => [134, 96, 67, 255],     // dirt, brown
        4 => [158, 158, 158, 255],   // cobblestone, light grey
        5 => [196, 178, 126, 255],   // sand, tan
        _ => hash_color(block),
    }
}

fn hash_color(block: u32) -> [u8; 4] {
    // xorshift-style integer hash -> stable, well-spread RGB.
    let mut h = block.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    let r = 60 + ((h & 0x7F) as u8);
    let g = 60 + (((h >> 8) & 0x7F) as u8);
    let b = 60 + (((h >> 16) & 0x7F) as u8);
    [r, g, b, 255]
}

/// M5-1: 真实 26.3 贴图图集（`work/extract_textures.py` 从 client-26.3.jar 生成）。
///
/// 目录解析顺序：`MC_ASSETS` 环境变量 → `work/mc-assets` → `../work/mc-assets`。
/// 找不到就回落到程序化图集，行为与 C3-3 完全一致（不会 panic）。
pub fn assets_dir() -> Option<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("MC_ASSETS") {
        dirs.push(std::path::PathBuf::from(dir));
    }
    dirs.push(std::path::PathBuf::from("work/mc-assets"));
    dirs.push(std::path::PathBuf::from("../work/mc-assets"));
    dirs.into_iter().find(|d| d.join("atlas_blocks.png").exists())
}

/// `block id → sprite`，来自 `sprites.json`（只在真实图集存在时非空）。
static REAL_SPRITES: std::sync::OnceLock<std::collections::HashMap<u32, u16>> =
    std::sync::OnceLock::new();

fn real_sprites() -> &'static std::collections::HashMap<u32, u16> {
    REAL_SPRITES.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        let Some(dir) = assets_dir() else { return map };
        let Ok(text) = std::fs::read_to_string(dir.join("sprites.json")) else {
            return map;
        };
        // 极简 JSON：{"sprites": [[],[id],[]…]} —— 逐层扫描方括号即可，
        // 不引入 serde 依赖（客户端已有 serde，但这里保持零成本）。
        let Some(start) = text.find("\"sprites\"") else { return map };
        let mut tile = 0u16;
        let mut depth = 0i32;
        let mut number = String::new();
        for ch in text[start..].chars() {
            match ch {
                '[' => {
                    depth += 1;
                    if depth == 2 {
                        tile = tile.wrapping_add(1);
                        number.clear();
                    }
                }
                ']' => {
                    if depth == 2 && !number.is_empty() {
                        if let Ok(block) = number.parse::<u32>() {
                            map.entry(block).or_insert(tile);
                        }
                        number.clear();
                    }
                    depth -= 1;
                    if depth <= 1 {
                        break;
                    }
                }
                c if c.is_ascii_digit() => number.push(c),
                ',' => number.clear(),
                _ => {}
            }
        }
        map
    })
}

/// `block-state id → sprite`，来自 `sprites_by_state.bin`。
///
/// **E124 修正**：网格里存的是 block-**state** id（水=89、泥土=10…，共 35321
/// 个），而 `sprites.json` 的键是方块 id（water=36）。旧实现拿 state id 直接
/// 查方块表，于是水查到的是"第 89 号方块"的贴图（粉色）——这就是 E123 里
/// "水是粉色、草地是怪色"的根因。`work/gen_state_sprites.py` 把
/// `state → STATE_BASE → 方块 id → tile` 展开成一张 u16 表。
static STATE_SPRITES: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();

fn state_sprites() -> &'static [u16] {
    STATE_SPRITES.get_or_init(|| {
        let Some(dir) = assets_dir() else { return Vec::new() };
        let Ok(bytes) = std::fs::read(dir.join("sprites_by_state.bin")) else {
            return Vec::new();
        };
        bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    })
}

/// Map a block-state registry id to an atlas sprite id.
/// Sprite 0 is reserved for the missing tile, so real blocks occupy 1..=4095.
///
/// 优先用真实贴图的 state 表；没有映射（或图集缺失）时回落到 C3-3 的
/// 确定性取模，保证任何 state id 都有图。
pub fn sprite_for_block(block: u32) -> u16 {
    if block == 0 {
        return MISSING_SPRITE;
    }
    if let Some(&sprite) = state_sprites().get(block as usize) {
        if sprite != 0 {
            return sprite;
        }
    }
    if let Some(sprite) = real_sprites().get(&block) {
        return *sprite;
    }
    let slots = SPRITE_COUNT - 1;
    (((block - 1) % slots) + 1) as u16
}

/// Pack the sprite id (low `SPRITE_BITS` bits) and a face code (top 3 bits)
/// exactly the way Pomme's `mesher.rs::packed_with_shade` does:
/// `sprite | face << SPRITE_BITS`. The WGSL vertex shader masks with 8191.
pub fn pack_sprite(block: u32, face_code: u32) -> u32 {
    (sprite_for_block(block) as u32) | (face_code << SPRITE_BITS)
}

impl Atlas {
    /// M5-1: 加载 `work/mc-assets/atlas_blocks.png`（真实 26.3 方块贴图）。
    ///
    /// 尺寸必须是 `ATLAS_PX` 见方、RGBA8；否则返回 `None` 让调用方回落。
    pub fn load_real() -> Option<Self> {
        let dir = assets_dir()?;
        let img = image::open(dir.join("atlas_blocks.png")).ok()?.to_rgba8();
        if img.width() != ATLAS_PX || img.height() != ATLAS_PX {
            return None;
        }
        Some(Atlas { width: ATLAS_PX, height: ATLAS_PX, rgba: img.into_raw() })
    }

    /// Generate the full atlas: real textures when the resource pack is
    /// extracted, otherwise the C3-3 procedural placeholder.
    ///
    /// 程序化路径下每个 tile 有 `block_color`、一圈压暗的边框（截图里能看出
    /// 四边形边界）和 4×4 棋盘纹理（能看出面朝向）。
    pub fn generate() -> Self {
        if let Some(real) = Atlas::load_real() {
            return real;
        }
        Self::generate_procedural()
    }

    /// The C3-3 procedural atlas (kept as the fallback and for tests).
    pub fn generate_procedural() -> Self {
        let mut rgba = vec![0u8; (ATLAS_PX * ATLAS_PX * 4) as usize];
        for sprite in 0..SPRITE_COUNT {
            let cx = sprite % GRID;
            let cy = sprite / GRID;
            for py in 0..TILE_PX {
                for px in 0..TILE_PX {
                    let mut c = if sprite == MISSING_SPRITE as u32 {
                        // Magenta / black checker, the classic missing tile.
                        if (px / 4 + py / 4) & 1 == 0 {
                            [255, 0, 220, 255]
                        } else {
                            [0, 0, 0, 255]
                        }
                    } else {
                        block_color(sprite)
                    };
                    if px == 0 || py == 0 || px == TILE_PX - 1 || py == TILE_PX - 1 {
                        // Widen to u32: 255 * 3 overflows u8 in debug builds.
                        c = [
                            (c[0] as u32 * 3 / 4) as u8,
                            (c[1] as u32 * 3 / 4) as u8,
                            (c[2] as u32 * 3 / 4) as u8,
                            255,
                        ];
                    } else if (px / 4 + py / 4) & 1 == 1 {
                        c = [
                            c[0].saturating_add(8),
                            c[1].saturating_add(8),
                            c[2].saturating_add(8),
                            255,
                        ];
                    }
                    let x = cx * TILE_PX + px;
                    let y = cy * TILE_PX + py;
                    let o = ((y * ATLAS_PX + x) * 4) as usize;
                    rgba[o..o + 4].copy_from_slice(&c);
                }
            }
        }
        Atlas { width: ATLAS_PX, height: ATLAS_PX, rgba }
    }

    /// Read one pixel (for tests and C3-4 image upload verification).
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * self.width + x) * 4) as usize;
        [
            self.rgba[o],
            self.rgba[o + 1],
            self.rgba[o + 2],
            self.rgba[o + 3],
        ]
    }

    /// The centre pixel of a sprite tile (avoids the border darkening).
    pub fn tile_center(&self, sprite: u16) -> [u8; 4] {
        let cx = (sprite as u32) % GRID;
        let cy = (sprite as u32) / GRID;
        self.pixel(cx * TILE_PX + TILE_PX / 2, cy * TILE_PX + TILE_PX / 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E123：**只有空气（state 0）** 允许落到 sprite 0（缺失贴图）。
    /// 网格里若出现 sprite 0，说明空气被当成方块网格化了 —— 这条钉住它。
    #[test]
    fn only_air_maps_to_the_missing_sprite() {
        let zero: Vec<u32> = (0u32..600).filter(|&id| sprite_for_block(id) == 0).collect();
        assert_eq!(zero, vec![0], "只有 state 0（空气）可以是缺失贴图");
        for id in [1u32, 10, 89, 100, 200] {
            assert_ne!(sprite_for_block(id), 0, "state {id} 不能落到缺失贴图");
        }
    }

    /// E123 诊断：水（state 89）在图集里落在哪个 sprite、中心像素是什么颜色。
    /// 用来解释"垂直向下看整屏发黑"。跑法：
    /// `cargo test --release water_sprite_colour -- --nocapture`
    #[test]
    fn water_sprite_colour() {
        let atlas = Atlas::generate();
        // 整块 tile 的像素分布：合并后的 greedy quad 只用 4 个角的 UV，
        // 取样点落在 tile 的哪个位置决定了整片颜色。
        for sprite in [89u16, 9, 10, 5] {
            let cx = (sprite as u32) % GRID;
            let cy = (sprite as u32) / GRID;
            let mut samples = Vec::new();
            for (dx, dy) in [(0u32, 0u32), (15, 0), (0, 15), (15, 15), (7, 7)] {
                samples.push(atlas.pixel(cx * TILE_PX + dx, cy * TILE_PX + dy));
            }
            println!("sprite {sprite} corner/centre samples: {:?}", samples);
        }
        for (name, id) in [("water", 89u32), ("dirt", 10)] {
            let sprite = sprite_for_block(id);
            let centre = atlas.tile_center(sprite);
            let proc = block_color(id);
            println!(
                "{name}(state {id}) -> sprite {sprite}, atlas_centre {:?}, procedural {:?}",
                centre, proc
            );
        }
    }

    #[test]
    fn atlas_dimensions_and_missing_tile() {
        let atlas = Atlas::generate_procedural();
        // E124：图集扩到 64x64 tile（1024px）才能装下 1286 个方块。
        assert_eq!(atlas.width, ATLAS_PX);
        assert_eq!(atlas.height, ATLAS_PX);
        assert_eq!(atlas.width, 1024);
        assert_eq!(atlas.rgba.len() as u32, ATLAS_PX * ATLAS_PX * 4);
        // Sprite 0 is the magenta/black missing tile, fully opaque.
        let c = atlas.tile_center(0);
        assert!(c[0] >= 200 || c[0] == 0, "missing tile must be magenta/black");
        assert_eq!(c[3], 255);
        // Every tile must be opaque so the C3-2 fragment shader's alpha test
        // (discard when a < 0.5) does not drop real geometry.
        for s in 1..SPRITE_COUNT {
            assert_eq!(atlas.tile_center(s as u16)[3], 255);
        }
    }

    #[test]
    fn sprite_for_block_is_deterministic_and_in_range() {
        assert_eq!(sprite_for_block(0), MISSING_SPRITE);
        for b in 0..4000 {
            assert!(
                sprite_for_block(b) < SPRITE_COUNT as u16,
                "state {b} -> sprite out of atlas range"
            );
        }
        assert_eq!(sprite_for_block(12345), sprite_for_block(12345));
    }

    /// E124：`state → 方块 → tile` 展开必须让**同一方块的所有 state 共用一个
    /// tile**（水的 16 个 level 共用一个），不同方块不同图。
    /// 资产缺失（没有 `work/mc-assets/sprites_by_state.bin`）时跳过。
    #[test]
    fn one_block_all_states_share_one_tile() {
        if state_sprites().is_empty() {
            return;
        }
        let water: Vec<u16> = (89u32..=104).map(sprite_for_block).collect();
        assert!(
            water.iter().all(|&t| t == water[0] && t != 0),
            "water states must share one real tile: {water:?}"
        );
        assert_ne!(sprite_for_block(9), sprite_for_block(89), "dirt 与 water 不能同图");
        assert_ne!(sprite_for_block(89), sprite_for_block(105), "water 与 lava 不能同图");
    }

    #[test]
    fn sprite_packing_preserves_face_code() {
        // Face codes are 1..=6 (see mesher::Face::code); 3 bits above SPRITE_BITS.
        let packed = pack_sprite(2, 3);
        assert_eq!(packed & ((1 << SPRITE_BITS) - 1), 2);
        assert_eq!(packed >> SPRITE_BITS, 3);
        assert!(packed < 1 << 16, "sprite field is a u16 in Pomme");
        // The WGSL shader masks with 8191, dropping the face bits.
        let wgsl_sprite = packed & 8191;
        assert_eq!(wgsl_sprite, sprite_for_block(2) as u32);
    }

    #[test]
    fn known_block_tiles_have_expected_colors() {
        let atlas = Atlas::generate_procedural();
        // Tile centre (8,8) falls on an even 4x4 checker cell, so no lift.
        assert_eq!(atlas.tile_center(1)[0], 125); // stone
        assert_eq!(atlas.tile_center(2)[1], 166); // grass green dominant
        assert_eq!(atlas.tile_center(3)[0], 134); // dirt
        assert_ne!(atlas.tile_center(1), atlas.tile_center(2));
    }
    // ------------------------------------------------------------------
    // M5-1：真实贴图图集
    // ------------------------------------------------------------------

    #[test]
    fn the_real_atlas_loads_when_the_resource_pack_is_extracted() {
        let Some(dir) = assets_dir() else {
            // 资源包没解出来（干净 checkout）→ 走程序化路径，这也是合法状态。
            return;
        };
        let atlas = Atlas::load_real().expect("atlas_blocks.png must decode");
        assert_eq!(atlas.width, ATLAS_PX);
        assert_eq!(atlas.height, ATLAS_PX);
        assert_eq!(atlas.rgba.len() as u32, ATLAS_PX * ATLAS_PX * 4);
        // stone 是注册表 id 1，必须映射到一个不透明、且不是纯色的 tile
        // （纯色说明还在用程序化占位图）。
        let stone = sprite_for_block(1);
        assert!(stone > 0, "stone must map to a real tile");
        let tile = atlas.tile_center(stone);
        assert_eq!(tile[3], 255, "stone tile must be opaque: {tile:?}");
        let cx = (stone as u32 % GRID) * TILE_PX;
        let cy = (stone as u32 / GRID) * TILE_PX;
        let mut distinct = std::collections::HashSet::new();
        for py in 0..TILE_PX {
            for px in 0..TILE_PX {
                distinct.insert(atlas.pixel(cx + px, cy + py));
            }
        }
        assert!(
            distinct.len() > 2,
            "real textures have shading; got {} colours in the stone tile",
            distinct.len()
        );
        let _ = dir;
    }

    #[test]
    fn unmapped_blocks_still_get_a_procedural_tile() {
        // 超出映射表范围的 id（例如 4096）仍然落在 1..=255 内。
        let sprite = sprite_for_block(4096);
        assert!(sprite >= 1 && sprite < SPRITE_COUNT as u16, "{sprite}");
    }

}
