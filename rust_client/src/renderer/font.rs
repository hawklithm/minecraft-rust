//! Shared, bounded glyph cache compiled from the same-version font providers.
//! Original resources are loaded locally, never embedded in the executable.
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug)]
pub struct Glyph {
    pub advance: f32,
    pub pixel_scale: f32,
    pub top: f32,
    pub width: u8,
    pub rows: Vec<u32>,
}

pub struct Font {
    glyphs: HashMap<char, Glyph>,
}

fn take<const N: usize>(raw: &[u8], pos: &mut usize) -> Result<[u8; N], &'static str> {
    let end = pos.checked_add(N).ok_or("font offset overflow")?;
    let bytes = raw.get(*pos..end).ok_or("truncated font cache")?;
    *pos = end;
    bytes.try_into().map_err(|_| "truncated font field")
}

impl Font {
    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        if raw.len() > 32 * 1024 * 1024 || raw.get(..4) != Some(b"MCF1") {
            return Err("invalid font cache header/size");
        }
        let mut pos = 4;
        let count = u32::from_le_bytes(take(raw, &mut pos)?) as usize;
        if count > 200_000 || count > raw.len().saturating_sub(pos) / 18 {
            return Err("invalid glyph count");
        }
        let mut glyphs = HashMap::with_capacity(count);
        for _ in 0..count {
            let ch = char::from_u32(u32::from_le_bytes(take(raw, &mut pos)?))
                .ok_or("invalid Unicode scalar")?;
            let advance = f32::from_le_bytes(take(raw, &mut pos)?);
            let pixel_scale = f32::from_le_bytes(take(raw, &mut pos)?);
            let top = f32::from_le_bytes(take(raw, &mut pos)?);
            let width = take::<1>(raw, &mut pos)?[0];
            let height = take::<1>(raw, &mut pos)?[0];
            if !advance.is_finite() || !(0.0..=64.0).contains(&advance)
                || !pixel_scale.is_finite() || !(0.01..=4.0).contains(&pixel_scale)
                || !top.is_finite() || top.abs() > 32.0 || width > 32 || height > 32 {
                return Err("invalid glyph metrics");
            }
            let mask = ((1u64 << width) - 1) as u32;
            let mut rows = Vec::with_capacity(height as usize);
            for _ in 0..height {
                let row = u32::from_le_bytes(take(raw, &mut pos)?);
                if row & !mask != 0 { return Err("glyph pixels exceed declared width"); }
                rows.push(row);
            }
            if glyphs.insert(ch, Glyph { advance, pixel_scale, top, width, rows }).is_some() {
                return Err("duplicate glyph");
            }
        }
        if pos != raw.len() { return Err("trailing font cache bytes"); }
        Ok(Self { glyphs })
    }

    pub fn glyph(&self, ch: char) -> Option<&Glyph> { self.glyphs.get(&ch) }
    pub fn iter(&self) -> impl Iterator<Item=(char, &Glyph)> {
        self.glyphs.iter().map(|(ch, glyph)| (*ch, glyph))
    }

    /// Measure Unicode scalars using the SAME advances as the HUD renderer.
    pub fn width(&self, text: &str) -> f32 {
        let (mut line, mut longest) = (0.0f32, 0.0f32);
        for ch in text.chars() {
            if ch == '\n' { longest = longest.max(line); line = 0.0; }
            else if ch != '\r' { line += self.glyph(ch).map_or(6.0, |g| g.advance); }
        }
        longest.max(line)
    }
}

static FONT: OnceLock<Option<Font>> = OnceLock::new();

pub fn global() -> Option<&'static Font> {
    FONT.get_or_init(|| {
        let path = super::atlas::assets_dir()?.join("font_cache.bin");
        let loaded = std::fs::metadata(&path).ok().filter(|m| m.len() <= 32 * 1024 * 1024)
            .and_then(|_| std::fs::read(&path).ok()).and_then(|raw| Font::decode(&raw).ok());
        if let Some(font) = loaded.as_ref() {
            eprintln!("font cache: {} glyphs from {}", font.glyphs.len(), path.display());
        } else {
            eprintln!("font cache unavailable/invalid at {}; run work/gen_font_cache.py --fetch", path.display());
        }
        loaded
    }).as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<u8> {
        let mut raw = b"MCF1".to_vec();
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&('你' as u32).to_le_bytes());
        for f in [9.0f32, 0.5, 0.0] { raw.extend_from_slice(&f.to_le_bytes()); }
        raw.extend_from_slice(&[16, 1]);
        raw.extend_from_slice(&0x8001u32.to_le_bytes());
        raw
    }
    #[test]
    fn cache_is_bounded_and_rejects_all_truncated_prefixes() {
        let raw = fixture();
        for n in 0..raw.len() { assert!(Font::decode(&raw[..n]).is_err(), "prefix {n}"); }
        let mut extra = raw.clone(); extra.push(0);
        assert!(Font::decode(&extra).is_err());
        let mut invalid = raw.clone(); invalid[8..12].copy_from_slice(&0xd800u32.to_le_bytes());
        assert!(Font::decode(&invalid).is_err());
        let mut invalid = raw.clone(); invalid[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(Font::decode(&invalid).is_err());
        assert!(Font::decode(b"MCF1\xff\xff\xff\xff").is_err());
    }
    #[test]
    fn measurement_counts_glyph_advances_and_lines_instead_of_utf8_bytes() {
        let font = Font::decode(&fixture()).unwrap();
        assert_eq!(font.width("你你"), 18.0);
        assert_eq!(font.width("你\n你你"), 18.0);
        assert_eq!(font.width("你\r你"), 18.0);
    }
    #[test]
    #[ignore = "requires generated local 26.3 font_cache.bin; explicitly run for font acceptance"]
    fn official_local_font_reference_has_distinct_case_and_chinese() {
        let font = global().expect("generate the official local font cache first");
        assert_eq!(font.glyphs.len(), 114_432);
        assert_eq!(font.glyph('你').unwrap().advance, 9.0);
        assert_eq!(font.glyph('好').unwrap().advance, 9.0);
        assert_eq!(font.glyph(' ').unwrap().advance, 4.0);
        assert_eq!(font.glyph('a').unwrap().rows.iter().map(|r| r.count_ones()).sum::<u32>(), 14);
        assert_eq!(font.glyph('A').unwrap().rows.iter().map(|r| r.count_ones()).sum::<u32>(), 18);
        assert_eq!(font.width("你好 abc ABC"), 62.0);
    }
}
