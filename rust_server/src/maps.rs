//! Maps and map data (26.3): `MapItemSavedData`, `MapItem.update` colour
//! sampling and the `CartographyTableMenu` result rules, replicated from the
//! pinned `server-26.3.jar`.
//!
//! Evidence:
//!  - `MapItemSavedData`: 128×128 `colors`, `centerX`/`centerZ`, `scale` (0..4),
//!    `trackingPosition`, `unlimitedTracking`, `locked`, `dimension`.
//!  - `MapColor.getPackedId` = `(colorId << 2) | brightnessId` with
//!    `Brightness` LOW=0, NORMAL=1, HIGH=2, LOWEST=3.
//!  - `MapItem.update`: for each map pixel the column is sampled from
//!    `WORLD_SURFACE` downwards for the first block whose map colour is not
//!    NONE; water depth accumulates and `getCorrectStateForFluidBlock` swaps a
//!    fluid block for its legacy block. The most common colour wins. Water
//!    brightness uses `waterDepth*0.1 + ((x+z)&1)*0.2`; other blocks use
//!    `(height - previousHeight)*4/(scale+4) + (((x+z)&1) - 0.5)*0.4`.
//!  - `MapItemSavedData.scaled()` doubles the scale and halves the resolution.
//!  - `CartographyTableMenu.setupResultSlot`: paper extends an extendable map
//!    that is unlocked and below scale 4; a glass pane locks an unlocked map;
//!    a map clones the map into a count-2 result.

use std::collections::BTreeMap;

/// `MapItemSavedData.MAP_SIZE`.
pub const MAP_SIZE: i32 = 128;
/// `MapItemSavedData.MAX_SCALE`.
pub const MAX_SCALE: u8 = 4;
/// `MapColor.Brightness` ids.
pub const BRIGHTNESS_LOW: u8 = 0;
pub const BRIGHTNESS_NORMAL: u8 = 1;
pub const BRIGHTNESS_HIGH: u8 = 2;
pub const BRIGHTNESS_LOWEST: u8 = 3;

#[derive(serde::Deserialize)]
struct RawColors {
    palette_ids: BTreeMap<String, u8>,
    block_colors: BTreeMap<String, String>,
}

/// The pinned block → `MapColor` table and palette ids.
pub struct MapColors {
    palette_ids: BTreeMap<String, u8>,
    block_colors: BTreeMap<String, String>,
}

impl MapColors {
    pub fn builtin() -> Self {
        let raw: RawColors = serde_json::from_str(include_str!("../data/map_colors_26_3.json"))
            .expect("pinned map colour data must be valid JSON");
        Self { palette_ids: raw.palette_ids, block_colors: raw.block_colors }
    }

    /// `MapColor.id` for a palette entry name.
    pub fn palette_id(&self, name: &str) -> Option<u8> {
        self.palette_ids.get(name).copied()
    }

    /// `BlockState.getMapColor`: the palette entry for a block path, or
    /// `MapColor.NONE` (id 0) when the block declares no colour.
    pub fn block_color_id(&self, block: &str) -> u8 {
        let path = block.strip_prefix("minecraft:").unwrap_or(block);
        self.block_colors.get(path)
            .and_then(|name| self.palette_ids.get(name))
            .copied()
            .unwrap_or(0)
    }

    /// `MapColor.getPackedId(brightness)`.
    pub fn packed(color_id: u8, brightness: u8) -> u8 {
        (color_id << 2) | (brightness & 3)
    }
}

/// `MapItemSavedData`: the persisted map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapData {
    pub dimension: String,
    pub center_x: i32,
    pub center_z: i32,
    pub scale: u8,
    pub colors: Vec<u8>,
    pub tracking_position: bool,
    pub unlimited_tracking: bool,
    pub locked: bool,
}

impl MapData {
    pub fn new(dimension: &str, center_x: i32, center_z: i32, scale: u8) -> Self {
        Self {
            dimension: dimension.to_string(),
            center_x,
            center_z,
            scale: scale.min(MAX_SCALE),
            colors: vec![0; (MAP_SIZE * MAP_SIZE) as usize],
            tracking_position: true,
            unlimited_tracking: false,
            locked: false,
        }
    }

    fn index(x: i32, y: i32) -> Option<usize> {
        if !(0..MAP_SIZE).contains(&x) || !(0..MAP_SIZE).contains(&y) { return None; }
        Some((x + y * MAP_SIZE) as usize)
    }

    /// `MapItemSavedData.updateColor`: returns whether the pixel changed.
    pub fn update_color(&mut self, x: i32, y: i32, color: u8) -> bool {
        let Some(index) = Self::index(x, y) else { return false };
        if self.colors[index] == color { return false; }
        self.colors[index] = color;
        true
    }

    /// `MapItemSavedData.scaled()`: the next scale with half the resolution.
    /// Each new pixel takes the most common of its 2×2 source pixels.
    pub fn scaled(&self) -> Self {
        let mut out = Self {
            scale: (self.scale + 1).min(MAX_SCALE),
            colors: vec![0; (MAP_SIZE * MAP_SIZE) as usize],
            ..self.clone()
        };
        for y in 0..MAP_SIZE {
            for x in 0..MAP_SIZE {
                let mut counts: BTreeMap<u8, u32> = BTreeMap::new();
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = x * 2 + dx;
                    let sy = y * 2 + dy;
                    if let Some(index) = Self::index(sx, sy) {
                        *counts.entry(self.colors[index]).or_default() += 1;
                    }
                }
                // `Multisets.copyHighestCountFirst` then `getFirst`: highest
                // count wins, ties keep the smallest packed id.
                let best = counts.iter()
                    .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                    .map(|(color, _)| *color)
                    .unwrap_or(0);
                if let Some(index) = Self::index(x, y) { out.colors[index] = best; }
            }
        }
        out
    }

    /// `MapItemSavedData.locked`: a locked map keeps its pixels.
    pub fn lock(&mut self) {
        self.locked = true;
    }
}

/// The world surface a map pixel samples, as seen through a heightmap query
/// and a block-at query.
pub struct MapSample<'a> {
    /// `chunk.getHeight(WORLD_SURFACE, x, z)`.
    pub surface_height: &'a dyn Fn(i32, i32) -> Option<i32>,
    /// The block path at a position.
    pub block_at: &'a dyn Fn(i32, i32, i32) -> Option<&'static str>,
    pub min_y: i32,
    /// `DimensionType.hasCeiling()` (the Nether).
    pub has_ceiling: bool,
}

/// `MapItem.update`'s per-pixel colour selection. Returns the packed colour.
pub fn sample_pixel(
    sample: &MapSample,
    colors: &MapColors,
    scale: u8,
    block_min_x: i32,
    block_min_z: i32,
    img_x: i32,
    img_y: i32,
    previous_height: f64,
) -> (u8, f64) {
    let scale = i32::from(1u8 << scale);
    if sample.has_ceiling {
        // The Nether renders a fixed dirt/stone dither at height 100.
        let noise = block_min_x.wrapping_add(block_min_z.wrapping_mul(231871));
        let mixed = noise.wrapping_mul(noise).wrapping_mul(31287121)
            .wrapping_add(noise.wrapping_mul(11)) >> 20;
        let color = if mixed & 1 == 0 { colors.block_color_id("dirt") } else { colors.block_color_id("stone") };
        let height = 100.0;
        let diff = ((height - previous_height) * 4.0) / f64::from(scale + 4)
            + ((((img_x + img_y) & 1) as f64) - 0.5) * 0.4;
        let brightness = if diff > 0.6 { BRIGHTNESS_HIGH }
            else if diff < -0.6 { BRIGHTNESS_LOW } else { BRIGHTNESS_NORMAL };
        return (MapColors::packed(color, brightness), height);
    }
    let mut counts: BTreeMap<u8, u32> = BTreeMap::new();
    let mut height_sum = 0.0f64;
    let mut water_depth_total = 0i32;
    for dx in 0..scale {
        for dz in 0..scale {
            let x = block_min_x + dx;
            let z = block_min_z + dz;
            let Some(mut column_y) = (sample.surface_height)(x, z).map(|h| h + 1) else {
                continue;
            };
            let mut color;
            if column_y > sample.min_y {
                loop {
                    column_y -= 1;
                    let Some(name) = (sample.block_at)(x, column_y, z) else { break };
                    color = colors.block_color_id(name);
                    if color != 0 || column_y <= sample.min_y { break; }
                }
                color = (sample.block_at)(x, column_y, z)
                    .map(|name| colors.block_color_id(name)).unwrap_or(0);
                // `getCorrectStateForFluidBlock`: a fluid block that is not
                // sturdy on top is drawn as its legacy block (still water).
                if let Some(name) = (sample.block_at)(x, column_y, z) {
                    if is_fluid(name) {
                        let mut solid_y = column_y - 1;
                        let mut depth = 0;
                        loop {
                            let Some(below) = (sample.block_at)(x, solid_y, z) else { break };
                            depth += 1;
                            if !is_fluid(below) || solid_y <= sample.min_y { break; }
                            solid_y -= 1;
                        }
                        water_depth_total += depth;
                    }
                }
            } else {
                color = colors.block_color_id("bedrock");
            }
            height_sum += f64::from(column_y) / f64::from(scale * scale);
            *counts.entry(color).or_default() += 1;
        }
    }
    let average_height = height_sum;
    // `Multisets.copyHighestCountFirst(...).getFirst()`.
    let color = counts.iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .map(|(color, _)| *color)
        .unwrap_or(0);
    let water_id = colors.palette_id("water").unwrap_or(12);
    let brightness = if color == water_id {
        let depth = water_depth_total / (scale * scale);
        let diff = f64::from(depth) * 0.1 + f64::from((img_x + img_y) & 1) * 0.2;
        if diff < 0.5 { BRIGHTNESS_HIGH } else if diff > 0.9 { BRIGHTNESS_LOW } else { BRIGHTNESS_NORMAL }
    } else {
        let diff = ((average_height - previous_height) * 4.0) / f64::from(scale + 4)
            + ((((img_x + img_y) & 1) as f64) - 0.5) * 0.4;
        if diff > 0.6 { BRIGHTNESS_HIGH }
        else if diff < -0.6 { BRIGHTNESS_LOW } else { BRIGHTNESS_NORMAL }
    };
    (MapColors::packed(color, brightness), average_height)
}

fn is_fluid(name: &str) -> bool {
    let path = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(path, "water" | "lava" | "flowing_water" | "flowing_lava")
}

/// `CartographyTableMenu.setupResultSlot` outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CartographyResult {
    /// Paper on an unlocked extendable map below scale 4: `MAP_POST_PROCESSING
    /// = SCALE`, result count 1.
    Scale,
    /// Glass pane on an unlocked map: `MAP_POST_PROCESSING = LOCK`, count 1.
    Lock,
    /// A map on a map: a clone with count 2.
    Clone,
    /// Nothing matches.
    None,
}

/// `MapPostProcessing` ids (`LOCK(0)`, `SCALE(1)`).
pub const MAP_POST_PROCESSING_LOCK: u32 = 0;
pub const MAP_POST_PROCESSING_SCALE: u32 = 1;

/// `CartographyTableMenu.setupResultSlot` for one map/additional pair.
pub fn cartography_result(
    map_is_extendable: bool,
    map_scale: u8,
    map_locked: bool,
    additional: &str,
) -> CartographyResult {
    let additional = additional.strip_prefix("minecraft:").unwrap_or(additional);
    if additional == "paper" && map_is_extendable && !map_locked && map_scale < MAX_SCALE {
        return CartographyResult::Scale;
    }
    if additional == "glass_pane" && !map_locked {
        return CartographyResult::Lock;
    }
    if additional == "map" {
        return CartographyResult::Clone;
    }
    CartographyResult::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_map_colors_resolve_the_palette() {
        let colors = MapColors::builtin();
        assert_eq!(colors.palette_id("none"), Some(0));
        assert_eq!(colors.palette_id("water"), Some(12));
        assert_eq!(colors.palette_id("grass"), Some(1));
        assert_eq!(colors.block_color_id("stone"), colors.palette_id("stone").unwrap());
        assert_eq!(colors.block_color_id("minecraft:water"),
            colors.palette_id("water").unwrap());
        assert_eq!(colors.block_color_id("granite"), colors.palette_id("dirt").unwrap(),
            "granite declares DIRT in the pinned table");
        assert_eq!(colors.block_color_id("not_a_block"), 0, "unknown blocks are NONE");
        // `getPackedId`: colour id in the high bits, brightness in the low two.
        assert_eq!(MapColors::packed(12, BRIGHTNESS_NORMAL), (12 << 2) | 1);
        assert_eq!(MapColors::packed(1, BRIGHTNESS_HIGH), (1 << 2) | 2);
        assert_eq!(MapColors::packed(31, BRIGHTNESS_LOWEST), (31 << 2) | 3);
    }

    #[test]
    fn map_data_updates_and_scales() {
        let mut map = MapData::new("minecraft:overworld", 0, 0, 0);
        assert_eq!(map.colors.len(), 128 * 128);
        assert!(!map.update_color(0, 0, 0), "writing the existing colour is a no-op");
        assert!(map.update_color(0, 0, 42));
        assert!(!map.update_color(128, 0, 1), "out-of-range pixels are ignored");
        assert!(!map.update_color(0, -1, 1));
        // Scaling doubles the scale and halves the resolution.
        let mut source = MapData::new("minecraft:overworld", 0, 0, 1);
        for x in 0..2 { for y in 0..2 { source.update_color(x, y, 40); } }
        source.update_color(0, 0, 44);
        let scaled = source.scaled();
        assert_eq!(scaled.scale, 2);
        assert_eq!(scaled.center_x, source.center_x);
        assert_eq!(scaled.colors[0], 40, "3 of 4 source pixels agree");
        // A 2-2 tie keeps the smallest packed id (`copyHighestCountFirst`).
        let mut tie = MapData::new("minecraft:overworld", 0, 0, 0);
        tie.update_color(0, 0, 44);
        tie.update_color(1, 0, 44);
        tie.update_color(0, 1, 40);
        tie.update_color(1, 1, 40);
        assert_eq!(tie.scaled().colors[0], 40);
        // A locked map stays locked and scale is capped.
        let mut locked = MapData::new("minecraft:overworld", 0, 0, 9);
        assert_eq!(locked.scale, MAX_SCALE, "scale is clamped to 4");
        locked.lock();
        assert!(locked.locked);
        assert_eq!(locked.scaled().scale, MAX_SCALE);
    }

    #[test]
    fn sampling_uses_surface_height_and_water_brightness() {
        let colors = MapColors::builtin();
        // A flat grass world at y=63 with the surface heightmap at 64.
        let surface = |_x: i32, _z: i32| Some(64);
        let block = |_x: i32, y: i32, _z: i32| -> Option<&'static str> {
            Some(if y >= 64 { "air" } else { "grass_block" })
        };
        let sample = MapSample {
            surface_height: &surface, block_at: &block, min_y: -64, has_ceiling: false,
        };
        let (packed, height) = sample_pixel(&sample, &colors, 0, 0, 0, 0, 0, 0.0);
        let grass = colors.palette_id("grass").unwrap();
        assert_eq!(packed >> 2, grass, "the surface block decides the colour");
        assert!((height - 63.0).abs() < 1e-9, "the column lands on the first solid block");
        // `previousAverageAreaHeight` starts at 0 for each column, so the first
        // pixel of a column is always dithered HIGH against the flat surface.
        assert_eq!(packed & 3, BRIGHTNESS_HIGH, "the first column pixel dithers high");
        let (packed, _) = sample_pixel(&sample, &colors, 0, 0, 0, 0, 0, height);
        assert_eq!(packed & 3, BRIGHTNESS_NORMAL,
            "a following pixel at the same height is not dithered");

        // Water brightens with depth.
        let water_block = |_x: i32, y: i32, _z: i32| -> Option<&'static str> {
            Some(if y >= 62 { "water" } else { "stone" })
        };
        let water_sample = MapSample {
            surface_height: &surface, block_at: &water_block, min_y: -64, has_ceiling: false,
        };
        let (packed, _) = sample_pixel(&water_sample, &colors, 0, 0, 0, 0, 0, 0.0);
        assert_eq!(packed >> 2, colors.palette_id("water").unwrap());
        assert_eq!(packed & 3, BRIGHTNESS_HIGH, "shallow water at (0,0) is HIGH");

        // The Nether dithers dirt and stone at height 100.
        let nether = MapSample {
            surface_height: &surface, block_at: &block, min_y: 0, has_ceiling: true,
        };
        let (packed, height) = sample_pixel(&nether, &colors, 0, 0, 0, 0, 0, 0.0);
        assert!((height - 100.0).abs() < 1e-9);
        let dirt = colors.palette_id("dirt").unwrap();
        let stone = colors.palette_id("stone").unwrap();
        assert!(packed >> 2 == dirt || packed >> 2 == stone);
    }

    #[test]
    fn cartography_result_rules_match_the_menu() {
        assert_eq!(cartography_result(true, 0, false, "paper"), CartographyResult::Scale);
        assert_eq!(cartography_result(true, 3, false, "paper"), CartographyResult::Scale);
        assert_eq!(cartography_result(true, 4, false, "paper"), CartographyResult::None,
            "scale 4 is the cap");
        assert_eq!(cartography_result(false, 0, false, "paper"), CartographyResult::None,
            "only extendable maps scale");
        assert_eq!(cartography_result(true, 0, true, "paper"), CartographyResult::None,
            "a locked map cannot scale");
        assert_eq!(cartography_result(true, 0, false, "glass_pane"), CartographyResult::Lock);
        assert_eq!(cartography_result(true, 0, true, "glass_pane"), CartographyResult::None);
        assert_eq!(cartography_result(true, 4, true, "map"), CartographyResult::Clone,
            "cloning works even for locked, max-scale maps");
        assert_eq!(cartography_result(true, 0, false, "dirt"), CartographyResult::None);
        assert_eq!(MAP_POST_PROCESSING_LOCK, 0);
        assert_eq!(MAP_POST_PROCESSING_SCALE, 1);
    }
}
