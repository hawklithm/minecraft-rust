//! Deterministic R8 array pages for the verified provider glyph masks.
use super::font::Font;
use std::collections::HashMap;
use std::sync::OnceLock;

pub const PAGE_SIDE: u32 = 2048;
pub const MAX_PAGES: u32 = 16; // bounded to 64 MiB of CPU/GPU R8 pixels
// Normalized f32 interpolation can round an exact texel edge down by a few
// ULPs on a 2048 page. Match the top-left quad rule at those ties. This is
// less than one raster subpixel for the default font/UI scales.
pub const TEXEL_TIE_BIAS: f32 = 1.0 / 1024.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphRect {
    pub x: u32, pub y: u32, pub width: u32, pub height: u32, pub layer: u32,
}

pub struct FontAtlas {
    pub side: u32,
    pub layers: u32,
    pub pixels: Vec<u8>,
    glyphs: HashMap<char, GlyphRect>,
}

impl FontAtlas {
    pub fn build(font: &Font, side: u32, max_pages: u32) -> Result<Self, &'static str> {
        if !(4..=PAGE_SIDE).contains(&side) || !(1..=MAX_PAGES).contains(&max_pages) {
            return Err("font atlas dimensions exceed budget");
        }
        let page_bytes = (side * side) as usize;
        let mut atlas = Self { side, layers: 1, pixels: vec![0; page_bytes], glyphs: HashMap::new() };
        atlas.pixels[0] = 255; // opaque white reserved for all solid HUD quads
        let mut entries: Vec<_> = font.iter().collect();
        entries.sort_unstable_by_key(|(ch, _)| *ch);
        let (mut x, mut y, mut row_height, mut layer) = (2, 2, 0, 0);
        for (ch, glyph) in entries {
            let (w, h) = (glyph.width as u32, glyph.rows.len() as u32);
            if w == 0 || h == 0 || glyph.rows.iter().all(|row| *row == 0) { continue; }
            if w + 2 > side || h + 2 > side { return Err("glyph exceeds font atlas page"); }
            if x + w + 1 > side { x = 1; y += row_height + 1; row_height = 0; }
            if y + h + 1 > side {
                layer += 1;
                if layer >= max_pages { return Err("font atlas page budget exhausted"); }
                atlas.layers += 1;
                atlas.pixels.resize(page_bytes * atlas.layers as usize, 0);
                x = 1; y = 1; row_height = 0;
            }
            let rect = GlyphRect { x, y, width: w, height: h, layer };
            for (row, bits) in glyph.rows.iter().enumerate() {
                for col in 0..w {
                    // Cache convention is bit0=LEFT, exactly as the prior row mesh.
                    if bits & (1 << col) != 0 {
                        atlas.pixels[layer as usize * page_bytes + (y as usize + row) * side as usize + (x + col) as usize] = 255;
                    }
                }
            }
            atlas.glyphs.insert(ch, rect);
            x += w + 1; row_height = row_height.max(h);
        }
        Ok(atlas)
    }
    pub fn white() -> Self {
        Self { side: 1, layers: 1, pixels: vec![255], glyphs: HashMap::new() }
    }
    pub fn glyph(&self, ch: char) -> Option<GlyphRect> { self.glyphs.get(&ch).copied() }
    pub fn white_uv(&self) -> [f32; 3] { [0.5 / self.side as f32, 0.5 / self.side as f32, 0.0] }
    pub fn uv(&self, rect: GlyphRect) -> ([f32; 3], [f32; 3]) {
        let side = self.side as f32;
        ([rect.x as f32 / side, rect.y as f32 / side, rect.layer as f32],
         [(rect.x + rect.width) as f32 / side, (rect.y + rect.height) as f32 / side, rect.layer as f32])
    }
    /// Nearest sample used by the independent CPU mesh preview too.
    pub fn sample(&self, uv: [f32; 3]) -> u8 {
        let x = (uv[0] * self.side as f32 + TEXEL_TIE_BIAS).floor().clamp(0.0, (self.side-1) as f32) as usize;
        let y = (uv[1] * self.side as f32 + TEXEL_TIE_BIAS).floor().clamp(0.0, (self.side-1) as f32) as usize;
        let layer = uv[2].round().clamp(0.0, (self.layers-1) as f32) as usize;
        self.pixels[(layer * self.side as usize + y) * self.side as usize + x]
    }
}

static ATLAS: OnceLock<Option<FontAtlas>> = OnceLock::new();
pub fn global() -> Option<&'static FontAtlas> {
    ATLAS.get_or_init(|| {
        let font = super::font::global()?;
        match FontAtlas::build(font, PAGE_SIDE, MAX_PAGES) {
            Ok(atlas) => { eprintln!("font atlas: {} glyphs, {}x{}x{} R8 ({} bytes)", atlas.glyphs.len(), atlas.side, atlas.side, atlas.layers, atlas.pixels.len()); Some(atlas) }
            Err(error) => { eprintln!("font atlas unavailable: {error}; using row geometry"); None }
        }
    }).as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn font() -> Font {
        let mut raw = b"MCF1".to_vec(); raw.extend_from_slice(&2u32.to_le_bytes());
        for (ch, rows) in [('A', [1u32, 2]), ('B', [3u32, 1])] {
            raw.extend_from_slice(&(ch as u32).to_le_bytes());
            for value in [3.0f32, 1.0, 0.0] { raw.extend_from_slice(&value.to_le_bytes()); }
            raw.extend_from_slice(&[2,2]);
            for row in rows { raw.extend_from_slice(&row.to_le_bytes()); }
        }
        Font::decode(&raw).unwrap()
    }
    #[test]
    fn page_masks_preserve_left_bit_order_and_transparent_padding() {
        let font = font(); let a = FontAtlas::build(&font, 8, 2).unwrap();
        assert_eq!(a.pixels, FontAtlas::build(&font,8,2).unwrap().pixels);
        let r = a.glyph('A').unwrap();
        let at = |x,y| a.pixels[((r.layer * 8 + r.y + y) * 8 + r.x + x) as usize];
        assert_eq!([at(0,0),at(1,0),at(0,1),at(1,1)], [255,0,0,255]);
        assert_eq!(a.sample(a.white_uv()),255);
        assert_eq!(a.pixels[(r.y * 8 + r.x-1) as usize],0);
    }
    #[test]
    fn overflow_refuses_extra_pages_without_changing_font_measurement() {
        let font = font(); let width = font.width("AB");
        assert!(FontAtlas::build(&font,4,1).is_err());
        assert_eq!(font.width("AB"),width);
        assert!(FontAtlas::build(&font,PAGE_SIDE+1,1).is_err());
    }
}
