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

/// Map a block-state registry id to an atlas sprite id.
/// Sprite 0 is reserved for the missing tile, so real blocks occupy 1..=255.
pub fn sprite_for_block(block: u32) -> u16 {
    if block == 0 {
        return MISSING_SPRITE;
    }
    let slots = SPRITE_COUNT - 1; // 255
    (((block - 1) % slots) + 1) as u16
}

/// Pack the sprite id (low `SPRITE_BITS` bits) and a face code (top 3 bits)
/// exactly the way Pomme's `mesher.rs::packed_with_shade` does:
/// `sprite | face << SPRITE_BITS`. The WGSL vertex shader masks with 8191.
pub fn pack_sprite(block: u32, face_code: u32) -> u32 {
    (sprite_for_block(block) as u32) | (face_code << SPRITE_BITS)
}

impl Atlas {
    /// Generate the full atlas. Each tile gets its `block_color`, a darkened
    /// 1-pixel border (so quad edges are visible in C3-4 screenshots) and a
    /// faint 4×4 checker to make face orientation legible.
    pub fn generate() -> Self {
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

    #[test]
    fn atlas_dimensions_and_missing_tile() {
        let atlas = Atlas::generate();
        assert_eq!(atlas.width, 256);
        assert_eq!(atlas.height, 256);
        assert_eq!(atlas.rgba.len(), 256 * 256 * 4);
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
        assert_eq!(sprite_for_block(1), 1);
        assert_eq!(sprite_for_block(2), 2);
        assert_eq!(sprite_for_block(255), 255);
        // 1286+ states fold into the 255 slots, but deterministically.
        assert_eq!(sprite_for_block(256), 1);
        assert_eq!(sprite_for_block(1000), sprite_for_block(1000));
        for b in 0..2000 {
            assert!(sprite_for_block(b) < SPRITE_COUNT as u16);
        }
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
        let atlas = Atlas::generate();
        // Tile centre (8,8) falls on an even 4x4 checker cell, so no lift.
        assert_eq!(atlas.tile_center(1)[0], 125); // stone
        assert_eq!(atlas.tile_center(2)[1], 166); // grass green dominant
        assert_eq!(atlas.tile_center(3)[0], 134); // dirt
        assert_ne!(atlas.tile_center(1), atlas.tile_center(2));
    }
}
