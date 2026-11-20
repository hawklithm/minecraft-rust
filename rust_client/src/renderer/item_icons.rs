//! Bounded, versioned static item GUI sprites from the local resource cache.
//! Dynamic/tinted/translucent items remain explicit missing sprites until their
//! actual model consumers exist. No item-id hue substitutes for a resource.
use serde::Deserialize;
use std::path::Path;
use std::sync::OnceLock;

pub const MAX_PIXEL_BYTES: usize = 32 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct IconRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub layer: u32,
}

#[derive(Deserialize)]
struct Entry {
    key: String,
    id: u32,
    status: String,
    layers: Vec<IconRect>,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    side: u32,
    pages: u32,
    format: String,
    item_keys_crc32c: u32,
    pixel_bytes: usize,
    pixels_crc32c: u32,
    missing: IconRect,
    items: Vec<Entry>,
}

pub struct ItemIcons {
    pub side: u32,
    pub layers: u32,
    pub pixels: Vec<u8>,
    missing: IconRect,
    items: Vec<Entry>,
}

impl ItemIcons {
    fn decode_for_keys(metadata: &[u8], pixels: Vec<u8>, keys: &[&str]) -> Result<Self, String> {
        if metadata.len() as u64 > MAX_MANIFEST_BYTES {
            return Err("item icon manifest exceeds bound".into());
        }
        let manifest: Manifest = serde_json::from_slice(metadata).map_err(|e| format!("item icon manifest: {e}"))?;
        let size = (manifest.side as usize).checked_mul(manifest.side as usize)
            .and_then(|n| n.checked_mul(manifest.pages as usize)).and_then(|n| n.checked_mul(4))
            .ok_or("item icon atlas size overflow")?;
        if !matches!(manifest.schema, 1 | 2) || manifest.format != "RGBA8" || !manifest.side.is_power_of_two()
            || manifest.side > 2048 || !(1..=8).contains(&manifest.pages)
            || size > MAX_PIXEL_BYTES || size != pixels.len() || size != manifest.pixel_bytes {
            return Err("item icon cache version/dimensions/length mismatch".into());
        }
        if component_core::hash_ops::crc32c(&pixels) != manifest.pixels_crc32c
            || component_core::hash_ops::crc32c(keys.join("\n").as_bytes()) != manifest.item_keys_crc32c
            || manifest.items.len() != keys.len() {
            return Err("item icon cache checksum/registry identity mismatch".into());
        }
        let valid_rect = |r: &IconRect| r.width > 0 && r.height > 0 && r.width <= 512 && r.height <= 512
            && r.x.checked_add(r.width).is_some_and(|x| x <= manifest.side)
            && r.y.checked_add(r.height).is_some_and(|y| y <= manifest.side) && r.layer < manifest.pages;
        if !valid_rect(&manifest.missing) { return Err("invalid missing item sprite".into()); }
        for (id, (entry, key)) in manifest.items.iter().zip(keys).enumerate() {
            if entry.id as usize != id || entry.key != *key || entry.layers.len() > 5
                || entry.layers.iter().any(|r| !valid_rect(r)) {
                return Err(format!("item icon mapping invalid at {id}"));
            }
            match entry.status.as_str() {
                "GENERATED_STATIC" if !entry.layers.is_empty() && id != 0 => {},
                "CUBOID_STATIC" if manifest.schema == 2 && entry.layers.len() == 1 && id != 0 => {},
                "EMPTY" if id == 0 && entry.layers.is_empty() => {},
                "UNSUPPORTED" if entry.layers.is_empty() && entry.reason.as_ref().is_some_and(|r| !r.is_empty()) => {},
                _ => return Err(format!("item icon status invalid at {id}")),
            }
        }
        Ok(Self { side: manifest.side, layers: manifest.pages, pixels, missing: manifest.missing, items: manifest.items })
    }

    pub fn load(dir: &Path) -> Result<Self, String> {
        use std::io::Read;
        let read = |path: &Path, limit: u64| -> Result<Vec<u8>, String> {
            let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut bytes = Vec::new(); file.take(limit + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            if bytes.len() as u64 > limit { return Err(format!("{} exceeds bound", path.display())); }
            Ok(bytes)
        };
        let metadata = read(&dir.join("item_icons.json"), MAX_MANIFEST_BYTES)?;
        let pixels = read(&dir.join("item_icons.rgba"), MAX_PIXEL_BYTES as u64)?;
        Self::decode_for_keys(&metadata, pixels, &component_core::prototypes::ITEM_KEYS)
    }

    pub fn missing() -> Self {
        let mut pixels = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16 { for x in 0..16 {
            pixels.extend_from_slice(if (x / 8 + y / 8) % 2 == 0 { &[248, 0, 248, 255] } else { &[0, 0, 0, 255] });
        }}
        Self { side: 16, layers: 1, pixels, missing: IconRect { x: 0, y: 0, width: 16, height: 16, layer: 0 }, items: Vec::new() }
    }

    pub fn icon(&self, item: u32) -> &[IconRect] {
        if item == 0 { return &[]; }
        match self.items.get(item as usize) {
            Some(entry) if matches!(entry.status.as_str(), "GENERATED_STATIC" | "CUBOID_STATIC") => &entry.layers,
            _ => std::slice::from_ref(&self.missing),
        }
    }

    pub fn supported_items(&self) -> usize { self.items.iter().filter(|e| matches!(e.status.as_str(), "GENERATED_STATIC" | "CUBOID_STATIC")).count() }
    /// Negative layers tag item draws; the vertex shader restores the array index.
    pub fn uv(&self, r: IconRect) -> ([f32; 3], [f32; 3]) {
        let side = self.side as f32; let layer = -(r.layer as f32) - 1.0;
        ([r.x as f32 / side, r.y as f32 / side, layer],
         [(r.x + r.width) as f32 / side, (r.y + r.height) as f32 / side, layer])
    }
}

static ICONS: OnceLock<ItemIcons> = OnceLock::new();
pub fn global() -> &'static ItemIcons {
    ICONS.get_or_init(|| {
        let dirs = if let Some(path) = std::env::var_os("MC_ASSETS") { vec![path.into()] }
            else { vec![std::path::PathBuf::from("work/mc-assets"), "../work/mc-assets".into()] };
        for dir in dirs {
            match ItemIcons::load(&dir) {
                Ok(icons) => { eprintln!("item icons: {} static items, {}x{}x{} RGBA ({} bytes)", icons.supported_items(), icons.side, icons.side, icons.layers, icons.pixels.len()); return icons; },
                Err(error) => eprintln!("item icons unavailable: {error}"),
            }
        }
        ItemIcons::missing()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (serde_json::Value, Vec<u8>) {
        let pixels = vec![255; 4 * 4 * 4];
        let rect = serde_json::json!({"x":0,"y":0,"width":2,"height":2,"layer":0});
        (serde_json::json!({"schema":1,"side":4,"pages":1,"format":"RGBA8",
            "item_keys_crc32c":component_core::hash_ops::crc32c(b"minecraft:air\nminecraft:paper"),
            "pixel_bytes":pixels.len(),"pixels_crc32c":component_core::hash_ops::crc32c(&pixels),
            "missing":rect,"items":[{"key":"minecraft:air","id":0,"status":"EMPTY","layers":[]},
                {"key":"minecraft:paper","id":1,"status":"GENERATED_STATIC","layers":[rect]}]}), pixels)
    }
    fn decode(value:&serde_json::Value,pixels:Vec<u8>)->Result<ItemIcons,String>{
        ItemIcons::decode_for_keys(&serde_json::to_vec(value).unwrap(),pixels,&["minecraft:air","minecraft:paper"])
    }
    #[test]
    fn cache_rejects_corruption_and_wrong_registry_before_exposing_sprites(){
        let(value,pixels)=fixture();let valid=decode(&value,pixels.clone()).unwrap();assert_eq!(valid.supported_items(),1);assert!(valid.icon(0).is_empty());assert_eq!(valid.uv(valid.icon(1)[0]).0,[0.0,0.0,-1.0]);
        let mut corrupt=pixels.clone();corrupt[0]=0;assert!(decode(&value,corrupt).err().unwrap().contains("checksum"));
        let mut wrong=value.clone();wrong["items"][1]["key"]="minecraft:stone".into();assert!(decode(&wrong,pixels.clone()).is_err());
        wrong=value.clone();wrong["items"][1]["id"]=0.into();assert!(decode(&wrong,pixels).is_err());
    }
    #[test]
    fn cache_rejects_out_of_page_rectangles_and_unmarked_models(){
        let(value,pixels)=fixture();
        for (field,n)in [("x",u32::MAX),("width",0),("layer",1)]{
            let mut bad=value.clone();bad["items"][1]["layers"][0][field]=n.into();assert!(decode(&bad,pixels.clone()).is_err());
        }
        let mut bad=value.clone();bad["items"][1]["status"]="UNSUPPORTED".into();assert!(decode(&bad,pixels.clone()).is_err());
        bad["items"][1]["layers"]=serde_json::json!([]);bad["items"][1]["reason"]="unimplemented dynamic model".into();let icons=decode(&bad,pixels).unwrap();assert_eq!(icons.supported_items(),0);assert_eq!(icons.icon(1),icons.icon(999));
    }
    #[test]
    fn cuboid_schema_requires_one_sprite_and_keeps_legacy_generated_caches(){
        let (mut value,pixels)=fixture();
        assert!(decode(&value,pixels.clone()).is_ok());
        value["items"][1]["status"]="CUBOID_STATIC".into();
        assert!(decode(&value,pixels.clone()).is_err());
        value["schema"]=2.into();
        value["items"][1]["layers"][0]["x"]=2.into();
        let icons=decode(&value,pixels.clone()).unwrap();
        assert_eq!(icons.supported_items(),1);assert_ne!(icons.icon(1),icons.icon(999));
        let rect=value["items"][1]["layers"][0].clone();
        value["items"][1]["layers"].as_array_mut().unwrap().push(rect);
        assert!(decode(&value,pixels).is_err());
    }
}
