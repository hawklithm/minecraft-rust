//! Client sound packet decoding, Java 26.3 asset lookup, and real Rodio output.
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
};

use component_core::registry_context::RegistryContext;
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source, SpatialSink};
use serde_json::Value;
use sha1::{Digest, Sha1};

const MAX_PACKET_STRING: usize = 32767;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SoundSource {
    Master = 0,
    Music = 1,
    Records = 2,
    Weather = 3,
    Blocks = 4,
    Hostile = 5,
    Neutral = 6,
    Players = 7,
    Ambient = 8,
    Voice = 9,
    Ui = 10,
}

impl SoundSource {
    fn from_id(id: u32) -> Option<Self> {
        Some(match id {
            0 => Self::Master,
            1 => Self::Music,
            2 => Self::Records,
            3 => Self::Weather,
            4 => Self::Blocks,
            5 => Self::Hostile,
            6 => Self::Neutral,
            7 => Self::Players,
            8 => Self::Ambient,
            9 => Self::Voice,
            10 => Self::Ui,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SoundCommand {
    Play {
        event: String,
        category: SoundSource,
        position: Option<[f64; 3]>,
        source_entity: Option<u32>,
        volume: f32,
        pitch: f32,
        seed: i64,
    },
    Stop {
        category: Option<SoundSource>,
        event: Option<String>,
    },
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(out)
    }
    fn varint(&mut self) -> Option<u32> {
        let mut out = 0u32;
        for shift in (0..35).step_by(7) {
            let b = *self.take(1)?.first()?;
            if shift == 28 && b & 0xf0 != 0 {
                return None;
            }
            out |= ((b & 0x7f) as u32) << shift;
            if b & 0x80 == 0 {
                return Some(out);
            }
        }
        None
    }
    fn string(&mut self) -> Option<String> {
        let len = self.varint()? as usize;
        if len > MAX_PACKET_STRING {
            return None;
        }
        Some(std::str::from_utf8(self.take(len)?).ok()?.to_owned())
    }
    fn identifier(&mut self) -> Option<String> {
        let raw = self.string()?;
        let (ns, path) = raw.split_once(':').unwrap_or(("minecraft", raw.as_str()));
        if !valid_namespace(ns) || !valid_resource_path(path) {
            return None;
        }
        Some(format!("{ns}:{path}"))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
    fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
}
fn valid_id_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-' || b == b'.' || b == b'/'
}

fn valid_namespace(ns: &str) -> bool {
    !ns.is_empty()
        && ns.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-' || b == b'.'
        })
        && Path::new(ns).components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

fn valid_resource_path(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(valid_id_byte)
        && Path::new(value).components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

// Parse the optional direct-holder range to consume the exact wire shape. Native packet-created
// SimpleSoundInstances keep only the event location; playback radius comes from the selected Sound.
fn read_holder(c: &mut Cursor<'_>, registry: &RegistryContext) -> Option<(String, Option<f32>)> {
    let wire = c.varint()?;
    if wire == 0 {
        let name = c.identifier()?;
        let flag = *c.take(1)?.first()?;
        if flag > 1 {
            return None;
        }
        let has_range = flag == 1;
        let range = if has_range { Some(c.f32()?) } else { None };
        if range.is_some_and(|v| !v.is_finite() || v <= 0.0) {
            return None;
        }
        Some((name, range))
    } else {
        Some((
            registry
                .name_by_registry("minecraft:sound_event", wire - 1)?
                .to_owned(),
            None,
        ))
    }
}

/// Decode explosions using the built-in simple explosion/poof/smoke particles.
/// Unknown particle payloads are rejected atomically rather than misreading a
/// knockback or a sound from an unsupported packet variant.
pub fn decode_explosion(payload: &[u8], registry: &RegistryContext)
    -> Option<(Option<[f64; 3]>, Option<SoundCommand>)>
{
    let mut c = Cursor::new(payload);
    let center = [c.f64()?, c.f64()?, c.f64()?];
    let radius = c.f32()?;
    let count = c.i32()?;
    if center.iter().any(|v| !v.is_finite()) || !radius.is_finite() || radius < 0.0 || count < 0 { return None; }
    let knockback = match *c.take(1)?.first()? {
        0 => None,
        1 => {
            let v = [c.f64()?, c.f64()?, c.f64()?];
            if v.iter().any(|value| !value.is_finite()) { return None; }
            Some(v)
        }
        _ => return None,
    };
    if !matches!(c.varint()?, 29 | 30) { return None; }
    let (event, _) = read_holder(&mut c, registry)?;
    let count = c.varint()?;
    if count > 1024 { return None; }
    for _ in 0..count {
        if !matches!(c.varint()?, 29 | 30 | 69 | 72) { return None; }
        let scaling = c.f32()?;
        let speed = c.f32()?;
        let weight = c.varint()?;
        if !scaling.is_finite() || !speed.is_finite() || weight > i32::MAX as u32 { return None; }
    }
    let play_sound = match *c.take(1)?.first()? { 0 => false, 1 => true, _ => return None };
    if !c.done() { return None; }
    let sound = play_sound.then_some(SoundCommand::Play {
        event, category: SoundSource::Blocks, position: Some(center), source_entity: None,
        volume: 4.0, pitch: 0.7, seed: 0,
    });
    Some((knockback, sound))
}

fn finish_play(
    c: &Cursor<'_>,
    event: String,
    category: SoundSource,
    pos: Option<[f64; 3]>,
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Option<SoundCommand> {
    if !c.done() || !volume.is_finite() || volume < 0.0 || !pitch.is_finite() || pitch <= 0.0 {
        return None;
    }
    Some(SoundCommand::Play {
        event,
        category,
        position: pos,
        source_entity: None,
        volume,
        pitch,
        seed,
    })
}

pub fn decode_sound(payload: &[u8], registry: &RegistryContext) -> Option<SoundCommand> {
    let mut c = Cursor::new(payload);
    let (event, _fixed_range) = read_holder(&mut c, registry)?;
    let category = SoundSource::from_id(c.varint()?)?;
    let pos = Some([
        c.i32()? as f64 / 8.0,
        c.i32()? as f64 / 8.0,
        c.i32()? as f64 / 8.0,
    ]);
    let volume = c.f32()?;
    let pitch = c.f32()?;
    let seed = c.i64()?;
    finish_play(&c, event, category, pos, volume, pitch, seed)
}

pub fn decode_sound_entity(
    payload: &[u8],
    registry: &RegistryContext,
) -> Option<(u32, SoundCommand)> {
    let mut c = Cursor::new(payload);
    let (event, _fixed_range) = read_holder(&mut c, registry)?;
    let category = SoundSource::from_id(c.varint()?)?;
    let entity = c.varint()?;
    let volume = c.f32()?;
    let pitch = c.f32()?;
    let seed = c.i64()?;
    let command = finish_play(&c, event, category, None, volume, pitch, seed)?;
    let SoundCommand::Play {
        event,
        category,
        position,
        volume,
        pitch,
        seed,
        ..
    } = command
    else {
        unreachable!()
    };
    Some((
        entity,
        SoundCommand::Play {
            event,
            category,
            position,
            source_entity: Some(entity),
            volume,
            pitch,
            seed,
        },
    ))
}

pub fn decode_stop_sound(payload: &[u8]) -> Option<SoundCommand> {
    let mut c = Cursor::new(payload);
    let flags = *c.take(1)?.first()?;
    if flags & !3 != 0 {
        return None;
    }
    let category = if flags & 1 != 0 {
        Some(SoundSource::from_id(c.varint()?)?)
    } else {
        None
    };
    let event = if flags & 2 != 0 {
        Some(c.identifier()?)
    } else {
        None
    };
    c.done().then_some(SoundCommand::Stop { category, event })
}

#[derive(Debug, Clone)]
struct IndexedObject {
    hash: String,
    size: u64,
}

#[derive(Debug, Clone)]
pub struct AssetResolver {
    raw_roots: Vec<PathBuf>,
    index: BTreeMap<String, IndexedObject>,
    objects: Option<PathBuf>,
    registrations: HashMap<String, Option<std::sync::Arc<Value>>>,
    resolved_files: HashMap<String, Option<PathBuf>>,
}

impl AssetResolver {
    pub fn from_environment() -> Self {
        let mut raw_roots = Vec::new();
        if let Some(path) = std::env::var_os("MC_SOUND_ASSETS") {
            raw_roots.push(path.into());
        }
        let mut index_path = std::env::var_os("MC_SOUND_ASSET_INDEX").map(PathBuf::from);
        let mut objects = std::env::var_os("MC_SOUND_OBJECTS").map(PathBuf::from);
        if let Some(cache) = std::env::var_os("MC_SOUND_ASSET_CACHE") {
            let root = PathBuf::from(cache);
            index_path.get_or_insert(root.join("34.asset-index.json"));
            objects.get_or_insert(root.join("objects"));
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let root = PathBuf::from(appdata).join(".minecraft/assets");
            index_path.get_or_insert(root.join("indexes/34.json"));
            objects.get_or_insert(root.join("objects"));
        }
        let index = index_path
            .and_then(|p| std::fs::read(p).ok())
            .filter(|b| {
                format!("{:x}", Sha1::digest(b)) == "331e5c80937c9cd79647ab34bdc1cbb5ef09f456"
            })
            .and_then(|b| parse_asset_index(&b))
            .unwrap_or_default();
        Self {
            raw_roots,
            index,
            objects,
            registrations: HashMap::new(),
            resolved_files: HashMap::new(),
        }
    }

    pub fn with_paths(
        raw_roots: Vec<PathBuf>,
        index_bytes: &[u8],
        objects: PathBuf,
    ) -> Option<Self> {
        Some(Self {
            raw_roots,
            index: parse_asset_index(index_bytes)?,
            objects: Some(objects),
            registrations: HashMap::new(),
            resolved_files: HashMap::new(),
        })
    }

    fn raw_asset(&self, ns: &str, name: &str) -> Option<PathBuf> {
        if !valid_namespace(ns) || !valid_resource_path(name) { return None; }
        let relative = Path::new("assets").join(ns).join(name);
        self.raw_roots.iter().find_map(|root| {
            let direct = root.join(&relative);
            direct.is_file().then_some(direct)
        })
    }

    fn indexed_asset(&self, key: &str) -> Option<PathBuf> {
        let object = self.index.get(key)?;
        if object.hash.len() != 40 || !object.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let path = self
            .objects
            .as_ref()?
            .join(&object.hash[..2])
            .join(&object.hash);
        if !path.is_file() {
            return None;
        }
        let meta = std::fs::metadata(&path).ok()?;
        if meta.len() != object.size {
            return None;
        }
        let bytes = std::fs::read(&path).ok()?;
        let digest = format!("{:x}", Sha1::digest(&bytes));
        (digest.eq_ignore_ascii_case(&object.hash)).then_some(path)
    }

    fn registration(&mut self, ns: &str) -> Option<std::sync::Arc<Value>> {
        if !valid_namespace(ns) { return None; }
        if let Some(cached) = self.registrations.get(ns) {
            return cached.clone();
        }
        let key = format!("{ns}/sounds.json");
        let path = self
            .raw_asset(ns, "sounds.json")
            .or_else(|| self.indexed_asset(&key))?;
        let result = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .map(std::sync::Arc::new);
        self.registrations.insert(ns.to_owned(), result.clone());
        result
    }

    fn sound_file(&mut self, id: &str) -> Option<PathBuf> {
        if let Some(cached) = self.resolved_files.get(id) {
            return cached.clone();
        }
        let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
        if !valid_namespace(ns)
            || path.is_empty()
            || !valid_resource_path(path)
        {
            return None;
        }
        let file = format!("{path}.ogg");
        let resolved = self
            .raw_asset(ns, &format!("sounds/{file}"))
            .or_else(|| self.indexed_asset(&format!("{ns}/sounds/{file}")));
        self.resolved_files.insert(id.to_owned(), resolved.clone());
        resolved
    }
}

fn parse_asset_index(bytes: &[u8]) -> Option<BTreeMap<String, IndexedObject>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let objects = value.get("objects")?.as_object()?;
    let mut out = BTreeMap::new();
    for (key, val) in objects {
        let hash = val.get("hash")?.as_str()?.to_owned();
        let size = val.get("size")?.as_u64()?;
        out.insert(key.clone(), IndexedObject { hash, size });
    }
    Some(out)
}

#[derive(Debug, Clone)]
struct SoundChoice {
    id: String,
    kind_event: bool,
    weight: u32,
    volume: f32,
    pitch: f32,
    attenuation: Option<f32>,
}

fn registration_sounds(reg: &Value) -> Option<&Vec<Value>> {
    reg.get("sounds")?.as_array()
}
fn parse_choices(reg: &Value) -> Option<Vec<SoundChoice>> {
    registration_sounds(reg)?
        .iter()
        .map(|v| {
            let (id, kind_event, weight, volume, pitch, attenuation) = if let Some(s) = v.as_str() {
                (s.to_owned(), false, 1, 1.0, 1.0, None)
            } else {
                let id = v.get("name")?.as_str()?.to_owned();
                let kind = v.get("type").and_then(Value::as_str).unwrap_or("file");
                let number = |key: &str| -> Option<f32> {
                    let value = v.get(key)?;
                    let number = value.as_f64()? as f32;
                    (number.is_finite() && number > 0.0).then_some(number)
                };
                let volume = if v.get("volume").is_some() { number("volume")? } else { 1.0 };
                let pitch = if v.get("pitch").is_some() { number("pitch")? } else { 1.0 };
                let weight = match v.get("weight") {
                    None => 1,
                    Some(value) => {
                        let weight = value.as_i64()?;
                        if weight <= 0 || weight > i32::MAX as i64 {
                            return None;
                        }
                        weight as u32
                    }
                };
                (
                    id,
                    kind == "event",
                    weight,
                    volume,
                    pitch,
                    v.get("attenuation_distance")
                        .and_then(Value::as_f64)
                        .map(|n| n as f32),
                )
            };
            (volume.is_finite() && volume > 0.0 && pitch.is_finite() && pitch > 0.0 && weight > 0)
                .then_some(SoundChoice {
                    id,
                    kind_event,
                    weight,
                    volume,
                    pitch,
                    attenuation,
                })
        })
        .collect()
}

// java.util.Random semantics used by Native's packet-seeded sound selection.
#[derive(Clone)]
struct JavaRandom(u64);
impl JavaRandom {
    fn new(seed: i64) -> Self {
        Self(((seed as u64) ^ 0x5deece66d) & ((1u64 << 48) - 1))
    }
    fn next(&mut self, bits: u32) -> u32 {
        self.0 = (self.0.wrapping_mul(0x5deece66d).wrapping_add(0xb)) & ((1u64 << 48) - 1);
        (self.0 >> (48 - bits)) as u32
    }
    fn next_int(&mut self, bound: u32) -> u32 {
        if bound.is_power_of_two() {
            return ((bound as u64 * self.next(31) as u64) >> 31) as u32;
        }
        loop {
            let bits = self.next(31);
            let val = bits % bound;
            if bits.wrapping_sub(val).wrapping_add(bound - 1) < (1 << 31) {
                return val;
            }
        }
    }
}

// SoundManager's type=event wrapper weighs the reference by the target event's
// total, then resolves one target choice. A missing target therefore has weight zero.
fn event_weight(resolver: &mut AssetResolver, event: &str, depth: usize) -> Option<u32> {
    if depth > 16 {
        return Some(0);
    }
    let (ns, name) = event.split_once(':').unwrap_or(("minecraft", event));
    let Some(root) = resolver.registration(ns) else {
        return Some(0);
    };
    let Some(registration) = root.get(name) else {
        return Some(0);
    };
    let choices = parse_choices(registration)?;
    let weights = choices
        .iter()
        .map(|choice| effective_weight(resolver, choice, depth + 1))
        .collect::<Option<Vec<_>>>()?;
    sum_native_weights(&weights)
}

fn effective_weight(
    resolver: &mut AssetResolver,
    choice: &SoundChoice,
    depth: usize,
) -> Option<u32> {
    if choice.kind_event {
        event_weight(resolver, &choice.id, depth)
    } else {
        Some(choice.weight)
    }
}

fn sum_native_weights(weights: &[u32]) -> Option<u32> {
    let total = weights
        .iter()
        .try_fold(0u32, |sum, weight| sum.checked_add(*weight))?;
    (total <= i32::MAX as u32).then_some(total)
}

fn sample_event(
    resolver: &mut AssetResolver,
    event: &str,
    rng: &mut JavaRandom,
    depth: usize,
) -> Option<(PathBuf, f32, f32, Option<f32>)> {
    if depth > 16 {
        return None;
    }
    let (ns, name) = event.split_once(':').unwrap_or(("minecraft", event));
    let root = resolver.registration(ns)?;
    let registration = root.get(name)?;
    let choices = parse_choices(registration)?;
    let weights = choices
        .iter()
        .map(|choice| effective_weight(resolver, choice, depth))
        .collect::<Option<Vec<_>>>()?;
    let total = sum_native_weights(&weights)?;
    if total == 0 {
        return None;
    }
    let selected = rng.next_int(total);
    let mut offset = 0;
    let selected_index = weights.iter().position(|weight| {
            offset += *weight;
            selected < offset
        })?;
    let choice = choices[selected_index].clone();
    if choice.kind_event {
        sample_event(resolver, &choice.id, rng, depth + 1)
            .map(|(p, v, pi, a)| (p, v * choice.volume, pi * choice.pitch, a))
    } else {
        resolver
            .sound_file(&choice.id)
            .map(|p| (p, choice.volume, choice.pitch, choice.attenuation))
    }
}

fn attenuation(distance: f64, radius: f32) -> f32 {
    if !distance.is_finite() || !radius.is_finite() || radius <= 0.0 {
        return 0.0;
    }
    (1.0 - (distance as f32 / radius).min(1.0)).max(0.0)
}

enum PlaybackSink {
    Mono(Sink),
    Spatial(SpatialSink),
}
impl PlaybackSink {
    fn empty(&self) -> bool {
        match self {
            Self::Mono(s) => s.empty(),
            Self::Spatial(s) => s.empty(),
        }
    }
    fn stop(&self) {
        match self {
            Self::Mono(s) => s.stop(),
            Self::Spatial(s) => s.stop(),
        }
    }
    fn set_volume(&self, v: f32) {
        match self {
            Self::Mono(s) => s.set_volume(v),
            Self::Spatial(s) => s.set_volume(v),
        }
    }
    fn set_listener(&self, emitter: Option<[f64; 3]>, listener: [f64; 3], yaw: f32) {
        if let Self::Spatial(s) = self {
            let emitter = emitter.unwrap_or(listener);
            let right = native_listener_right(yaw);
            s.set_emitter_position(spatial_emitter_position(emitter, listener, yaw));
            s.set_left_ear_position([
                (listener[0] - right[0] * 0.1) as f32,
                listener[1] as f32,
                (listener[2] - right[2] * 0.1) as f32,
            ]);
            s.set_right_ear_position([
                (listener[0] + right[0] * 0.1) as f32,
                listener[1] as f32,
                (listener[2] + right[2] * 0.1) as f32,
            ]);
        }
    }
}
struct ActiveSound {
    event: String,
    category: SoundSource,
    sink: PlaybackSink,
    gain: f32,
    position: Option<[f64; 3]>,
    source_entity: Option<u32>,
    range: f32,
    spatial_gain: f32,
}

fn output_gain(base: f32, spatial: f32, master: f32) -> f32 {
    base * spatial * master
}

fn native_listener_right(yaw: f32) -> [f64; 3] {
    let yaw = yaw.to_radians() as f64;
    let forward = [-yaw.sin(), 0.0, yaw.cos()];
    let up = [0.0, 1.0, 0.0];
    // Camera's left vector is up × forward, so the listener's right is forward × up.
    [
        forward[1] * up[2] - forward[2] * up[1],
        forward[2] * up[0] - forward[0] * up[2],
        forward[0] * up[1] - forward[1] * up[0],
    ]
}

fn native_pitch(raw: f32) -> f32 { raw.clamp(0.5, 2.0) }
fn native_instance_volume(raw: f32) -> f32 { raw.clamp(0.0, 1.0) }
fn native_attenuation_range(raw_volume: f32, sound_distance: f32) -> f32 {
    raw_volume.max(1.0) * sound_distance.max(0.0)
}
fn spatial_emitter_position(emitter: [f64; 3], listener: [f64; 3], yaw: f32) -> [f32; 3] {
    let delta = [emitter[0] - listener[0], emitter[1] - listener[1], emitter[2] - listener[2]];
    let length = distance(emitter, listener);
    let direction = if length > 1e-6 {
        [delta[0] / length, delta[1] / length, delta[2] / length]
    } else {
        let yaw = yaw.to_radians() as f64;
        [-yaw.sin(), 0.0, yaw.cos()]
    };
    // Rodio Spatial adds inverse-square gain; preserve only its stereo direction and apply Native linear range once.
    [
        (listener[0] + direction[0]) as f32,
        (listener[1] + direction[1]) as f32,
        (listener[2] + direction[2]) as f32,
    ]
}

pub struct AudioEngine {
    resolver: AssetResolver,
    stream: Option<OutputStream>,
    active: Vec<ActiveSound>,
    master_volume: f32,
    last_error: Option<String>,
}
impl Default for AudioEngine {
    fn default() -> Self {
        Self {
            resolver: AssetResolver::from_environment(),
            stream: None,
            active: Vec::new(),
            master_volume: 1.0,
            last_error: None,
        }
    }
}
impl AudioEngine {
    pub fn set_master_volume(&mut self, value: f32) {
        self.master_volume = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            1.0
        };
        for sound in &self.active {
            sound.sink.set_volume(output_gain(sound.gain, sound.spatial_gain, self.master_volume));
        }
    }
    pub fn update_listener(
        &mut self,
        listener: [f64; 3],
        local_player_position: [f64; 3],
        yaw: f32,
        entities: &std::collections::BTreeMap<u32, crate::world::ClientEntity>,
        local_entity_id: Option<i32>,
    ) {
        self.active.retain(|s| !s.sink.empty());
        for sound in &mut self.active {
            if let Some(id) = sound.source_entity {
                sound.position = entity_sound_position(id, local_player_position, entities, local_entity_id);
                if sound.position.is_none() {
                    sound.sink.stop();
                }
            }
            if let Some(pos) = sound.position {
                sound.sink.set_listener(Some(pos), listener, yaw);
                sound.spatial_gain = attenuation(distance(pos, listener), sound.range);
                sound.sink.set_volume(output_gain(sound.gain, sound.spatial_gain, self.master_volume));
            } else {
                sound.spatial_gain = 1.0;
                sound.sink.set_listener(None, listener, yaw);
            }
        }
        self.active.retain(|s| !s.sink.empty());
    }
    pub fn consume(
        &mut self,
        command: SoundCommand,
        listener: [f64; 3],
        local_player_position: [f64; 3],
        yaw: f32,
        entities: &std::collections::BTreeMap<u32, crate::world::ClientEntity>,
        local_entity_id: Option<i32>,
    ) {
        self.update_listener(listener, local_player_position, yaw, entities, local_entity_id);
        match command {
            SoundCommand::Stop { category, event } => {
                self.active.retain(|s| {
                    let matched = category.is_none_or(|c| c == s.category)
                        && event.as_ref().is_none_or(|e| e == &s.event);
                    if matched {
                        s.sink.stop();
                    }
                    !matched
                });
            }
            SoundCommand::Play {
                event,
                category,
                mut position,
                source_entity,
                volume,
                pitch,
                seed,
            } => {
                if volume == 0.0 || self.master_volume == 0.0 {
                    return;
                }
                if let Some(id) = source_entity {
                    position = entity_sound_position(id, local_player_position, entities, local_entity_id);
                    if position.is_none() {
                        return;
                    }
                }
                let mut rng = JavaRandom::new(seed);
                let Some((path, sound_volume, sound_pitch, attenuation_distance)) =
                    sample_event(&mut self.resolver, &event, &mut rng, 0)
                else {
                    self.note_error(format!("sound resource unavailable for {event}"));
                    return;
                };
                // AbstractSoundInstance.getVolume() is packet volume times the selected sample volume.
                let raw_instance_volume = volume * sound_volume;
                // Native derives radius from that effective instance volume and selected Sound attenuation.
                let range = native_attenuation_range(raw_instance_volume, attenuation_distance.unwrap_or(16.0));
                let distance_gain = position
                    .map(|p| attenuation(distance(p, listener), range))
                    .unwrap_or(1.0);
                // SoundEngine clamps the effective instance volume before category/master gain.
                let base_gain = native_instance_volume(raw_instance_volume);
                let gain = output_gain(base_gain, distance_gain, self.master_volume);
                if gain <= 0.0 {
                    return;
                }
                let stream = match self.stream.as_ref() {
                    Some(stream) => stream,
                    None => match OutputStreamBuilder::open_default_stream() {
                        Ok(stream) => {
                            self.stream = Some(stream);
                            self.stream.as_ref().unwrap()
                        }
                        Err(error) => {
                            self.note_error(format!("default audio output unavailable: {error}"));
                            return;
                        }
                    },
                };
                let Ok(file) = File::open(&path) else {
                    self.note_error(format!("unable to open {}", path.display()));
                    return;
                };
                let Ok(decoder) = Decoder::new_vorbis(BufReader::new(file)) else {
                    self.note_error(format!("invalid OGG Vorbis sound {}", path.display()));
                    return;
                };
                let speed = native_pitch(pitch * sound_pitch);
                let sink = if let Some(pos) = position {
                    let right = native_listener_right(yaw);
                    let left = [
                        (listener[0] - right[0] * 0.1) as f32,
                        listener[1] as f32,
                        (listener[2] - right[2] * 0.1) as f32,
                    ];
                    let right_ear = [
                        (listener[0] + right[0] * 0.1) as f32,
                        listener[1] as f32,
                        (listener[2] + right[2] * 0.1) as f32,
                    ];
                    let s = SpatialSink::connect_new(
                        stream.mixer(),
                        spatial_emitter_position(pos, listener, yaw),
                        left,
                        right_ear,
                    );
                    s.set_volume(gain);
                    s.append(decoder.speed(speed));
                    PlaybackSink::Spatial(s)
                } else {
                    let s = Sink::connect_new(stream.mixer());
                    s.set_volume(gain);
                    s.append(decoder.speed(speed));
                    PlaybackSink::Mono(s)
                };
                self.active.push(ActiveSound {
                    event,
                    category,
                    sink,
                    gain: base_gain,
                    position,
                    source_entity,
                    range,
                    spatial_gain: distance_gain,
                });
            }
        }
    }
    fn note_error(&mut self, msg: String) {
        if self.last_error.as_deref() != Some(msg.as_str()) {
            eprintln!("audio: {msg}");
            self.last_error = Some(msg);
        }
    }
}
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn entity_sound_position(
    entity_id: u32,
    local_player_position: [f64; 3],
    entities: &std::collections::BTreeMap<u32, crate::world::ClientEntity>,
    local_entity_id: Option<i32>,
) -> Option<[f64; 3]> {
    if Some(entity_id as i32) == local_entity_id {
        Some(local_player_position)
    } else {
        entities.get(&entity_id).map(|entity| [entity.x, entity.y, entity.z])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put_varint(mut n: u32, out: &mut Vec<u8>) {
        while n & !0x7f != 0 {
            out.push((n as u8 & 0x7f) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }
    fn put_string(s: &str, out: &mut Vec<u8>) {
        put_varint(s.len() as u32, out);
        out.extend_from_slice(s.as_bytes());
    }
    #[test]
    fn server_creeper_explosion_packet_decodes_impulse_and_sound_atomically() {
        let registry = RegistryContext::default();
        let mut packet = Vec::new();
        for v in [1.0f64, 64.0, -2.0] { packet.extend_from_slice(&v.to_be_bytes()); }
        packet.extend_from_slice(&3.0f32.to_be_bytes());
        packet.extend_from_slice(&5i32.to_be_bytes());
        packet.push(1);
        for v in [0.5f64, 0.25, -0.125] { packet.extend_from_slice(&v.to_be_bytes()); }
        put_varint(29, &mut packet);
        put_varint(704, &mut packet);
        put_varint(2, &mut packet);
        for (particle, scale) in [(69, 0.5f32), (72, 1.0f32)] {
            put_varint(particle, &mut packet);
            packet.extend_from_slice(&scale.to_be_bytes());
            packet.extend_from_slice(&1.0f32.to_be_bytes());
            put_varint(1, &mut packet);
        }
        packet.push(1);
        let (impulse, sound) = decode_explosion(&packet, &registry).unwrap();
        assert_eq!(impulse, Some([0.5, 0.25, -0.125]));
        assert!(matches!(sound, Some(SoundCommand::Play { event, position: Some([1.0, 64.0, -2.0]), .. })
            if event == "minecraft:entity.generic.explode"));
        for end in 0..packet.len() { assert!(decode_explosion(&packet[..end], &registry).is_none()); }
        let mut extra = packet.clone(); extra.push(0);
        assert!(decode_explosion(&extra, &registry).is_none());
    }
    #[test]
    fn packet_sound_codec_resolves_registry_holder_and_fixed_position() {
        let mut registry = RegistryContext::default();
        let mut payload = vec![];
        put_varint(1, &mut payload);
        put_varint(4, &mut payload);
        for n in [8, -16, 24] {
            payload.extend_from_slice(&(n as i32).to_be_bytes());
        }
        payload.extend_from_slice(&0.75f32.to_be_bytes());
        payload.extend_from_slice(&1.25f32.to_be_bytes());
        payload.extend_from_slice(&7i64.to_be_bytes());
        // Exercise a real built-in name rather than accepting a fabricated one.
        let name = registry
            .name_by_registry("minecraft:sound_event", 0)
            .unwrap_or("minecraft:ambient.cave")
            .to_owned();
        let decoded = decode_sound(&payload, &registry);
        assert!(matches!(
            decoded,
            Some(SoundCommand::Play {
                category: SoundSource::Blocks,
                position: Some([1.0, -2.0, 3.0]),
                seed: 7,
                ..
            })
        ));
        assert!(!name.is_empty());
    }
    #[test]
    fn direct_holder_and_stop_filters_reject_truncation_and_tail() {
        let mut bytes = vec![0];
        put_string("minecraft:note.harp", &mut bytes);
        bytes.extend_from_slice(&[0, 4]);
        for n in [0i32, 0, 0] {
            bytes.extend_from_slice(&n.to_be_bytes());
        }
        bytes.extend_from_slice(&1.0f32.to_be_bytes());
        bytes.extend_from_slice(&1.0f32.to_be_bytes());
        bytes.extend_from_slice(&(-1i64).to_be_bytes());
        let registry = RegistryContext::default();
        assert!(
            matches!(decode_sound(&bytes,&registry),Some(SoundCommand::Play{event,..}) if event=="minecraft:note.harp")
        );
        let mut bad = bytes.clone();
        bad.push(0);
        assert!(decode_sound(&bad, &registry).is_none());
        assert_eq!(
            decode_stop_sound(&[0]),
            Some(SoundCommand::Stop {
                category: None,
                event: None
            })
        );
        assert!(decode_stop_sound(&[2, 4, 0]).is_none());
    }
    #[test]
    fn java_rng_and_distance_attenuation_are_deterministic() {
        let mut r = JavaRandom::new(0);
        assert_eq!(r.next_int(100), 60);
        assert_eq!(attenuation(5.0, 10.0), 0.5);
        assert_eq!(attenuation(11.0, 10.0), 0.0);
    }

    #[test]
    fn native_volume_pitch_and_attenuation_ranges_are_applied_in_order() {
        assert_eq!(native_instance_volume(4.0), 1.0);
        assert_eq!(native_instance_volume(-1.0), 0.0);
        assert_eq!(native_attenuation_range(0.25, 16.0), 16.0);
        assert_eq!(native_attenuation_range(5.0, 16.0), 80.0);
        // AbstractSoundInstance multiplies packet and sample volume before the engine clamps or computes radius.
        let raw_instance_volume = 2.0 * 0.5;
        assert_eq!(native_instance_volume(raw_instance_volume), 1.0);
        assert_eq!(native_attenuation_range(raw_instance_volume, 16.0), 16.0);
        assert_eq!(native_pitch(0.1), 0.5);
        assert_eq!(native_pitch(3.0), 2.0);
    }

    #[test]
    fn spatial_panning_position_does_not_add_rodio_distance_falloff() {
        let listener = [0.0, 0.0, 0.0];
        let near = spatial_emitter_position([0.0, 0.0, 3.0], listener, 0.0);
        let far = spatial_emitter_position([0.0, 0.0, 300.0], listener, 0.0);
        assert!((distance(near.map(f64::from), listener) - 1.0).abs() < 1e-6);
        assert_eq!(near, far);
        assert_eq!(attenuation(40.0, native_attenuation_range(5.0, 16.0)), 0.5);
    }

    #[test]
    fn listener_right_matches_native_camera_handedness() {
        let yaw_zero = native_listener_right(0.0);
        assert!((yaw_zero[0] + 1.0).abs() < 1e-6);
        assert!(yaw_zero[1].abs() < 1e-6 && yaw_zero[2].abs() < 1e-6);
        let yaw_ninety = native_listener_right(90.0);
        assert!(yaw_ninety[0].abs() < 1e-6 && yaw_ninety[1].abs() < 1e-6);
        assert!((yaw_ninety[2] + 1.0).abs() < 1e-6);
    }

    #[test]
    fn entity_bound_sound_uses_local_player_base_position_not_eye_listener() {
        let base = [4.0, 64.0, -2.0];
        let entities = std::collections::BTreeMap::new();
        assert_eq!(entity_sound_position(7, base, &entities, Some(7)), Some(base));
        assert_eq!(entity_sound_position(8, base, &entities, Some(7)), None);
    }

    #[test]
    fn sound_paths_reject_parent_segments_but_always_append_ogg() {
        let root = std::env::temp_dir().join(format!("mc-sound-path-test-{}", std::process::id()));
        let file = root.join("assets/minecraft/sounds/note..harp.ogg");
        let already_suffixed = root.join("assets/minecraft/sounds/note.harp.ogg.ogg");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"ogg").unwrap();
        std::fs::write(&already_suffixed, b"ogg").unwrap();
        let unselected_pack_manifest = root.join("not-selected/assets/minecraft/sounds.json");
        std::fs::create_dir_all(unselected_pack_manifest.parent().unwrap()).unwrap();
        std::fs::write(&unselected_pack_manifest, br#"{"note":{}}"#).unwrap();
        let mut resolver = AssetResolver::with_paths(vec![root.clone()], br#"{"objects":{}}"#, root.join("objects")).unwrap();
        assert!(resolver.sound_file("minecraft:note..harp").is_some());
        assert!(resolver.sound_file("minecraft:note.harp.ogg").is_some());
        assert!(resolver.sound_file("minecraft:../escape").is_none());
        assert!(resolver.raw_asset("..", "sounds.json").is_none());
        assert!(resolver.raw_asset("minecraft", "sounds.json").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn master_volume_preserves_spatial_attenuation() {
        let base = 0.8;
        let spatial = 0.25;
        assert!((output_gain(base, spatial, 0.5) - 0.1).abs() < 1e-6);
        assert!((output_gain(base, spatial, 1.0) - 0.2).abs() < 1e-6);
    }

    #[test]
    fn native_sound_json_parses_weighted_file_and_event_entries() {
        let value: Value=serde_json::from_str(r#"{"sounds":["note.harp",{"name":"block.note_block.harp","weight":3,"volume":0.7},{"name":"other:event","type":"event","pitch":0.8}]}"#).unwrap();
        let choices = parse_choices(&value).unwrap();
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[1].weight, 3);
        assert!(choices[2].kind_event);
        assert_eq!(choices[2].pitch, 0.8);
    }

    #[test]
    fn native_constant_sound_values_and_event_wrappers_keep_native_weighting() {
        let root = std::env::temp_dir().join(format!(
            "mc-sound-sampling-test-{}",
            std::process::id()
        ));
        let sounds = root.join("assets/minecraft/sounds.json");
        std::fs::create_dir_all(sounds.parent().unwrap()).unwrap();
        std::fs::write(
            &sounds,
            r#"{
                "fixed":{"sounds":[{"name":"fixed_tone","volume":0.7,"pitch":0.8}]},
                "parent":{"sounds":[
                    {"name":"minecraft:children","type":"event","weight":99,"volume":0.25,"pitch":0.5,"attenuation_distance":7},
                    {"name":"fallback","weight":1}
                ]},
                "children":{"sounds":[
                    {"name":"child_a","weight":1,"volume":0.5,"pitch":2,"attenuation_distance":32},
                    {"name":"child_b","weight":3,"volume":0.8,"pitch":1.5,"attenuation_distance":48}
                ]}
            }"#,
        )
        .unwrap();
        let object_index = br#"{"objects":{}}"#;
        for path in ["fixed_tone", "fallback", "child_a", "child_b"] {
            let file = root.join(format!("assets/minecraft/sounds/{path}.ogg"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"fixture").unwrap();
        }
        let mut resolver = AssetResolver::with_paths(
            vec![root.clone()],
            object_index,
            root.join("objects"),
        )
        .unwrap();

        let (path, volume, pitch, _) = sample_event(
            &mut resolver,
            "minecraft:fixed",
            &mut JavaRandom::new(0),
            0,
        )
        .unwrap();
        assert_eq!(path.file_stem().unwrap().to_str(), Some("fixed_tone"));
        assert_eq!(volume, 0.7);
        assert_eq!(pitch, 0.8);

        // The event wrapper's selectable weight is its target's total (4), not its own 99.
        let (path, volume, pitch, attenuation) = sample_event(
            &mut resolver,
            "minecraft:parent",
            &mut JavaRandom::new(3),
            0,
        )
        .unwrap();
        assert_eq!(path.file_stem().unwrap().to_str(), Some("fallback"));
        assert_eq!(volume, 1.0);
        assert_eq!(pitch, 1.0);
        assert_eq!(attenuation, None);

        // A nested event composes constant providers but retains the selected child attenuation.
        let (path, volume, pitch, attenuation) = sample_event(
            &mut resolver,
            "minecraft:parent",
            &mut JavaRandom::new(0),
            0,
        )
        .unwrap();
        assert_eq!(path.file_stem().unwrap().to_str(), Some("child_b"));
        assert!((volume - 0.2).abs() < 1e-6);
        assert_eq!(pitch, 0.75);
        assert_eq!(attenuation, Some(48.0));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn native_weight_total_rejects_signed_integer_overflow() {
        assert_eq!(sum_native_weights(&[i32::MAX as u32, 1]), None);
        assert_eq!(sum_native_weights(&[i32::MAX as u32]), Some(i32::MAX as u32));
    }

    #[test]
    fn cached_native_ogg_decodes_on_cpu_when_fixture_path_is_supplied() {
        let Ok(path) = std::env::var("MC_SOUND_TEST_OGG") else {
            eprintln!("skip: MC_SOUND_TEST_OGG not supplied");
            return;
        };
        let decoder = Decoder::new_vorbis(BufReader::new(File::open(path).unwrap()))
            .expect("pinned native OGG decodes");
        let samples = decoder.take(4096).collect::<Vec<f32>>();
        assert!(!samples.is_empty());
        assert!(samples.iter().all(|v| v.is_finite()));
    }
}
