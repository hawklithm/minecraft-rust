//! Bounded GUI sprites and verified per-layer runtime tint recipes.
//! Unsupported model consumers remain explicit missing sprites.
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
    #[serde(default)]
    tints: Vec<Option<Tint>>,
    #[serde(default)]
    variants: Vec<Variant>,
    #[serde(default)]
    animation: Option<Animation>,
}

#[derive(Deserialize)]
struct Animation {
    frames: Vec<AnimationFrame>,
}

#[derive(Deserialize)]
struct AnimationFrame {
    duration: u32,
    layers: Vec<IconRect>,
}

/// Native `minecraft:local_time` case values, e.g. `["12-24","12-25","12-26"]`.
///
/// Kept as a three-state value so an explicit `null` is a malformed manifest
/// rather than an accidental fallback branch: the generator emits the key only
/// for a case variant and omits it only for the fallback.
#[derive(Default)]
enum LocalDateIn {
    #[default]
    Absent,
    Dates(Vec<String>),
}

impl<'de> Deserialize<'de> for LocalDateIn {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = LocalDateIn;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("an omitted local-time case list or an array of MM-dd strings")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut sequence: A) -> Result<LocalDateIn, A::Error> {
                let mut dates = Vec::new();
                while let Some(date) = sequence.next_element::<String>()? {
                    dates.push(date);
                }
                Ok(LocalDateIn::Dates(dates))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<LocalDateIn, E> {
                Err(E::custom("local-time case list must not be null"))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<LocalDateIn, E> {
                Err(E::custom("local-time case list must not be null"))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Deserialize)]
struct Variant {
    #[serde(default)]
    has_component: Option<u32>,
    #[serde(default)]
    broken: Option<bool>,
    #[serde(default)]
    trim_material: Option<String>,
    #[serde(default)]
    local_date_in: LocalDateIn,
    layers: Vec<IconRect>,
    #[serde(default)]
    tints: Vec<Option<Tint>>,
}

impl Variant {
    fn local_dates(&self) -> Option<&[String]> {
        match &self.local_date_in {
            LocalDateIn::Dates(dates) => Some(dates),
            LocalDateIn::Absent => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Tint {
    #[serde(rename = "potion")]
    Potion { default: u32 },
    #[serde(rename = "dye")]
    Dye { default: u32 },
    #[serde(rename = "firework")]
    Firework { default: u32 },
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
    gui_sprites: std::collections::BTreeMap<String, IconRect>,
}

#[derive(Deserialize)]
struct GuiManifest {
    schema: u32,
    side: u32,
    pages: u32,
    format: String,
    pixel_bytes: usize,
    pixels_crc32c: u32,
    sprites: std::collections::BTreeMap<String, IconRect>,
}

/// A strict `MM-dd` value as produced by the native `minecraft:local_time`
/// selector.  Only two-digit, zero-padded Gregorian month and day are accepted
/// because the native cache contract is the exact `MM-dd` pattern; anything else
/// is a malformed manifest rather than a date the selector could have produced.
pub fn valid_local_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 5 || bytes[2] != b'-' {
        return false;
    }
    let digits = |part: &[u8]| part.iter().all(u8::is_ascii_digit);
    if !digits(&bytes[..2]) || !digits(&bytes[3..]) {
        return false;
    }
    let month = (bytes[0] - b'0') as u32 * 10 + (bytes[1] - b'0') as u32;
    let day = (bytes[3] - b'0') as u32 * 10 + (bytes[4] - b'0') as u32;
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

/// Non-empty, duplicate-free, all-valid `MM-dd` case list with no mix of
/// case and fallback sentinels.  Bounded so a corrupt manifest cannot force a
/// large allocation-scanned predicate list.
pub fn valid_local_dates(dates: &[String]) -> bool {
    if dates.is_empty() || dates.len() > 16 {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    dates.iter().all(|date| valid_local_date(date) && seen.insert(date.as_str()))
}

/// Does a native `when` case list select this local `MM-dd` value?
///
/// The native selector formats `new Date()` and compares the resulting string
/// with `List.contains` / `String.equals`; there is no ordering, range or
/// locale-aware comparison, so this is exact string membership.
pub fn local_date_matches(dates: &[String], today: &str) -> bool {
    dates.iter().any(|date| date == today)
}

/// The system-local `MM-dd` string, i.e. exactly what the native selector
/// formats.  `chrono::Local` reads the OS local calendar (Windows
/// `GetLocalTime`, Unix `localtime_r`), which is the cross-platform equivalent
/// of ICU's default-zone `Calendar`; UTC is deliberately not used because the
/// native selector is a *local calendar* day, not a UTC instant.
pub fn system_local_mmdd() -> Option<String> {
    use chrono::Datelike;
    let now = chrono::Local::now();
    let (month, day) = (now.month(), now.day());
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(format!("{month:02}-{day:02}"))
}

/// Native `LocalTime.get` refreshes at most once per `UPDATE_INTERVAL_MS`
/// (1000 ms, read from the static initialiser).  Mirroring that interval keeps
/// the per-frame cost to a refcounted read while staying inside the one-second
/// staleness the native renderer already accepts.
const LOCAL_DATE_REFRESH_MS: u64 = 1000;

/// `Arc<str>` so the per-frame lookup is a refcount bump rather than a new
/// allocation for every drawn slot.
fn cached_local_mmdd() -> Option<std::sync::Arc<str>> {
    static CACHE: OnceLock<std::sync::Mutex<(u64, Option<std::sync::Arc<str>>)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new((0, None)));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
    if guard.1.is_none() || now.saturating_sub(guard.0) >= LOCAL_DATE_REFRESH_MS {
        *guard = (now, system_local_mmdd().map(std::sync::Arc::from));
    }
    guard.1.clone()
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
        if !matches!(manifest.schema, 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10) || manifest.format != "RGBA8" || !manifest.side.is_power_of_two()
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
            let valid_recipe = |layers: &[IconRect], tints: &[Option<Tint>]| {
                !layers.is_empty() && layers.len() <= 5 && layers.iter().all(&valid_rect)
                    && tints.len() == layers.len() && tints.iter().any(Option::is_some)
            };
            if entry.id as usize != id || entry.key != *key || entry.layers.len() > 5
                || entry.layers.iter().any(|r| !valid_rect(r)) || entry.tints.len() > 5
                || (entry.status != "GENERATED_TINTED" && !entry.tints.is_empty())
                || (!matches!(entry.status.as_str(), "GENERATED_DYED_CONDITIONAL" | "GENERATED_BROKEN_CONDITIONAL" | "GENERATED_TRIM_SELECT" | "GENERATED_LOCAL_DATE_SELECT") && !entry.variants.is_empty())
                || (entry.status != "CUBOID_ANIMATED" && entry.animation.is_some()) {
                return Err(format!("item icon mapping invalid at {id}"));
            }
            match entry.status.as_str() {
                "GENERATED_STATIC" if !entry.layers.is_empty() && id != 0 => {},
                "CUBOID_STATIC" if manifest.schema >= 2 && entry.layers.len() == 1 && id != 0 => {},
                "GENERATED_TINTED" if manifest.schema >= 3 && id != 0 && valid_recipe(&entry.layers, &entry.tints) => {},
                "GENERATED_DYED_CONDITIONAL" if manifest.schema >= 4 && id != 0 && entry.layers.is_empty()
                    && entry.variants.len() == 2 && entry.variants[0].has_component == Some(47)
                    && entry.variants[0].broken.is_none() && entry.variants[1].has_component.is_none() && entry.variants[1].broken.is_none()
                    && valid_recipe(&entry.variants[0].layers, &entry.variants[0].tints)
                    && !entry.variants[1].layers.is_empty() && entry.variants[1].layers.len() <= 5
                    && entry.variants[1].layers.iter().all(&valid_rect) && entry.variants[1].tints.is_empty() => {},
                "GENERATED_BROKEN_CONDITIONAL" if manifest.schema >= 4 && id != 0 && entry.layers.is_empty()
                    && entry.variants.len() == 2 && entry.variants[0].broken == Some(true)
                    && entry.variants[0].has_component.is_none() && entry.variants[1].broken.is_none()
                    && entry.variants[1].has_component.is_none() && entry.variants.iter().all(|v|
                        !v.layers.is_empty() && v.layers.len() <= 5 && v.layers.iter().all(&valid_rect) && v.tints.is_empty()) => {},
                "GENERATED_TRIM_SELECT" if manifest.schema >= 5 && id != 0 && entry.layers.is_empty()
                    && (2..=33).contains(&entry.variants.len())
                    && entry.variants.iter().all(|v| v.has_component.is_none() && v.broken.is_none()
                        && !v.layers.is_empty() && v.layers.len() <= 5 && v.layers.iter().all(&valid_rect)
                        && (v.tints.is_empty() || valid_recipe(&v.layers, &v.tints)))
                    && entry.variants.last().is_some_and(|v| v.trim_material.is_none())
                    && entry.variants[..entry.variants.len() - 1].iter().all(|v| v.trim_material.as_deref().is_some_and(|m| m.starts_with("minecraft:")))
                    && { let mut materials = std::collections::BTreeSet::new(); entry.variants[..entry.variants.len() - 1].iter().all(|v| materials.insert(v.trim_material.as_deref().unwrap())) } => {},
                "CUBOID_ANIMATED" if manifest.schema >= 6 && id != 0 && entry.layers.is_empty()
                    && entry.animation.as_ref().is_some_and(|animation| {
                        (2..=256).contains(&animation.frames.len())
                            && animation.frames.iter().all(|frame| frame.duration > 0 && frame.duration <= 12000
                                && frame.layers.len() == 1 && frame.layers.iter().all(&valid_rect))
                            && animation.frames.iter().map(|frame| frame.duration as u64).sum::<u64>() <= 12000
                    }) => {},
                "CUBOID_POT_CONDITIONAL" if manifest.schema >= 7 && id != 0 && entry.layers.len() == 1 => {},
                "CUBOID_BLOCK_STATE_ABSENT_CONDITIONAL" if manifest.schema >= 8 && id != 0 && entry.layers.len() == 1 => {},
                "GENERATED_BUNDLE_EMPTY_CONDITIONAL" if manifest.schema >= 9 && id != 0 && entry.layers.len() == 1 => {},
                "GENERATED_LOCAL_DATE_SELECT" if manifest.schema >= 10 && id != 0 && entry.layers.is_empty()
                    && entry.variants.len() == 2
                    // Variant 0 is the native `when` case list, variant 1 the fallback.
                    && entry.variants[0].local_dates().is_some_and(valid_local_dates)
                    && entry.variants[1].local_dates().is_none()
                    && entry.variants.iter().all(|v| v.has_component.is_none() && v.broken.is_none()
                        && v.trim_material.is_none() && v.layers.len() == 1 && v.layers.iter().all(&valid_rect)
                        && v.tints.is_empty()) => {},
                "EMPTY" if id == 0 && entry.layers.is_empty() => {},
                "UNSUPPORTED" if entry.layers.is_empty() && entry.reason.as_ref().is_some_and(|r| !r.is_empty()) => {},
                _ => return Err(format!("item icon status invalid at {id}")),
            }
        }
        Ok(Self { side: manifest.side, layers: manifest.pages, pixels, missing: manifest.missing, items: manifest.items,
            gui_sprites: Default::default() })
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
        let mut icons = Self::decode_for_keys(&metadata, pixels, &component_core::prototypes::ITEM_KEYS)?;
        let gui_metadata = dir.join("gui_sprites.json");
        let gui_pixels = dir.join("gui_sprites.rgba");
        if gui_metadata.exists() || gui_pixels.exists() {
            icons.append_gui_atlas(&read(&gui_metadata, 1024 * 1024)?,
                read(&gui_pixels, MAX_PIXEL_BYTES as u64)?)?;
        }
        Ok(icons)
    }

    /// Share the existing RGBA texture array without changing any item layers.
    /// GUI resources have their own manifest and never become inventory items.
    fn append_gui_atlas(&mut self, metadata: &[u8], pixels: Vec<u8>) -> Result<(), String> {
        if metadata.len() > 1024 * 1024 || !self.gui_sprites.is_empty() {
            return Err("invalid or repeated GUI atlas manifest".into());
        }
        let manifest: GuiManifest = serde_json::from_slice(metadata)
            .map_err(|e| format!("GUI atlas manifest: {e}"))?;
        let size = (manifest.side as usize).checked_mul(manifest.side as usize)
            .and_then(|n| n.checked_mul(4)).ok_or("GUI atlas size overflow")?;
        if manifest.schema != 1 || manifest.format != "RGBA8" || manifest.side != self.side
            || manifest.pages != 1 || self.layers >= 8
            || size != pixels.len() || size != manifest.pixel_bytes
            || self.pixels.len().checked_add(size).is_none_or(|n| n > MAX_PIXEL_BYTES)
            || component_core::hash_ops::crc32c(&pixels) != manifest.pixels_crc32c
            || manifest.sprites.is_empty() || manifest.sprites.len() > 256
        {
            return Err("GUI atlas header or checksum invalid".into());
        }
        let mut sprites = manifest.sprites;
        for (key, rect) in &mut sprites {
            if key.is_empty() || key.len() > 160 || !key.bytes().all(|b| b.is_ascii_lowercase()
                || b.is_ascii_digit() || matches!(b, b'/' | b'_' | b'-'))
                || rect.layer != 0 || rect.width == 0 || rect.height == 0
                || rect.x.checked_add(rect.width).is_none_or(|n| n > self.side)
                || rect.y.checked_add(rect.height).is_none_or(|n| n > self.side)
            {
                return Err("GUI sprite outside atlas or invalid resource key".into());
            }
            rect.layer = self.layers;
        }
        self.pixels.extend_from_slice(&pixels);
        self.layers += 1;
        self.gui_sprites = sprites;
        Ok(())
    }

    pub fn gui_sprite(&self, key: &str) -> Option<IconRect> {
        self.gui_sprites.get(key).copied()
    }

    pub fn missing() -> Self {
        let mut pixels = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16 { for x in 0..16 {
            pixels.extend_from_slice(if (x / 8 + y / 8) % 2 == 0 { &[248, 0, 248, 255] } else { &[0, 0, 0, 255] });
        }}
        Self { side: 16, layers: 1, pixels, missing: IconRect { x: 0, y: 0, width: 16, height: 16, layer: 0 }, items: Vec::new(),
            gui_sprites: Default::default() }
    }

    pub fn icon(&self, item: u32) -> &[IconRect] {
        self.icon_at_tick(item, 0)
    }

    pub fn icon_at_tick(&self, item: u32, tick: u64) -> &[IconRect] {
        if item == 0 { return &[]; }
        match self.items.get(item as usize) {
            Some(entry) if matches!(entry.status.as_str(), "GENERATED_STATIC" | "CUBOID_STATIC") => &entry.layers,
            Some(entry) if entry.status == "CUBOID_ANIMATED" => {
                let animation = entry.animation.as_ref().expect("validated animated recipe");
                let cycle: u64 = animation.frames.iter().map(|frame| frame.duration as u64).sum();
                let mut remaining = tick % cycle;
                for frame in &animation.frames {
                    if remaining < frame.duration as u64 { return &frame.layers; }
                    remaining -= frame.duration as u64;
                }
                unreachable!("validated animated recipe cycle selection")
            }
            _ => std::slice::from_ref(&self.missing),
        }
    }

    /// Resolve current components once per layer, without per-frame allocation.
    pub fn stack_icon(&self, stack: &crate::inventory::Stack) -> (&[IconRect], [u32; 5]) {
        self.stack_icon_in_context_at_tick(stack, None, 0)
    }

    /// Dynamic trim holder ids have no process-global meaning; resolve them
    /// through the registry snapshot that decoded the current inventory.
    pub fn stack_icon_in_context(&self, stack: &crate::inventory::Stack, registry: Option<&component_core::registry_context::RegistryContext>) -> (&[IconRect], [u32; 5]) {
        self.stack_icon_in_context_at_tick(stack, registry, 0)
    }

    pub fn stack_icon_in_context_at_tick(&self, stack: &crate::inventory::Stack, registry: Option<&component_core::registry_context::RegistryContext>, tick: u64) -> (&[IconRect], [u32; 5]) {
        let mut colors = [0xffff_ffff; 5];
        let apply_tints = |tints: &[Option<Tint>], colors: &mut [u32; 5]| {
            for (index, source) in tints.iter().enumerate() {
                if let Some(source) = source {
                    let color = match source {
                        Tint::Potion { default } => super::item_tints::potion_color(stack, *default),
                        Tint::Dye { default } => Some(super::item_tints::dye_color(stack, *default)),
                        Tint::Firework { default } => Some(super::item_tints::firework_color(stack, *default)),
                    };
                    let Some(color) = color else { return false; };
                    colors[index] = color;
                }
            }
            true
        };
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "GENERATED_TINTED") {
            if !apply_tints(&entry.tints, &mut colors) {
                return (std::slice::from_ref(&self.missing), [0xffff_ffff; 5]);
            }
            return (&entry.layers, colors);
        }
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "CUBOID_POT_CONDITIONAL") {
            return if stack.effective_component(76).is_none() { (&entry.layers, colors) } else { (std::slice::from_ref(&self.missing), colors) };
        }
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "CUBOID_BLOCK_STATE_ABSENT_CONDITIONAL") {
            return if stack.effective_component(78).is_none() { (&entry.layers, colors) } else { (std::slice::from_ref(&self.missing), colors) };
        }
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "GENERATED_BUNDLE_EMPTY_CONDITIONAL") {
            // BundleContents.EMPTY is supplied by the immutable item prototype.
            // Any wire-patch change can carry a selected item that requires the
            // native open-bundle composite renderer, so it fails closed.
            return if stack.patch.added_value(52).is_none() && !stack.patch.removed.contains(&52) {
                (&entry.layers, colors)
            } else {
                (std::slice::from_ref(&self.missing), colors)
            };
        }
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "GENERATED_DYED_CONDITIONAL") {
            let variant = if stack.effective_component(47).is_some() { &entry.variants[0] } else { &entry.variants[1] };
            if !apply_tints(&variant.tints, &mut colors) {
                return (std::slice::from_ref(&self.missing), [0xffff_ffff; 5]);
            }
            return (&variant.layers, colors);
        }
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "GENERATED_LOCAL_DATE_SELECT") {
            // Native `LocalTime` selects on the system local month-day.  A fail
            // closed path is required when the OS calendar is unavailable: the
            // two cached branches would otherwise be chosen arbitrarily.
            let Some(today) = cached_local_mmdd() else {
                return (std::slice::from_ref(&self.missing), colors);
            };
            let case = entry.variants[0].local_dates().expect("validated local-date case");
            let variant = if local_date_matches(case, &today) { &entry.variants[0] } else { &entry.variants[1] };
            return (&variant.layers, colors);
        }
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "GENERATED_BROKEN_CONDITIONAL") {
            let variant = if stack.next_damage_will_break() { &entry.variants[0] } else { &entry.variants[1] };
            return (&variant.layers, colors);
        }
        if let Some(entry) = self.items.get(stack.item as usize).filter(|entry| entry.status == "GENERATED_TRIM_SELECT") {
            let material = match stack.effective_component(58) {
                None => None,
                Some(component_core::Value::ArmorTrim(trim)) => registry
                    .and_then(|registry| registry.name_by_registry("minecraft:trim_material", trim.material)),
                Some(_) => return (std::slice::from_ref(&self.missing), [0xffff_ffff; 5]),
            };
            if stack.effective_component(58).is_some() && material.is_none() {
                return (std::slice::from_ref(&self.missing), [0xffff_ffff; 5]);
            }
            let variant = entry.variants.iter().find(|variant| variant.trim_material.as_deref() == material)
                .or_else(|| entry.variants.last()).expect("validated trim variants");
            if !apply_tints(&variant.tints, &mut colors) {
                return (std::slice::from_ref(&self.missing), [0xffff_ffff; 5]);
            }
            return (&variant.layers, colors);
        }
        (self.icon_at_tick(stack.item, tick), colors)
    }

    pub fn supported_items(&self) -> usize { self.items.iter().filter(|e| matches!(e.status.as_str(), "GENERATED_STATIC" | "CUBOID_STATIC" | "CUBOID_POT_CONDITIONAL" | "CUBOID_BLOCK_STATE_ABSENT_CONDITIONAL" | "GENERATED_BUNDLE_EMPTY_CONDITIONAL" | "CUBOID_ANIMATED" | "GENERATED_TINTED" | "GENERATED_DYED_CONDITIONAL" | "GENERATED_BROKEN_CONDITIONAL" | "GENERATED_TRIM_SELECT" | "GENERATED_LOCAL_DATE_SELECT")).count() }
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
                Ok(icons) => { eprintln!("item icons: {} supported items, {}x{}x{} RGBA ({} bytes)", icons.supported_items(), icons.side, icons.side, icons.layers, icons.pixels.len()); return icons; },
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
    fn gui_fixture() -> (serde_json::Value, Vec<u8>) {
        let pixels = vec![19; 4 * 4 * 4];
        (serde_json::json!({"schema":1,"side":4,"pages":1,"format":"RGBA8",
            "pixel_bytes":pixels.len(),"pixels_crc32c":component_core::hash_ops::crc32c(&pixels),
            "sprites":{"container/furnace":{"x":1,"y":1,"width":2,"height":2,"layer":0}}}), pixels)
    }
    #[test]
    fn gui_atlas_preserves_item_pixels_and_uses_separate_rgba_layer() {
        let (metadata, original) = fixture();
        let mut icons = decode(&metadata, original.clone()).unwrap();
        let old_item = icons.icon(1).to_vec();
        let (gui, pixels) = gui_fixture();
        icons.append_gui_atlas(&serde_json::to_vec(&gui).unwrap(), pixels.clone()).unwrap();
        assert_eq!(icons.layers, 2);
        assert_eq!(&icons.pixels[..original.len()], original.as_slice());
        assert_eq!(&icons.pixels[original.len()..], pixels.as_slice());
        assert_eq!(icons.icon(1), old_item.as_slice());
        let rect = icons.gui_sprite("container/furnace").unwrap();
        assert_eq!(rect.layer, 1);
        assert_eq!(icons.uv(rect), ([0.25,0.25,-2.0], [0.75,0.75,-2.0]));
        assert!(icons.gui_sprite("container/unknown").is_none());
        assert!(icons.append_gui_atlas(&serde_json::to_vec(&gui).unwrap(), pixels).is_err());
    }
    #[test]
    fn corrupt_or_out_of_bounds_gui_atlas_never_mutates_items() {
        for mode in 0..4 {
            let (metadata, original) = fixture();
            let mut icons = decode(&metadata, original.clone()).unwrap();
            let (mut gui, mut pixels) = gui_fixture();
            match mode {
                0 => pixels[0] ^= 1,
                1 => gui["sprites"]["container/furnace"]["x"] = u32::MAX.into(),
                2 => gui["side"] = 8.into(),
                _ => gui["sprites"]["container/furnace"]["layer"] = 1.into(),
            }
            assert!(icons.append_gui_atlas(&serde_json::to_vec(&gui).unwrap(), pixels).is_err());
            assert_eq!(icons.pixels, original);
            assert_eq!(icons.layers, 1);
            assert!(icons.gui_sprite("container/furnace").is_none());
        }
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

    #[test]
    fn animated_cuboid_frames_follow_the_native_tick_cycle(){
        let (mut value,pixels)=fixture();
        value["schema"]=6.into();
        value["items"][1]["status"]="CUBOID_ANIMATED".into();
        value["items"][1]["layers"]=serde_json::json!([]);
        value["items"][1]["animation"]=serde_json::json!({"frames":[
            {"duration":2,"layers":[{"x":0,"y":0,"width":2,"height":2,"layer":0}]},
            {"duration":3,"layers":[{"x":2,"y":0,"width":2,"height":2,"layer":0}]}
        ]});
        let icons=decode(&value,pixels).unwrap();
        assert_eq!(icons.supported_items(),1);
        assert_eq!(icons.icon_at_tick(1,0)[0].x,0);
        assert_eq!(icons.icon_at_tick(1,1)[0].x,0);
        assert_eq!(icons.icon_at_tick(1,2)[0].x,2);
        assert_eq!(icons.icon_at_tick(1,4)[0].x,2);
        assert_eq!(icons.icon_at_tick(1,5)[0].x,0);
    }

    #[test]
    fn decorated_pot_empty_recipe_refuses_any_effective_pot_decorations() {
        let (mut value,pixels)=fixture(); value["schema"]=7.into();
        value["items"][1]["status"]="CUBOID_POT_CONDITIONAL".into();
        value["items"][1]["layers"]=serde_json::json!([{"x":2,"y":2,"width":2,"height":2,"layer":0}]);
        let icons=decode(&value,pixels.clone()).unwrap(); let mut stack=crate::inventory::Stack::of(1,1);
        assert_eq!(icons.icon(1)[0].x,0, "id-only lookup must not assume absent decorations");
        assert_eq!(icons.stack_icon(&stack).0[0].x,2);
        std::sync::Arc::make_mut(&mut stack.patch).set(76,component_core::Value::Unit);
        assert_eq!(icons.stack_icon(&stack).0[0],icons.icon(999)[0]);
        let mut bad=value; bad["schema"]=6.into(); assert!(decode(&bad,pixels).is_err());
    }

    #[test]
    fn block_state_fallback_recipe_requires_an_absent_effective_component() {
        let (mut value,pixels)=fixture(); value["schema"]=8.into();
        value["items"][1]["status"]="CUBOID_BLOCK_STATE_ABSENT_CONDITIONAL".into();
        value["items"][1]["layers"]=serde_json::json!([{"x":2,"y":2,"width":2,"height":2,"layer":0}]);
        let icons=decode(&value,pixels.clone()).unwrap(); let mut stack=crate::inventory::Stack::of(1,1);
        assert_eq!(icons.icon(1)[0].x,0, "id-only lookup must not guess block state");
        assert_eq!(icons.stack_icon(&stack).0[0].x,2);
        std::sync::Arc::make_mut(&mut stack.patch).set(78,component_core::Value::Unit);
        assert_eq!(icons.stack_icon(&stack).0[0],icons.icon(999)[0]);
        let mut bad=value; bad["schema"]=7.into(); assert!(decode(&bad,pixels).is_err());
    }

    #[test]
    fn bundle_default_recipe_only_accepts_the_unmodified_empty_prototype() {
        let (mut value,pixels)=fixture(); value["schema"]=9.into();
        value["items"][1]["status"]="GENERATED_BUNDLE_EMPTY_CONDITIONAL".into();
        value["items"][1]["layers"]=serde_json::json!([{"x":2,"y":2,"width":2,"height":2,"layer":0}]);
        let icons=decode(&value,pixels.clone()).unwrap(); let mut stack=crate::inventory::Stack::of(1,1);
        assert_eq!(icons.icon(1)[0].x,0, "id-only lookup must not assume the closed bundle branch");
        assert_eq!(icons.stack_icon(&stack).0[0].x,2);
        std::sync::Arc::make_mut(&mut stack.patch).set(52,component_core::Value::Unit);
        assert_eq!(icons.stack_icon(&stack).0[0],icons.icon(999)[0]);
        std::sync::Arc::make_mut(&mut stack.patch).remove(52);
        assert_eq!(icons.stack_icon(&stack).0[0],icons.icon(999)[0]);
        let mut bad=value; bad["schema"]=8.into(); assert!(decode(&bad,pixels).is_err());
    }

    #[test]
    fn local_date_predicate_is_exact_string_membership_of_mm_dd() {
        // The native selector compares the formatted `MM-dd` string with the
        // declared case values; there is no range or ordering semantics.
        let christmas: Vec<String> = ["12-24", "12-25", "12-26"].iter().map(|d| d.to_string()).collect();
        assert!(local_date_matches(&christmas, "12-24"));
        assert!(local_date_matches(&christmas, "12-25"));
        assert!(local_date_matches(&christmas, "12-26"));
        assert!(!local_date_matches(&christmas, "12-23"));
        assert!(!local_date_matches(&christmas, "12-27"));
        assert!(!local_date_matches(&christmas, "12-4"), "unpadded day must not match");
        assert!(!local_date_matches(&christmas, "24-12"), "month and day are not interchangeable");
        assert!(!local_date_matches(&christmas, ""), "empty value must not match");
        assert!(!local_date_matches(&[], "12-24"));
        // A one-day window is legal native input and must not widen.
        let single: Vec<String> = vec!["01-01".to_string()];
        assert!(local_date_matches(&single, "01-01"));
        assert!(!local_date_matches(&single, "01-02"));
    }

    #[test]
    fn local_date_values_reject_malformed_or_impossible_calendar_text() {
        assert!(valid_local_date("12-24"));
        assert!(valid_local_date("01-01"));
        assert!(valid_local_date("12-31"));
        for bad in ["", "1-1", "12-4", "012-24", "12-244", "12/24", "13-01", "00-10", "12-00", "12-32",
                    "ab-cd", "12-2a", " 12-24", "12-24 ", "-12-24", "12--24"] {
            assert!(!valid_local_date(bad), "must reject {bad:?}");
        }
        let ok: Vec<String> = ["12-24", "12-25", "12-26"].iter().map(|d| d.to_string()).collect();
        assert!(valid_local_dates(&ok));
        assert!(!valid_local_dates(&[]), "an empty case list selects nothing");
        assert!(!valid_local_dates(&["12-24".to_string(), "12-24".to_string()]), "duplicates are malformed");
        assert!(!valid_local_dates(&["12-24".to_string(), "13-01".to_string()]));
        let too_many: Vec<String> = (1..=17).map(|n| format!("01-{n:02}")).collect();
        assert!(!valid_local_dates(&too_many), "case lists stay bounded");
    }

    #[test]
    fn local_date_select_recipe_requires_case_and_fallback_and_fails_closed() {
        let (mut value, pixels) = fixture();
        value["schema"] = 10.into();
        let christmas = serde_json::json!({"x":2,"y":2,"width":2,"height":2,"layer":0});
        let normal = serde_json::json!({"x":0,"y":2,"width":2,"height":2,"layer":0});
        value["items"][1]["status"] = "GENERATED_LOCAL_DATE_SELECT".into();
        value["items"][1]["layers"] = serde_json::json!([]);
        value["items"][1]["variants"] = serde_json::json!([
            {"local_date_in":["12-24","12-25","12-26"],"layers":[christmas],"tints":[]},
            {"layers":[normal],"tints":[]}
        ]);
        let icons = decode(&value, pixels.clone()).unwrap();
        assert_eq!(icons.supported_items(), 1);
        // An id-only lookup cannot know today's local date, so it stays missing.
        assert_eq!(icons.icon(1)[0].x, 0, "id-only lookup must not guess the local date");
        // Runtime selection only ever yields one of the two cached branches.
        let stack = crate::inventory::Stack::of(1, 1);
        let chosen = icons.stack_icon(&stack).0[0].x;
        let today = system_local_mmdd().expect("local calendar available");
        let expected = if ["12-24", "12-25", "12-26"].contains(&today.as_str()) { 2 } else { 0 };
        assert_eq!(chosen, expected, "selection must follow the system local MM-dd ({today})");

        // Schema 9 cannot express this recipe.
        let mut old = value.clone(); old["schema"] = 9.into();
        assert!(decode(&old, pixels.clone()).is_err());
        // Malformed local-date variants must be rejected, never silently fall back.
        for broken in [
            serde_json::json!([{"local_date_in":[],"layers":[christmas],"tints":[]},{"layers":[normal],"tints":[]}]),
            serde_json::json!([{"local_date_in":["12-24"],"layers":[christmas],"tints":[]},{"local_date_in":null,"layers":[normal],"tints":[]}]),
            serde_json::json!([{"local_date_in":["12-24","12-24"],"layers":[christmas],"tints":[]},{"layers":[normal],"tints":[]}]),
            serde_json::json!([{"local_date_in":["12-24"],"layers":[christmas],"tints":[]}]),
            serde_json::json!([{"layers":[christmas],"tints":[]},{"layers":[normal],"tints":[]}]),
            serde_json::json!([
                {"local_date_in":["12-24"],"has_component":47,"layers":[christmas],"tints":[]},
                {"layers":[normal],"tints":[]}]),
            serde_json::json!([
                {"local_date_in":["12-24"],"trim_material":"minecraft:iron","layers":[christmas],"tints":[]},
                {"layers":[normal],"tints":[]}]),
            serde_json::json!([
                {"local_date_in":["12-24"],"layers":[christmas],"tints":[]},
                {"broken":true,"layers":[normal],"tints":[]}]),
            serde_json::json!([
                {"local_date_in":["12-24"],"layers":[],"tints":[]},
                {"layers":[normal],"tints":[]}]),
        ] {
            let mut bad = value.clone();
            bad["items"][1]["variants"] = broken.clone();
            assert!(decode(&bad, pixels.clone()).is_err(), "must reject {broken}");
        }
        // A non-local-date status may not smuggle this variant shape.
        let mut wrong = value; wrong["items"][1]["status"] = "GENERATED_TRIM_SELECT".into();
        assert!(decode(&wrong, pixels).is_err());
    }

    #[test]
    fn runtime_tint_schema_preserves_layers_and_rejects_incomplete_recipes() {
        let(mut value,pixels)=fixture();value["schema"]=3.into();
        let rect=serde_json::json!({"x":2,"y":2,"width":2,"height":2,"layer":0});
        value["items"][1]["layers"]=serde_json::json!([rect,rect]);
        value["items"][1]["status"]="GENERATED_TINTED".into();
        value["items"][1]["tints"]=serde_json::json!([{"type":"potion","default":0xff123456_u32},null]);
        let icons=decode(&value,pixels.clone()).unwrap();
        let mut stack=crate::inventory::Stack::of(1,1);let(sprites,colors)=icons.stack_icon(&stack);
        assert_eq!(sprites.len(),2);assert_eq!(&colors[..2],&[0xff123456,0xffffffff]);
        std::sync::Arc::make_mut(&mut stack.patch).set(53,component_core::Value::Potion(component_core::PotionContents{potion:None,color:Some(0x0100ff00),effects:Vec::new(),name:None}));
        assert_eq!(&icons.stack_icon(&stack).1[..2],&[0xff00ff00,0xffffffff]);
        std::sync::Arc::make_mut(&mut stack.patch).remove(53);assert_eq!(icons.stack_icon(&stack).1[0],0xff123456);
        value["items"][1]["tints"]=serde_json::json!([{"type":"dye","default":0xff112233_u32},{"type":"firework","default":0xff445566_u32}]);
        let icons=decode(&value,pixels.clone()).unwrap();let mut stack=crate::inventory::Stack::of(1,1);
        assert_eq!(&icons.stack_icon(&stack).1[..2],&[0xff112233,0xff445566]);
        std::sync::Arc::make_mut(&mut stack.patch).set(47,component_core::Value::Color(0x00123456));
        std::sync::Arc::make_mut(&mut stack.patch).set(70,component_core::Value::Firework(component_core::FireworkExplosion{shape:0,colors:vec![0xff0000,0x0000ff],fade_colors:Vec::new(),trail:false,twinkle:false}));
        assert_eq!(&icons.stack_icon(&stack).1[..2],&[0xff123456,0xff7f007f]);
        assert_eq!(icons.icon(1),icons.icon(999),"id-only access must not draw an uncolored runtime recipe");
        for recipes in [serde_json::json!([]),serde_json::json!([null,null]),serde_json::json!([{"type":"potion","default":0}]),serde_json::json!([{"type":"firework","default":0}]),serde_json::json!([{"type":"potion","default":0,"guessed":true},null])] {
            let mut bad=value.clone();bad["items"][1]["tints"]=recipes;assert!(decode(&bad,pixels.clone()).is_err());
        }
        value["schema"]=2.into();assert!(decode(&value,pixels).is_err());
    }
    #[test]
    fn dyed_component_condition_uses_the_native_effective_component_branch() {
        let(mut value,pixels)=fixture();value["schema"]=4.into();let rect=serde_json::json!({"x":2,"y":2,"width":2,"height":2,"layer":0});
        value["items"][1]["status"]="GENERATED_DYED_CONDITIONAL".into();value["items"][1]["layers"]=serde_json::json!([]);
        value["items"][1]["variants"]=serde_json::json!([
            {"has_component":47,"layers":[rect],"tints":[{"type":"dye","default":0xff112233_u32}]},
            {"layers":[serde_json::json!({"x":0,"y":0,"width":2,"height":2,"layer":0})],"tints":[]}
        ]);
        let icons=decode(&value,pixels.clone()).unwrap();let mut stack=crate::inventory::Stack::of(1,1);
        assert_eq!(icons.stack_icon(&stack).0[0].x,0);assert_eq!(icons.stack_icon(&stack).1[0],0xffffffff);
        std::sync::Arc::make_mut(&mut stack.patch).set(47,component_core::Value::Color(0x00123456));
        assert_eq!(icons.stack_icon(&stack).0[0].x,2);assert_eq!(icons.stack_icon(&stack).1[0],0xff123456);
        std::sync::Arc::make_mut(&mut stack.patch).remove(47);assert_eq!(icons.stack_icon(&stack).0[0].x,0);
        let mut bad=value.clone();bad["items"][1]["variants"][0]["has_component"]=53.into();assert!(decode(&bad,pixels).is_err());
    }
    #[test]
    fn broken_condition_uses_next_damage_will_break_not_an_item_id_guess() {
        let(mut value,pixels)=fixture();value["schema"]=4.into();let broken=serde_json::json!({"x":2,"y":2,"width":2,"height":2,"layer":0});
        value["items"][1]["status"]="GENERATED_BROKEN_CONDITIONAL".into();value["items"][1]["layers"]=serde_json::json!([]);
        value["items"][1]["variants"]=serde_json::json!([
            {"broken":true,"layers":[broken],"tints":[]},
            {"layers":[serde_json::json!({"x":0,"y":0,"width":2,"height":2,"layer":0})],"tints":[]}
        ]);
        let icons=decode(&value,pixels.clone()).unwrap();let mut stack=crate::inventory::Stack::of(1,1);
        assert_eq!(icons.stack_icon(&stack).0[0].x,0);
        std::sync::Arc::make_mut(&mut stack.patch).set(2,component_core::Value::Int(5));std::sync::Arc::make_mut(&mut stack.patch).set(3,component_core::Value::Int(3));
        assert!(!stack.next_damage_will_break());assert_eq!(icons.stack_icon(&stack).0[0].x,0);
        std::sync::Arc::make_mut(&mut stack.patch).set(3,component_core::Value::Int(4));assert!(stack.next_damage_will_break());assert_eq!(icons.stack_icon(&stack).0[0].x,2);
        std::sync::Arc::make_mut(&mut stack.patch).set(4,component_core::Value::Unit);assert!(!stack.next_damage_will_break());assert_eq!(icons.stack_icon(&stack).0[0].x,0);
        let mut bad=value.clone();bad["items"][1]["variants"][0]["tints"]=serde_json::json!([null]);assert!(decode(&bad,pixels).is_err());
    }
    #[test]
    fn trim_selector_resolves_holder_ids_only_through_its_registry_context() {
        let(mut value,pixels)=fixture();value["schema"]=5.into();let trimmed=serde_json::json!({"x":2,"y":2,"width":2,"height":2,"layer":0});
        value["items"][1]["status"]="GENERATED_TRIM_SELECT".into();value["items"][1]["layers"]=serde_json::json!([]);
        value["items"][1]["variants"]=serde_json::json!([
            {"trim_material":"minecraft:copper","layers":[trimmed],"tints":[]},
            {"layers":[serde_json::json!({"x":2,"y":0,"width":2,"height":2,"layer":0})],"tints":[]}
        ]);
        let icons=decode(&value,pixels.clone()).unwrap();let mut stack=crate::inventory::Stack::of(1,1);
        assert_eq!(icons.stack_icon(&stack).0[0].x,2);
        std::sync::Arc::make_mut(&mut stack.patch).set(58,component_core::Value::ArmorTrim(component_core::ArmorTrim{material:0,pattern:0}));
        assert_eq!(icons.stack_icon(&stack).0[0].x,0,"trim without its dynamic registry must not pretend to be fallback");
        fn varint(out:&mut Vec<u8>,mut n:u32){while n>=128{out.push((n as u8)|128);n>>=7;}out.push(n as u8)}
        fn identifier(out:&mut Vec<u8>,value:&str){varint(out,value.len()as u32);out.extend(value.as_bytes())}
        let mut packet=Vec::new();identifier(&mut packet,"minecraft:trim_material");varint(&mut packet,2);identifier(&mut packet,"minecraft:copper");packet.push(0);identifier(&mut packet,"minecraft:iron");packet.push(0);
        let mut registry=component_core::registry_context::RegistryContext::default();registry.observe_registry_data(&packet).unwrap();
        assert_eq!(icons.stack_icon_in_context(&stack,Some(&registry)).0[0].y,2);
        std::sync::Arc::make_mut(&mut stack.patch).set(58,component_core::Value::ArmorTrim(component_core::ArmorTrim{material:1,pattern:0}));
        assert_eq!(icons.stack_icon_in_context(&stack,Some(&registry)).0[0].y,0,"unmatched registered material uses the model fallback");
        let mut bad=value.clone();bad["items"][1]["variants"][0]["trim_material"]="copper".into();assert!(decode(&bad,pixels).is_err());
    }
}
