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
//!  - `MapItemSavedData.scaled()` creates a fresh, grid-aligned map at the next scale.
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

/// The pinned table is immutable, so it is parsed once.
static PINNED: std::sync::OnceLock<MapColors> = std::sync::OnceLock::new();

impl MapColors {
    pub fn pinned() -> &'static MapColors {
        PINNED.get_or_init(MapColors::builtin)
    }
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

    pub(crate) fn index(x: i32, y: i32) -> Option<usize> {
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

    /// A scaled map is fresh, grid-aligned, and starts with empty pixels.
    pub fn scaled(&self) -> Self {
        let scale = self.scale.saturating_add(1).min(MAX_SCALE);
        let size = 128_i32 << scale;
        let center = |coordinate: i32| (coordinate + 64).div_euclid(size) * size + size / 2 - 64;
        let mut out = Self::new(&self.dimension, center(self.center_x), center(self.center_z), scale);
        out.tracking_position = self.tracking_position;
        out.unlimited_tracking = self.unlimited_tracking;
        out
    }

    /// `MapItemSavedData.locked`: a locked map keeps its pixels.
    pub fn lock(&mut self) {
        self.locked = true;
    }

    /// `MapItemSavedData.CODEC` field order: dimension, xCenter, zCenter,
    /// scale, colors, trackingPosition, unlimitedTracking, locked. Banners and
    /// frames are lists this server does not model and are not written.
    pub fn to_nbt(&self) -> crate::nbt::Compound {
        let mut out = crate::nbt::Compound::new();
        out.put_string("dimension", &self.dimension);
        out.put_int("xCenter", self.center_x);
        out.put_int("zCenter", self.center_z);
        out.put_byte("scale", self.scale as i8);
        out.put_byte_array(
            "colors", self.colors.iter().map(|c| *c as i8).collect());
        out.put_bool("trackingPosition", self.tracking_position);
        out.put_bool("unlimitedTracking", self.unlimited_tracking);
        out.put_bool("locked", self.locked);
        out
    }

    /// Inverse of `to_nbt`, with the native optional-field defaults:
    /// scale 0, trackingPosition true, unlimitedTracking false, locked false.
    pub fn from_nbt(root: &crate::nbt::Compound) -> Result<Self, String> {
        let Some(dimension) = root.get_string("dimension") else {
            return Err("map NBT has no dimension".into());
        };
        let colors = match root.get_byte_array("colors") {
            Some(colors) if colors.len() == (MAP_SIZE * MAP_SIZE) as usize => {
                colors.iter().map(|c| *c as u8).collect()
            }
            Some(_) => return Err(format!("map colour array has the wrong length")),
            None => return Err("map NBT has no colours".into()),
        };
        Ok(Self {
            dimension: dimension.to_string(),
            center_x: root.get_int_or("xCenter", 0),
            center_z: root.get_int_or("zCenter", 0),
            scale: root.get_byte("scale").unwrap_or(0) as u8,
            colors,
            tracking_position: root.get_bool("trackingPosition").unwrap_or(true),
            unlimited_tracking: root.get_bool("unlimitedTracking").unwrap_or(false),
            locked: root.get_bool("locked").unwrap_or(false),
        })
    }
}

/// Registry-backed player marker on a map (26.3 built-in registration order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapDecoration {
    pub kind: u32,
    pub x: i8,
    pub y: i8,
    pub rotation: u8,
}

impl MapData {
    pub fn player_decoration(&self, x: f64, z: f64, yaw: f32, game_time: i64) -> Option<MapDecoration> {
        if !self.tracking_position { return None; }
        let factor = (1u32 << self.scale) as f32;
        let dx = (x - f64::from(self.center_x)) as f32 / factor;
        let dz = (z - f64::from(self.center_z)) as f32 / factor;
        if !dx.is_finite() || !dz.is_finite() || !yaw.is_finite() { return None; }
        let kind = if (-63.0..=63.0).contains(&dx) && (-63.0..=63.0).contains(&dz) { 0 }
            else if dx.abs() < 320.0 && dz.abs() < 320.0 { 6 }
            else if self.unlimited_tracking { 7 } else { return None };
        let coordinate = |delta: f32| if delta <= -63.0 { -128 } else if delta >= 63.0 { 127 }
            else { (f64::from(delta * 2.0) + 0.5) as i8 };
        let rotation = if self.dimension == "minecraft:the_nether" {
            let s = (game_time / 10) as i32;
            ((s.wrapping_mul(s).wrapping_mul(34187121).wrapping_add(s.wrapping_mul(121)) >> 15) & 15) as u8
        } else {
            let adjusted = if yaw < 0.0 { f64::from(yaw) - 8.0 } else { f64::from(yaw) + 8.0 };
            (((adjusted * 16.0 / 360.0) as i32) & 15) as u8
        };
        Some(MapDecoration { kind, x: coordinate(dx), y: coordinate(dz), rotation })
    }
}

/// The world surface a map pixel samples, as seen through a heightmap query
/// and a block-at query.
pub struct MapSample<'a> {
    /// The dimension the sample reads from; `MapItem.update` returns
    /// immediately when it differs from the map's own dimension.
    pub dimension: &'a str,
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

/// `MapIndex`: the persisted last map id; `getNextMapId` is `last + 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapIndex {
    last_map_id: i32,
}

impl Default for MapIndex {
    fn default() -> Self { Self { last_map_id: -1 } }
}

impl MapIndex {
    /// `MapIndex()`: the native default is `-1`, so the first id is 0.
    pub fn new() -> Self { Self::default() }
    pub fn from_last(last_map_id: i32) -> Self { Self { last_map_id } }
    pub fn last_map_id(&self) -> i32 { self.last_map_id }

    /// `MapIndex.getNextMapId`.
    pub fn next_map_id(&mut self) -> u32 {
        self.last_map_id = self.last_map_id.wrapping_add(1);
        self.last_map_id.max(0) as u32
    }

    /// `MapIndex.CODEC`: the single optional `map` int field.
    pub fn to_nbt(&self) -> crate::nbt::Compound {
        let mut out = crate::nbt::Compound::new();
        out.put_int("map", self.last_map_id);
        out
    }

    /// Inverse of `to_nbt`; a missing field means the native default of -1.
    pub fn from_nbt(root: &crate::nbt::Compound) -> Result<Self, String> {
        Ok(Self::from_last(root.get_int_or("map", -1)))
    }
}

/// The server-wide map registry: a `MapIndex` plus one `MapData` per id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapRegistry {
    index: MapIndex,
    maps: BTreeMap<u32, MapData>,
}

impl MapRegistry {
    pub fn new() -> Self { Self::default() }
    pub fn last_map_id(&self) -> i32 { self.index.last_map_id() }

    /// Restore the persisted `MapIndex` after loading from disk.
    pub fn set_index(&mut self, index: MapIndex) { self.index = index; }

    pub fn get(&self, id: u32) -> Option<&MapData> { self.maps.get(&id) }
    pub fn get_mut(&mut self, id: u32) -> Option<&mut MapData> { self.maps.get_mut(&id) }
    pub fn len(&self) -> usize { self.maps.len() }
    pub fn is_empty(&self) -> bool { self.maps.is_empty() }

    /// Allocate a new id for independently persisted map data.
    pub fn insert_new(&mut self, data: MapData) -> u32 {
        let id = self.index.next_map_id();
        self.maps.insert(id, data);
        id
    }

    /// `ServerLevel.setMapData`.
    pub fn set(&mut self, id: u32, data: MapData) { self.maps.insert(id, data); }

    /// `MapItem.createNewSavedData`: allocate the next id, then store fresh data.
    pub fn create(
        &mut self,
        dimension: &str,
        center_x: i32,
        center_z: i32,
        scale: u8,
        tracking_position: bool,
        unlimited_tracking: bool,
    ) -> u32 {
        let id = self.index.next_map_id();
        let mut data = MapData::new(dimension, center_x, center_z, scale);
        data.tracking_position = tracking_position;
        data.unlimited_tracking = unlimited_tracking;
        self.maps.insert(id, data);
        id
    }

    /// `MapItem.update` for one player: refresh the pixels around them and
    /// return the dirty rectangle to push, or `None` when nothing changed.
    pub fn update_from_player(
        &mut self,
        id: u32,
        dimension: &str,
        player: (f64, f64, f64),
        colors: &MapColors,
        sample: &MapSample,
    ) -> Option<MapPatch> {
        // `MapItem.update` returns immediately in the wrong dimension.
        let Some(data) = self.maps.get_mut(&id) else { return None };
        if data.dimension != dimension { return None; }
        update_map_data(data, colors, sample, player)
    }
}

/// `MapItem.update` applied to one map's saved data. Separate from the
/// registry so a world-backed sample (which borrows the world) and the
/// registry (which must be mutated) never borrow the same data at once.
pub fn update_map_data(
    data: &mut MapData,
    colors: &MapColors,
    sample: &MapSample,
    player: (f64, f64, f64),
) -> Option<MapPatch> {
    if data.dimension != sample_dimension(sample) { return None; }
    let scale = 1i32 << data.scale;
    let center_x = data.center_x;
    let center_z = data.center_z;
    let player_img_x = ((player.0.floor() as i32 - center_x) / scale) + 64;
    let player_img_y = ((player.2.floor() as i32 - center_z) / scale) + 64;
    let mut radius = 128 / scale;
    if sample.has_ceiling { radius /= 2; }
    let mut min_x = MAP_SIZE;
    let mut min_y = MAP_SIZE;
    let mut max_x = -1;
    let mut max_y = -1;
    for img_x in (player_img_x - radius + 1)..(player_img_x + radius) {
        let mut previous_height = 0.0f64;
        for img_y in (player_img_y - radius - 1)..(player_img_y + radius) {
            if !(0..MAP_SIZE).contains(&img_x) || !(0..MAP_SIZE).contains(&img_y) { continue; }
            let distance_sqr = (img_x - player_img_x).pow(2) + (img_y - player_img_y).pow(2);
            if distance_sqr >= radius * radius { continue; }
            let dither_black = distance_sqr > (radius - 2) * (radius - 2);
            if dither_black && (img_x + img_y) & 1 == 0 { continue; }
            let block_min_x = ((center_x / scale) + img_x - 64) * scale;
            let block_min_z = ((center_z / scale) + img_y - 64) * scale;
            // Unavailable chunks cannot supply a map pixel. Never overwrite
            // saved pixels with a fabricated colour from another dimension.
            if (sample.surface_height)(block_min_x, block_min_z).is_none() { continue; }
            let (packed, height) = sample_pixel(
                sample, colors, data.scale, block_min_x, block_min_z, img_x, img_y,
                previous_height);
            previous_height = height;
            if data.update_color(img_x, img_y, packed) {
                min_x = min_x.min(img_x);
                min_y = min_y.min(img_y);
                max_x = max_x.max(img_x);
                max_y = max_y.max(img_y);
            }
        }
    }
    if max_x < 0 { return None; }
    Some(MapPatch {
        start_x: min_x as u8,
        start_y: min_y as u8,
        width: (max_x - min_x + 1) as u8,
        height: (max_y - min_y + 1) as u8,
        scale: data.scale,
        locked: data.locked,
    })
}

/// The dimension a `MapSample` samples, so the map's own dimension can be
/// checked without a second argument.
fn sample_dimension<'a>(sample: &'a MapSample<'a>) -> &'a str { sample.dimension }

impl MapRegistry {
    /// The colours of a patch, row-major, for `encode_map_item_data`.
    pub fn patch_colors(&self, id: u32, patch: &MapPatch) -> Vec<u8> {
        let Some(data) = self.maps.get(&id) else { return Vec::new() };
        let mut out = Vec::with_capacity(patch.width as usize * patch.height as usize);
        for row in 0..patch.height as i32 {
            for column in 0..patch.width as i32 {
                let x = patch.start_x as i32 + column;
                let y = patch.start_y as i32 + row;
                out.push(MapData::index(x, y).map(|i| data.colors[i]).unwrap_or(0));
            }
        }
        out
    }
}

/// The dirty rectangle `MapItem.update` produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapPatch {
    pub start_x: u8,
    pub start_y: u8,
    pub width: u8,
    pub height: u8,
    pub scale: u8,
    pub locked: bool,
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
    fn player_marker_follows_native_bounds_rotation_and_tracking() {
        let mut data = MapData::new("minecraft:overworld", 0, 0, 0);
        assert_eq!(data.player_decoration(2.0, -2.0, 90.0, 0),
            Some(MapDecoration { kind: 0, x: 4, y: -3, rotation: 4 }));
        assert_eq!(data.player_decoration(63.0, -63.0, 0.0, 0).unwrap().x, 127);
        assert_eq!(data.player_decoration(64.0, 0.0, 0.0, 0).unwrap().kind, 6);
        assert!(data.player_decoration(320.0, 0.0, 0.0, 0).is_none());
        data.unlimited_tracking = true;
        assert_eq!(data.player_decoration(320.0, 0.0, 0.0, 0).unwrap().kind, 7);
        data.tracking_position = false;
        assert!(data.player_decoration(0.0, 0.0, 0.0, 0).is_none());
        data.tracking_position = true; data.dimension = "minecraft:the_nether".into();
        assert_eq!(data.player_decoration(0.0, 0.0, 90.0, 10).unwrap().rotation, 3);
    }

    #[test]
    fn map_data_updates_and_scales() {
        let mut map = MapData::new("minecraft:overworld", 0, 0, 0);
        assert_eq!(map.colors.len(), 128 * 128);
        assert!(!map.update_color(0, 0, 0), "writing the existing colour is a no-op");
        assert!(map.update_color(0, 0, 42));
        assert!(!map.update_color(128, 0, 1), "out-of-range pixels are ignored");
        assert!(!map.update_color(0, -1, 1));
        let mut source = MapData::new("minecraft:the_nether", -65, 64, 1);
        source.update_color(0, 0, 44);
        let scaled = source.scaled();
        assert_eq!(scaled.scale, 2);
        assert_eq!((scaled.center_x, scaled.center_z), (-320, 192));
        assert!(scaled.colors.iter().all(|color| *color == 0));
        assert_eq!(scaled.dimension, source.dimension);
        // Scale is capped even when called directly on locked data.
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
            dimension: "minecraft:overworld",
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
            dimension: "minecraft:overworld",
            surface_height: &surface, block_at: &water_block, min_y: -64, has_ceiling: false,
        };
        let (packed, _) = sample_pixel(&water_sample, &colors, 0, 0, 0, 0, 0, 0.0);
        assert_eq!(packed >> 2, colors.palette_id("water").unwrap());
        assert_eq!(packed & 3, BRIGHTNESS_HIGH, "shallow water at (0,0) is HIGH");

        // The Nether dithers dirt and stone at height 100.
        let nether = MapSample {
            dimension: "minecraft:the_nether",
            surface_height: &surface, block_at: &block, min_y: 0, has_ceiling: true,
        };
        let (packed, height) = sample_pixel(&nether, &colors, 0, 0, 0, 0, 0, 0.0);
        assert!((height - 100.0).abs() < 1e-9);
        let dirt = colors.palette_id("dirt").unwrap();
        let stone = colors.palette_id("stone").unwrap();
        assert!(packed >> 2 == dirt || packed >> 2 == stone);
    }

    #[test]
    fn map_registry_allocates_ids_and_updates_pixels() {
        let mut registry = MapRegistry::new();
        assert_eq!(registry.last_map_id(), -1);
        // `MapIndex.getNextMapId` starts at 0 and increments.
        assert_eq!(registry.create("minecraft:overworld", 0, 0, 0, true, false), 0);
        assert_eq!(registry.create("minecraft:overworld", 32, -16, 0, true, false), 1);
        assert_eq!(registry.last_map_id(), 1);
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.get(0).unwrap().center_x, 0);
        assert!(registry.get(7).is_none());

        // `MapItem.update` refuses a map whose stored dimension differs.
        let mut wrong = MapData::new("minecraft:the_nether", 0, 0, 0);
        let colors = MapColors::pinned();
        let surface = |_x: i32, _z: i32| Some(64);
        let block = |_x: i32, y: i32, _z: i32| -> Option<&'static str> {
            Some(if y >= 64 { "air" } else { "grass_block" })
        };
        let sample = MapSample {
            dimension: "minecraft:overworld", surface_height: &surface,
            block_at: &block, min_y: -64, has_ceiling: false,
        };
        assert!(update_map_data(&mut wrong, colors, &sample, (0.5, 64.0, 0.5)).is_none(),
            "a map from another dimension is not updated");

        // A matching dimension updates the player's pixels and reports the
        // dirty rectangle; the registry entry is updated in place.
        let patch = {
            let data = registry.get_mut(0).unwrap();
            update_map_data(data, colors, &sample, (0.5, 64.0, 0.5))
                .expect("the map around the player updates")
        };
        assert!(patch.width > 0 && patch.height > 0);
        assert!(patch.start_x <= 64 && patch.start_y <= 64);
        // The patch colours are row-major samples of the updated map.
        let patch_colors = registry.patch_colors(0, &patch);
        assert_eq!(patch_colors.len(), patch.width as usize * patch.height as usize);
        assert!(patch_colors.iter().any(|color| *color != 0));

        // An unavailable surface leaves existing pixels untouched.
        let flat = MapSample {
            dimension: "minecraft:overworld",
            surface_height: &|_x, _z| None,
            block_at: &block, min_y: -64, has_ceiling: false,
        };
        let mut blank = MapData::new("minecraft:overworld", 0, 0, 0);
        blank.colors.fill(77);
        assert!(update_map_data(&mut blank, colors, &flat, (0.5, 64.0, 0.5)).is_none());
        assert!(blank.colors.iter().all(|color| *color == 77));
    }

    #[test]
    fn map_nbt_round_trips_with_the_native_defaults() {
        let mut data = MapData::new("minecraft:the_nether", -32, 48, 3);
        data.tracking_position = false;
        data.unlimited_tracking = true;
        data.lock();
        data.update_color(3, 5, 42);
        let root = data.to_nbt();
        // The native field names are preserved.
        assert_eq!(root.get_string("dimension"), Some("minecraft:the_nether"));
        assert_eq!(root.get_int("xCenter"), Some(-32));
        assert_eq!(root.get_int("zCenter"), Some(48));
        assert_eq!(root.get_byte("scale"), Some(3));
        assert_eq!(root.get_bool("trackingPosition"), Some(false));
        assert_eq!(root.get_bool("unlimitedTracking"), Some(true));
        assert_eq!(root.get_bool("locked"), Some(true));
        assert_eq!(root.get_byte_array("colors").map(|c| c.len()),
            Some((MAP_SIZE * MAP_SIZE) as usize));

        let restored = MapData::from_nbt(&root).expect("the map decodes");
        assert_eq!(restored, data);
        // Missing optional fields fall back to the native defaults.
        let mut partial = crate::nbt::Compound::new();
        partial.put_string("dimension", "minecraft:overworld");
        partial.put_int("xCenter", 0);
        partial.put_int("zCenter", 0);
        partial.put_byte_array(
            "colors", vec![0i8; (MAP_SIZE * MAP_SIZE) as usize]);
        let restored = MapData::from_nbt(&partial).expect("the map decodes");
        assert_eq!(restored.scale, 0);
        assert!(restored.tracking_position);
        assert!(!restored.unlimited_tracking);
        assert!(!restored.locked);
        // A truncated colour array is refused rather than mis-read.
        let mut bad = crate::nbt::Compound::new();
        bad.put_string("dimension", "minecraft:overworld");
        bad.put_byte_array("colors", vec![0i8; 4]);
        assert!(MapData::from_nbt(&bad).is_err());

        // The index round-trips and defaults to -1 when the field is absent.
        let index = MapIndex::from_last(7);
        let root = index.to_nbt();
        assert_eq!(root.get_int("map"), Some(7));
        assert_eq!(MapIndex::from_nbt(&root).unwrap().last_map_id(), 7);
        let empty = crate::nbt::Compound::new();
        assert_eq!(MapIndex::from_nbt(&empty).unwrap().last_map_id(), -1);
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
