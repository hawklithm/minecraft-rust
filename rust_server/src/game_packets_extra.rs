//! E107: clientbound packets the 26.3 client expects but the server never sent.
//!
//! Every layout below is transcribed from the decompiled source under
//! `work/jadx-out/sources/net/minecraft/network/protocol/` (the `write` /
//! `STREAM_CODEC` of the matching `Clientbound*Packet`).
//!
//! These are pure encoders — no I/O, no state — so they are unit-tested at the
//! byte level rather than through an end-to-end probe.

use crate::protocol as p;

/// CB 45 `keep_alive`: `[i64 id]` (BE).
///
/// The vanilla client closes the connection when it has not seen a keep-alive
/// for 15 s, so this must go out on a timer (~every 5–10 s).
pub fn encode_keep_alive(id: i64) -> Vec<u8> {
    id.to_be_bytes().to_vec()
}

/// CB 7 `block_event`: `[packed BlockPos][u8 b0][u8 b1][varint blockId]`.
///
/// Used by chests (`b0 = 1` open / `0` close), pistons, note blocks, …
pub fn encode_block_event(pos: (i32, i32, i32), block_id: u32, b0: u8, b1: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    crate::block_interaction::write_block_pos(&mut out, pos);
    out.push(b0);
    out.push(b1);
    p::write_varint(&mut out, block_id);
    out
}

/// CB 47 `level_event`: `[i32 type][packed BlockPos][i32 data][bool global]`.
///
/// `type` is `LevelEvent.*` (1000 = dispenser, 2001 = block break particles, …).
pub fn encode_level_event(event: i32, pos: (i32, i32, i32), data: i32, global: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(17);
    out.extend_from_slice(&event.to_be_bytes());
    crate::block_interaction::write_block_pos(&mut out, pos);
    out.extend_from_slice(&data.to_be_bytes());
    out.push(if global { 1 } else { 0 });
    out
}

/// CB 10 `change_difficulty`: `[varint difficultyId][bool locked]`.
pub fn encode_change_difficulty(difficulty: u32, locked: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, difficulty);
    out.push(if locked { 1 } else { 0 });
    out
}

/// CB 2 `animate`: `[varint entityId][u8 action]`.
///
/// `action`: 0 swing main hand, 1 hurt, 2 leave bed, 3 swing off hand,
/// 4 critical hit, 5 magic critical.
pub fn encode_animate(entity_id: u32, action: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    p::write_varint(&mut out, entity_id);
    out.push(action);
    out
}

/// CB 66 `rotate_head`: `[varint entityId][u8 headYaw]`.
///
/// The angle is a fixed-point byte — `Mth.packDegrees`, 256 steps per turn.
pub fn encode_rotate_head(entity_id: u32, head_yaw_deg: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    p::write_varint(&mut out, entity_id);
    out.push(angle_to_byte(head_yaw_deg));
    out
}

/// CB 6 `block_entity_data` (from `ClientboundBlockEntityDataPacket`):
/// `[i64 BlockPos][varint type][varint len + NBT payload]`.
pub fn encode_block_entity_data(pos: (i32, i32, i32), block_entity_type: u32, nbt: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + nbt.len());
    out.extend_from_slice(&crate::block_interaction::pack_block_pos(pos).to_be_bytes());
    p::write_varint(&mut out, block_entity_type);
    p::write_varint(&mut out, nbt.len() as u32);
    out.extend_from_slice(nbt);
    out
}

/// `Mth.packDegrees(float)`: wrap to [0, 360) then scale to 0..=255.
fn angle_to_byte(deg: f32) -> u8 {
    let wrapped = deg.rem_euclid(360.0);
    ((wrapped * 256.0 / 360.0).round() as i32).rem_euclid(256) as u8
}

/// E109 helpers — the particle dispatch key. A `SimpleParticleType` writes only
/// the VAR_INT registry id; `block` additionally writes a VAR_INT state id
/// (`BlockParticleOption.streamCodec` = `ByteBufCodecs.idMapper(BLOCK_STATE_REGISTRY)`).
pub fn simple_particle(particle_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, particle_id);
    out
}

pub fn block_particle(particle_id: u32, state_id: u32) -> Vec<u8> {
    let mut out = simple_particle(particle_id);
    p::write_varint(&mut out, state_id);
    out
}

/// CB 48 `level_particles` (transcribed from `ClientboundLevelParticlesPacket`
/// STREAM_CODEC composite, field order = declaration order):
/// `[particle options][bool overrideLimiter][bool alwaysShow][f64 x][f64 y][f64 z]
///  [f32 xDist][f32 yDist][f32 zDist][f32 xMaxSpeed][f32 yMaxSpeed][f32 zMaxSpeed]
///  [varint count][varint randomizationType]`.
///
/// `randomizationType`: 0 DEFAULT, 1 ALTERNATIVE, 2 ALTERNATIVE_WITH_SPEED.
pub fn encode_level_particles(
    particle: &[u8],
    override_limiter: bool,
    always_show: bool,
    pos: (f64, f64, f64),
    dist: (f32, f32, f32),
    max_speed: (f32, f32, f32),
    count: u32,
    randomization_type: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + particle.len());
    out.extend_from_slice(particle);
    out.push(if override_limiter { 1 } else { 0 });
    out.push(if always_show { 1 } else { 0 });
    for v in [pos.0, pos.1, pos.2] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    for v in [dist.0, dist.1, dist.2, max_speed.0, max_speed.1, max_speed.2] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    p::write_varint(&mut out, count);
    p::write_varint(&mut out, randomization_type);
    out
}

/// CB 36 `explode` (from `ClientboundExplodePacket` STREAM_CODEC):
/// `[f64 x3 center][f32 radius][i32 blockCount][optional Vec3 playerKnockback]
///  [particle options][holder SoundEvent explosionSound]
///  [varint n entries of ([particle options][f32 scaling][f32 speed])]
///  [bool playSound]`.
///
/// The sound holder is `registry id + 1` (`ByteBufCodecs.holder`); callers pass
/// the already-offset wire id (`sound_particle::sound_holder_wire_id`).
pub fn encode_explode(
    center: (f64, f64, f64),
    radius: f32,
    block_count: i32,
    player_knockback: Option<(f64, f64, f64)>,
    explosion_particle: &[u8],
    explosion_sound_wire_id: u32,
    block_particles: &[(&[u8], f32, f32)],
    play_sound: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    for v in [center.0, center.1, center.2] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&radius.to_be_bytes());
    out.extend_from_slice(&block_count.to_be_bytes());
    match player_knockback {
        Some(kb) => {
            out.push(1);
            for v in [kb.0, kb.1, kb.2] {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
        None => out.push(0),
    }
    out.extend_from_slice(explosion_particle);
    p::write_varint(&mut out, explosion_sound_wire_id);
    p::write_varint(&mut out, block_particles.len() as u32);
    for (particle, scaling, speed) in block_particles {
        out.extend_from_slice(particle);
        out.extend_from_slice(&scaling.to_be_bytes());
        out.extend_from_slice(&speed.to_be_bytes());
        p::write_varint(&mut out, 1); // Weighted<ExplosionParticleInfo>.weight
    }
    out.push(if play_sound { 1 } else { 0 });
    out
}

/// CB 119 `sound` (from `ClientboundSoundPacket.write`):
/// `[holder SoundEvent][varint source][i32 x*8][i32 y*8][i32 z*8][f32 volume]
///  [f32 pitch][i64 seed]`.
///
/// Coordinates are fixed-point `LOCATION_ACCURACY = 8.0` — `(int)(x * 8.0)`,
/// truncating toward zero exactly like the Java cast. `source` is the
/// `SoundSource` ordinal written as a VAR_INT (`writeEnum`): 0 MASTER, 4 BLOCKS.
pub fn encode_sound(
    sound_wire_id: u32,
    source: u32,
    pos: (f64, f64, f64),
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    p::write_varint(&mut out, sound_wire_id);
    p::write_varint(&mut out, source);
    for v in [pos.0, pos.1, pos.2] {
        out.extend_from_slice(&((v * 8.0) as i32).to_be_bytes());
    }
    out.extend_from_slice(&volume.to_be_bytes());
    out.extend_from_slice(&pitch.to_be_bytes());
    out.extend_from_slice(&seed.to_be_bytes());
    out
}

/// Encode a consumable PlaySound holder and return its Native broadcast range.
/// Holder references use registry ID + 1; direct values use the holder codec's
/// zero marker, identifier, and optional fixed range.
pub fn encode_consumable_sound_holder(
    holder: &component_core::SoundEventHolder,
    registry: &component_core::registry_context::RegistryContext,
    source: u32,
    pos: (f64, f64, f64),
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Option<(Vec<u8>, f64)> {
    let (holder_bytes, fixed_range) = match holder {
        component_core::SoundEventHolder::Reference(id) => {
            registry.name_by_registry("minecraft:sound_event", *id)?;
            let fixed_range = registry.entries("minecraft:sound_event")
                .and_then(|entries| entries.get(*id as usize))
                .and_then(|entry| entry.data.as_deref())
                .and_then(|tag| match tag {
                    component_core::Tag::Compound(fields) => fields.get(&"range".encode_utf16().collect::<Vec<_>>()),
                    _ => None,
                })
                .and_then(|tag| match tag {
                    component_core::Tag::Float(bits) => Some(f32::from_bits(*bits)),
                    component_core::Tag::Double(bits) => Some(f64::from_bits(*bits) as f32),
                    _ => None,
                });
            let mut out = Vec::new();
            p::write_varint(&mut out, id.checked_add(1)?);
            (out, fixed_range)
        }
        component_core::SoundEventHolder::Direct(sound) => {
            let mut out = Vec::new();
            p::write_varint(&mut out, 0);
            write_identifier(&mut out, &sound.location);
            match sound.fixed_range_bits {
                Some(bits) => {
                    out.push(1);
                    out.extend_from_slice(&bits.to_be_bytes());
                }
                None => out.push(0),
            }
            (out, sound.fixed_range_bits.map(f32::from_bits))
        }
    };
    let mut out = holder_bytes;
    p::write_varint(&mut out, source);
    for coordinate in [pos.0, pos.1, pos.2] {
        out.extend_from_slice(&((coordinate * 8.0) as i32).to_be_bytes());
    }
    out.extend_from_slice(&volume.to_be_bytes());
    out.extend_from_slice(&pitch.to_be_bytes());
    out.extend_from_slice(&seed.to_be_bytes());
    // Native SoundEvent#getRange uses a fixed range verbatim when present;
    // only variable-range events scale the default radius for volume > 1.
    let range = fixed_range.map(f64::from)
        .unwrap_or(if volume > 1.0 { 16.0 * f64::from(volume) } else { 16.0 });
    Some((out, range))
}

/// CB 118 `sound_entity` (from `ClientboundSoundEntityPacket.write`):
/// `[holder SoundEvent][varint source][varint entityId][f32 volume][f32 pitch]
///  [i64 seed]` — same as CB 119 but positioned by an entity id.
pub fn encode_sound_entity(
    sound_wire_id: u32,
    source: u32,
    entity_id: u32,
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    p::write_varint(&mut out, sound_wire_id);
    p::write_varint(&mut out, source);
    p::write_varint(&mut out, entity_id);
    out.extend_from_slice(&volume.to_be_bytes());
    out.extend_from_slice(&pitch.to_be_bytes());
    out.extend_from_slice(&seed.to_be_bytes());
    out
}

// ---------------------------------------------------------------- E110 ----

/// Literal `Component` in the official 26.3 stream codec: unnamed NBT TAG_String.
/// Packet fields such as SystemChat's overlay flag belong to their callers.
pub(crate) fn text_component(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 3);
    out.push(crate::nbt::TAG_STRING);
    crate::nbt::write_java_utf(&mut out, text);
    out
}

#[cfg(test)]
mod component_oracle_tests {
    #[test]
    fn r111_literal_component_matches_official_codec_without_packet_fields() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/literal_components_26_3.json"
        )).unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let expected = hex::decode(case["hex"].as_str().unwrap()).unwrap();
            let actual = super::text_component(case["text"].as_str().unwrap());
            assert_eq!(actual, expected, "official component: {}", case["name"]);
        }
    }

    #[test]
    fn r111_packet_component_boundaries_match_official_codecs() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/literal_components_26_3.json"
        )).unwrap();
        for case in fixture["packet_cases"].as_array().unwrap() {
            let actual = match case["name"].as_str().unwrap() {
                "server_data" => super::encode_server_data("hello", None),
                "title" => super::encode_title_text("hello"),
                "tab_list" => super::encode_tab_list("H", "F"),
                // Unlike a Component, SystemChat has its own overlay field.
                "system_chat" => crate::client_info::encode_system_chat("hello", true),
                name => panic!("unhandled official packet fixture {name}"),
            };
            assert_eq!(actual, hex::decode(case["hex"].as_str().unwrap()).unwrap(),
                "official packet: {}", case["name"]);
        }
    }
}

/// CB 108 `set_objective` (from `ClientboundSetObjectivePacket.write`):
/// `[utf objectiveName][u8 method][if method 0|2: Component displayName
/// [varint renderType][optional NumberFormat]]`.
///
/// `method`: 0 ADD, 1 REMOVE (only the name is written), 2 CHANGE.
/// `renderType`: 0 INTEGER, 1 HEARTS (`writeEnum` = varint ordinal).
/// The optional NumberFormat is always written empty (one `0x00` byte) —
/// vanilla sends the objective's own format, which we never set.
pub fn encode_set_objective(name: &str, method: u8, display: &str, render_type: u32) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, name);
    out.push(method);
    if method == 0 || method == 2 {
        out.extend_from_slice(&text_component(display));
        p::write_varint(&mut out, render_type);
        out.push(0); // Optional<NumberFormat> = empty
    }
    out
}

/// CB 112 `set_score` (from `ClientboundSetScorePacket` STREAM_CODEC):
/// `[utf owner][utf objectiveName][varint score]
///  [optional Component display][optional NumberFormat]`.
///
/// Both optionals are written empty (`0x00`) — the probe-friendly minimal form.
pub fn encode_set_score(owner: &str, objective: &str, score: i32) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, owner);
    p::write_string(&mut out, objective);
    p::write_varint(&mut out, score as u32);
    out.push(0); // no display Component
    out.push(0); // no NumberFormat
    out
}

/// CB 100 `set_display_objective` (from `ClientboundSetDisplayObjectivePacket.write`):
/// `[varint slot id][utf objectiveName]` (empty name clears the slot).
///
/// `DisplaySlot` ids: 0 LIST, 1 SIDEBAR, 2 BELOW_NAME, 3.. TEAM_*.
pub fn encode_set_display_objective(slot: u32, objective_name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, slot);
    p::write_string(&mut out, objective_name);
    out
}

/// CB 116 `set_title_text` / CB 114 `set_subtitle_text` /
/// CB 89 `set_action_bar_text` — all three carry exactly one Component; the
/// packet id is chosen by the caller.
pub fn encode_title_text(text: &str) -> Vec<u8> {
    text_component(text)
}

/// CB 117 `set_titles_animation` (from `ClientboundSetTitlesAnimationPacket.write`):
/// `[i32 fadeIn][i32 stay][i32 fadeOut]` (ticks).
pub fn encode_titles_animation(fade_in: i32, stay: i32, fade_out: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&fade_in.to_be_bytes());
    out.extend_from_slice(&stay.to_be_bytes());
    out.extend_from_slice(&fade_out.to_be_bytes());
    out
}

// ---------------------------------------------------------------- E111 ----

/// CB 136 `update_recipes` (26.3 form — from `ClientboundUpdateRecipesPacket`):
/// `[varint itemSetCount] + entries{Identifier key, list<ItemStack>}`
/// + `[varint stonecutterEntryCount] + entries{Ingredient, SlotDisplay}`.
///
/// The minimal legal form carries an **empty item-set map and an empty
/// stonecutter set** (`0x00 0x00`): every `RecipePropertySet` on the client
/// becomes empty (furnace/stonecutter input hints), which is legal and keeps
/// the T2 client from stalling on a packet we cannot fully build yet. The
/// full sets need a `RecipePropertySet` dump per input slot — future work.
pub fn encode_update_recipes_minimal() -> Vec<u8> {
    vec![0, 0]
}

/// CB 77 `recipe_book_settings` (from `stats/RecipeBookSettings.STREAM_CODEC`):
/// four `TypeSettings` in fixed order (crafting, furnace, blast furnace,
/// smoker), each `[bool isGuiOpen][bool isFiltering]` — 8 bytes total.
pub fn encode_recipe_book_settings(
    crafting_open: bool,
    crafting_filter: bool,
    furnace_open: bool,
    furnace_filter: bool,
    blast_open: bool,
    blast_filter: bool,
    smoker_open: bool,
    smoker_filter: bool,
) -> Vec<u8> {
    let flags = [
        crafting_open,
        crafting_filter,
        furnace_open,
        furnace_filter,
        blast_open,
        blast_filter,
        smoker_open,
        smoker_filter,
    ];
    flags.iter().map(|&b| b as u8).collect()
}

/// CB 76 `recipe_book_remove` (from `ClientboundRecipeBookRemovePacket`):
/// `[varint count][varint RecipeDisplayId index]×count`.
pub fn encode_recipe_book_remove(indices: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 3 * indices.len());
    p::write_varint(&mut out, indices.len() as u32);
    for &index in indices {
        p::write_varint(&mut out, index);
    }
    out
}

/// CB 133 `update_advancements` display payload (from
/// `DisplayInfo.serializeToNetwork`): `[Component title][Component description]
///  [ItemStackTemplate icon][varint typeId][i32 flags][if flags&1: Identifier]`.
///
/// Field order matters: **title and description come before the icon**.
/// `ItemStackTemplate` = `[varint raw item registry id][varint count][varint 0][varint 0]`
/// (empty `DataComponentPatch` = two zero varints — same holder +1 rule as
/// E103's `encode_item_entity_data`).
/// `flags`: bit 0 = background present, bit 1 = showToast, bit 2 = hidden.
/// `typeId`: AdvancementType 0 TASK / 1 CHALLENGE / 2 GOAL.
pub struct AdvancementDisplay<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub icon_item_id: u32,
    pub icon_count: u32,
    pub frame: u32,
    pub background: Option<&'a str>,
    pub show_toast: bool,
    pub hidden: bool,
}

/// One `added` entry of CB 133: the holder (`id` + advancement value) with its
/// screen position, plus the progress map entries for that same id
/// (`criterion name` → obtained-at epoch millis, `None` = in progress).
pub struct AdvancementAdd<'a> {
    pub id: &'a str,
    pub parent: Option<&'a str>,
    pub display: Option<AdvancementDisplay<'a>>,
    pub x: f32,
    pub y: f32,
    /// `AdvancementRequirements` = `list<list<criterion name>>` (the wire form
    /// of `AdvancementRequirements.STREAM_CODEC`).
    pub requirements: &'a [&'a [&'a str]],
    pub progress: &'a [(&'a str, Option<i64>)],
}

fn write_identifier(out: &mut Vec<u8>, id: &str) {
    p::write_string(out, id);
}

/// CB 133 `update_advancements` (from `ClientboundUpdateAdvancementsPacket`):
/// `[bool shouldReset][list PositionedAdvancement][list Identifier removed]
///  [map Identifier → AdvancementProgress][bool showAdvancements]`.
pub fn encode_update_advancements(
    should_reset: bool,
    added: &[AdvancementAdd<'_>],
    removed: &[&str],
    show_advancements: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.push(if should_reset { 1 } else { 0 });
    // added: [varint count] + {holder, f32 x, f32 y}
    p::write_varint(&mut out, added.len() as u32);
    for entry in added {
        write_identifier(&mut out, entry.id);
        // Advancement value: [optional parent][optional display]
        // [requirements][bool sendsTelemetry].
        match entry.parent {
            Some(parent) => {
                out.push(1);
                write_identifier(&mut out, parent);
            }
            None => out.push(0),
        }
        match &entry.display {
            Some(d) => {
                out.push(1);
                let mut flags: i32 = 0;
                if d.background.is_some() {
                    flags |= 1;
                }
                if d.show_toast {
                    flags |= 2;
                }
                if d.hidden {
                    flags |= 4;
                }
                // DisplayInfo: title, description, icon, type, flags, background.
                out.extend_from_slice(&text_component(d.title));
                out.extend_from_slice(&text_component(d.description));
                p::write_varint(&mut out, d.icon_item_id);
                p::write_varint(&mut out, d.icon_count);
                p::write_varint(&mut out, 0); // added components
                p::write_varint(&mut out, 0); // removed components
                p::write_varint(&mut out, d.frame);
                out.extend_from_slice(&flags.to_be_bytes());
                if let Some(background) = d.background {
                    write_identifier(&mut out, background);
                }
            }
            None => out.push(0),
        }
        // AdvancementRequirements: list of lists of criterion names.
        p::write_varint(&mut out, entry.requirements.len() as u32);
        for group in entry.requirements {
            p::write_varint(&mut out, group.len() as u32);
            for criterion in *group {
                p::write_string(&mut out, criterion);
            }
        }
        out.push(0); // sendsTelemetryEvent = false
        out.extend_from_slice(&entry.x.to_be_bytes());
        out.extend_from_slice(&entry.y.to_be_bytes());
    }
    // removed: list of identifiers.
    p::write_varint(&mut out, removed.len() as u32);
    for id in removed {
        write_identifier(&mut out, id);
    }
    // progress: map id → {criterion → optional Instant (i64 epoch millis)}.
    let progress_total: usize = added.iter().map(|a| a.progress.len()).sum();
    p::write_varint(&mut out, progress_total as u32);
    for entry in added {
        if entry.progress.is_empty() {
            continue;
        }
        write_identifier(&mut out, entry.id);
        p::write_varint(&mut out, entry.progress.len() as u32);
        for (criterion, obtained) in entry.progress {
            p::write_string(&mut out, criterion);
            match obtained {
                Some(millis) => {
                    out.push(1);
                    out.extend_from_slice(&millis.to_be_bytes());
                }
                None => out.push(0),
            }
        }
    }
    out.push(if show_advancements { 1 } else { 0 });
    out
}

/// CB 87 `select_advancements_tab` (from `ClientboundSelectAdvancementsTabPacket`):
/// `[nullable Identifier]` — `bool present + Identifier`, `false` closes the UI.
pub fn encode_select_advancements_tab(tab: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    match tab {
        Some(tab) => {
            out.push(1);
            write_identifier(&mut out, tab);
        }
        None => out.push(0),
    }
    out
}

// ---------------------------------------------------------------- E112 ----

/// CB 16 `commands` node flags (from `ClientboundCommandsPacket`):
/// bits 0-1 = type (0 root / 1 literal / 2 argument), bit 2 = executable,
/// bit 3 = redirect present, bit 4 = suggestion provider present,
/// bit 5 = restricted (needs permissions).
pub const NODE_FLAG_EXECUTABLE: u8 = 4;
pub const NODE_FLAG_REDIRECT: u8 = 8;
pub const NODE_FLAG_RESTRICTED: u8 = 32;

/// CB 16 `commands` (from `ClientboundCommandsPacket`):
/// `[varint entry count] + entries + [varint rootIndex]`, where an entry is
/// `[u8 flags][varint childCount][varint childIdx]×n [varint redirect if flag 8]
/// [payload]` and a literal payload is `[utf name]`.
///
/// This builds the pragmatic two-level tree: one root node with every
/// registered command as an executable literal child (the `commands_data`
/// registry). Argument nodes are future work — the T2 client parses the tree
/// fine and tab-completion goes through our own SB 15 suggestions anyway.
/// `restricted` is set for permission ordinal >= 1.
pub fn encode_commands_tree(commands: &[(&str, u8)]) -> Vec<u8> {
    let node_count = 1 + commands.len();
    let mut out = Vec::with_capacity(64 + commands.len() * 12);
    p::write_varint(&mut out, node_count as u32);
    // Node 0: root (type 0), no flags, children = 1..=commands.len().
    out.push(0);
    p::write_varint(&mut out, commands.len() as u32);
    for i in 1..=commands.len() {
        p::write_varint(&mut out, i as u32);
    }
    // Nodes 1..: one executable literal per command.
    for (name, permission) in commands {
        let mut flags = 1 | NODE_FLAG_EXECUTABLE; // literal + executable
        if *permission >= 1 {
            flags |= NODE_FLAG_RESTRICTED;
        }
        out.push(flags);
        p::write_varint(&mut out, 0); // no children
        p::write_string(&mut out, name);
    }
    p::write_varint(&mut out, 0); // rootIndex
    out
}

/// Minimal session command graph: allowed roots and a greedy argument tail.
/// The server remains authoritative for argument validation and permissions.
pub fn encode_session_commands(commands: &[&str]) -> Vec<u8> {
    let count = commands.len();
    let mut out = Vec::new();
    p::write_varint(&mut out, (1 + count * 2) as u32);
    out.push(0);
    p::write_varint(&mut out, count as u32);
    for index in 0..count { p::write_varint(&mut out, (index + 1) as u32); }
    for (index, name) in commands.iter().enumerate() {
        out.push(1 | NODE_FLAG_EXECUTABLE);
        p::write_varint(&mut out, 1);
        p::write_varint(&mut out, (count + index + 1) as u32);
        p::write_string(&mut out, name);
    }
    for _ in commands {
        out.push(2 | NODE_FLAG_EXECUTABLE | 16);
        p::write_varint(&mut out, 0);
        p::write_string(&mut out, "arguments");
        p::write_varint(&mut out, 5); // ArgumentTypeInfos: brigadier:string
        p::write_varint(&mut out, 2); // StringType.GREEDY_PHRASE
        p::write_string(&mut out, "minecraft:ask_server");
    }
    p::write_varint(&mut out, 0);
    out
}

/// CB 40 `game_rule_values` (from `ClientboundGameRuleValuesPacket`):
/// `[varint count] + {Identifier key, utf value}×count` — the key is the plain
/// GAME_RULE registry identifier, the value its serialized string form.
pub fn encode_game_rule_values(rules: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + rules.len() * 24);
    p::write_varint(&mut out, rules.len() as u32);
    for (key, value) in rules {
        write_identifier(&mut out, key);
        p::write_string(&mut out, value);
    }
    out
}

/// Bounded varint reader for untrusted serverbound payloads. Returns `None`
/// instead of panicking on a truncated or oversized varint.
fn read_varint_bounded(buf: &[u8], off: &mut usize) -> Option<u32> {
    let mut result: u32 = 0;
    let mut shift = 0;
    for _ in 0..5 {
        let byte = *buf.get(*off)?;
        *off += 1;
        result |= ((byte & 0x7f) as u32) << shift;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

/// SB 58 `set_game_rule` (from `ServerboundSetGameRulePacket`):
/// `[varint count] {Identifier key, utf8 value}×count` — the same map layout
/// as CB 40, serverbound. Malformed or truncated payloads decode to an empty
/// list so the caller can drop them without panicking.
pub fn decode_set_game_rule(payload: &[u8]) -> Vec<(String, String)> {
    let mut off = 0usize;
    let Some(count) = read_varint_bounded(payload, &mut off) else {
        return Vec::new();
    };
    // Cap the entry count: a hostile payload must not make us allocate
    // unboundedly before the per-entry bounds checks reject it.
    let mut out = Vec::with_capacity(count.min(128) as usize);
    for _ in 0..count {
        let key = match p::read_string_bounded(payload, &mut off, 4096, 4096) {
            Some(key) => key,
            None => return Vec::new(),
        };
        let value = match p::read_string_bounded(payload, &mut off, 4096, 4096) {
            Some(value) => value,
            None => return Vec::new(),
        };
        out.push((key, value));
    }
    out
}

// ---------------------------------------------------------------- E113 ----

/// CB 0 `bundle_delimiter` — an empty payload; it only closes a bundle group
/// (everything written after the previous delimiter is flushed as one batch).
pub fn encode_bundle_delimiter() -> Vec<u8> {
    Vec::new()
}

/// CB 21 `cookie_request` (from `ClientboundCookieRequestPacket`):
/// `[Identifier key]`.
pub fn encode_cookie_request(key: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write_identifier(&mut out, key);
    out
}

/// CB 24 `custom_payload` gameplay form (from `CustomPacketPayload`):
/// `[Identifier channel][channel-specific data]`. The only vanilla gameplay
/// channel is `minecraft:brand`, whose payload is `[utf brand]`.
pub fn encode_custom_payload_brand(brand: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write_identifier(&mut out, "minecraft:brand");
    p::write_string(&mut out, brand);
    out
}

/// CB 32 `disconnect` (from `ClientboundDisconnectPacket`):
/// one `Component reason` (E93 NBT form).
pub fn encode_disconnect(reason: &str) -> Vec<u8> {
    text_component(reason)
}

/// CB 32 disconnect with a translatable Component reason, used for vanilla
/// disconnect keys. Keep `encode_disconnect`'s literal-component semantics for
/// existing callers.
pub fn encode_translatable_disconnect(translation_key: &str) -> Vec<u8> {
    let mut component = crate::nbt::Compound::new();
    component.put_string("translate", translation_key);
    crate::nbt::to_bytes_unnamed(&component)
}

#[cfg(test)]
mod translatable_disconnect_tests {
    use super::{encode_disconnect, encode_translatable_disconnect};

    #[test]
    fn invalid_movement_reason_is_a_translatable_component() {
        let key = "multiplayer.disconnect.invalid_player_movement";
        let payload = encode_translatable_disconnect(key);
        let component = crate::nbt::from_bytes_unnamed(&payload).unwrap();
        assert_eq!(component.get_string_or("translate", ""), key);
        assert_eq!(payload[0], crate::nbt::TAG_COMPOUND);

        // Existing helper keeps emitting a literal component for its callers.
        assert_eq!(encode_disconnect(key)[0], crate::nbt::TAG_STRING);
    }
}

/// CB 62 `ping` (from `ClientboundPingPacket`): `[i32 id]`.
pub fn encode_ping(id: i32) -> Vec<u8> {
    id.to_be_bytes().to_vec()
}

/// CB 59 `open_book` (from `ClientboundOpenBookPacket`):
/// `[varint hand]` — 0 mainhand / 1 offhand (`InteractionHand` idMapper).
pub fn encode_open_book(hand: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(1);
    p::write_varint(&mut out, hand);
    out
}

/// One equipment slot for CB 104. `slot` is the `EquipmentSlot` ordinal
/// (0 MAINHAND, 1 OFFHAND, 2 FEET, 3 LEGS, 4 CHEST, 5 HEAD).
pub struct EquipmentSlot<'a> {
    pub slot: u8,
    /// `None` = an empty stack (wire: a bare `varint 0` count).
    pub item: Option<(&'a str, u32)>, // (name, registry id)
    pub count: u32,
}

/// CB 104 `set_equipment` (from `ClientboundSetEquipmentPacket.write`):
/// `[varint entity] + {u8 slotId (| 0x80 when more follow), ItemStack
/// OPTIONAL_STREAM_CODEC}×n`.
///
/// A stack is `[varint count][varint raw item registry id][varint 0][varint 0]`
/// (official raw Item.STREAM_CODEC rule); an empty stack is just `[varint 0]`.
pub fn encode_set_equipment(entity: u32, slots: &[EquipmentSlot<'_>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + slots.len() * 8);
    p::write_varint(&mut out, entity);
    let last = slots.len().saturating_sub(1);
    for (i, entry) in slots.iter().enumerate() {
        let continue_mask = if i != last { 0x80u8 } else { 0u8 };
        out.push(entry.slot | continue_mask);
        match entry.item {
            Some((_, item_id)) => {
                crate::inventory::write_stack(&mut out,&crate::inventory::Stack::of(item_id,entry.count));
            }
            None => p::write_varint(&mut out, 0), // empty stack
        }
    }
    out
}

/// CB 52 `map_item_data` (from `ClientboundMapItemDataPacket`):
/// `[varint mapId][u8 scale][bool locked][optional list<MapDecoration>]
///  [optional MapPatch]`.
///
/// Decorations are sent empty (`0x00`); the patch is
/// `[u8 width][u8 height][u8 startX][u8 startY][varint len + colors]`,
/// and an absent patch is a bare `0x00`.
pub fn encode_map_item_data(
    map_id: u32,
    scale: u8,
    locked: bool,
    patch: Option<(u8, u8, u8, u8, &[u8])>, // (width, height, startX, startY, colors)
) -> Vec<u8> {
    encode_map_item_data_with_decorations(map_id, scale, locked, None, patch)
}

/// Encodes optional replacement decorations and an independent pixel patch.
pub fn encode_map_item_data_with_decorations(
    map_id: u32, scale: u8, locked: bool, decorations: Option<&[crate::maps::MapDecoration]>,
    patch: Option<(u8, u8, u8, u8, &[u8])>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, map_id);
    out.push(scale);
    out.push(if locked { 1 } else { 0 });
    if let Some(decorations) = decorations {
        out.push(1);
        p::write_varint(&mut out, decorations.len() as u32);
        for marker in decorations {
            p::write_varint(&mut out, marker.kind);
            out.extend_from_slice(&[marker.x as u8, marker.y as u8, marker.rotation & 15, 0]);
        }
    } else { out.push(0); }
    match patch {
        Some((width, height, start_x, start_y, colors)) => {
            out.push(width);
            out.push(height);
            out.push(start_x);
            out.push(start_y);
            p::write_varint(&mut out, colors.len() as u32);
            out.extend_from_slice(colors);
        }
        None => out.push(0),
    }
    out
}

// ---------------------------------------------------------------- E114 ----

/// CB 134 `update_attributes` modifier (from `AttributeSnapshot
/// MODIFIER_STREAM_CODEC`): `[Identifier id][f64 amount][varint operation]`
/// (`Operation`: 0 add_value / 1 add_multiplied_base / 2 add_multiplied_total).
pub struct AttributeModifierWire<'a> {
    pub id: &'a str,
    pub amount: f64,
    pub operation: u32,
}

/// One CB 134 attribute snapshot: `[Attribute holder][f64 base]
/// [list modifiers]`. `attribute_id` is the raw ATTRIBUTE registry id.
pub struct AttributeSnapshotWire<'a> {
    pub attribute_id: u32,
    pub base: f64,
    pub modifiers: &'a [AttributeModifierWire<'a>],
}

/// CB 134 `update_attributes` (from `ClientboundUpdateAttributesPacket`):
/// `[varint entityId][list(≤128) snapshots]`.
/// `attribute_id` is the raw ATTRIBUTE registry id; Attribute.STREAM_CODEC
/// uses `ByteBufCodecs.holderRegistry`, which writes `IdMap.getIdOrThrow`.
pub fn encode_update_attributes(
    entity: u32,
    snapshots: &[AttributeSnapshotWire<'_>],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    p::write_varint(&mut out, entity);
    p::write_varint(&mut out, snapshots.len() as u32);
    for snapshot in snapshots {
        p::write_varint(&mut out, snapshot.attribute_id);
        out.extend_from_slice(&snapshot.base.to_be_bytes());
        p::write_varint(&mut out, snapshot.modifiers.len() as u32);
        for modifier in snapshot.modifiers {
            write_identifier(&mut out, modifier.id);
            out.extend_from_slice(&modifier.amount.to_be_bytes());
            p::write_varint(&mut out, modifier.operation);
        }
    }
    out
}

/// CB 135 `update_mob_effect` (from `ClientboundUpdateMobEffectPacket`):
/// `[varint entityId][MobEffect holder][varint amplifier][varint duration]
///  [u8 flags]` — flags bit0 ambient / bit1 visible particles / bit2 show
/// icon / bit8-blend (bit3). `effect_registry_id` is the raw MOB_EFFECT
/// registry id; MobEffect.STREAM_CODEC also uses `holderRegistry`.
pub fn encode_update_mob_effect(
    entity: u32,
    effect_registry_id: u32,
    amplifier: u32,
    duration_ticks: u32,
    flags: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    p::write_varint(&mut out, entity);
    p::write_varint(&mut out, effect_registry_id);
    p::write_varint(&mut out, amplifier);
    p::write_varint(&mut out, duration_ticks);
    out.push(flags);
    out
}

/// CB 79 `remove_mob_effect`: `[varint entityId][MobEffect holder]`.
pub fn encode_remove_mob_effect(entity: u32, effect_registry_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    p::write_varint(&mut out, entity);
    p::write_varint(&mut out, effect_registry_id);
    out
}

/// CB 109 `set_passengers` (from `ClientboundSetPassengersPacket`):
/// `[varint vehicle][varint[] passenger ids]`.
pub fn encode_set_passengers(vehicle: u32, passengers: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + passengers.len() * 2);
    p::write_varint(&mut out, vehicle);
    p::write_varint(&mut out, passengers.len() as u32);
    for &passenger in passengers {
        p::write_varint(&mut out, passenger);
    }
    out
}

/// CB 102 `set_entity_link` (from `ClientboundSetEntityLinkPacket`):
/// `[i32 sourceId][i32 destId]` — bare ints, 0 clears the link.
pub fn encode_set_entity_link(source: u32, dest: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&(source as i32).to_be_bytes());
    out.extend_from_slice(&(dest as i32).to_be_bytes());
    out
}

/// E114: `LpVec3.write` — the low-precision motion vector from
/// `network/LpVec3.java`. Zero writes a single `0x00`; otherwise a 48-bit
/// buffer (8+8+32 bytes) packs three 15-bit quantised components plus
/// markers, with an optional trailing scale varint.
pub(crate) fn write_lp_vec3(out: &mut Vec<u8>, x: f64, y: f64, z: f64) {
    const MAX_QUANTIZED: f64 = 32766.0;
    const ABS_MAX: f64 = 1.7179869183e10;
    let sanitize = |v: f64| -> f64 {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(-ABS_MAX, ABS_MAX)
        }
    };
    let x = sanitize(x);
    let y = sanitize(y);
    let z = sanitize(z);
    let chessboard = x.abs().max(y.abs()).max(z.abs());
    if chessboard < 3.051944088384301e-5 {
        out.push(0);
        return;
    }
    let scale = chessboard.ceil() as i64;
    let is_partial = (scale & 3) != scale;
    let markers = if is_partial { (scale & 3) | 4 } else { scale };
    let pack = |v: f64| -> i64 { ((v * 0.5 + 0.5) * MAX_QUANTIZED).round() as i64 };
    let xn = pack(x / scale as f64) << 3;
    let yn = pack(y / scale as f64) << 18;
    let zn = pack(z / scale as f64) << 33;
    let buffer = markers | xn | yn | zn;
    out.push((buffer & 0xFF) as u8);
    out.push(((buffer >> 8) & 0xFF) as u8);
    out.extend_from_slice(&((buffer >> 16) as i32).to_be_bytes());
    if is_partial {
        p::write_varint(out, (scale >> 2) as u32);
    }
}

/// E122: `read_lp_vec3` —— `LpVec3.read` 的逐行对照实现（SB 26 `interact`
/// 的 location 字段也走这条码）。
///
/// 关键细节（`LpVec3.java:26-41`）：**首字节 0 = 零向量，整段只有 1 字节**；
/// 否则再读 1 字节 + 4 字节 BE 组成 48 位 buffer，`lowest & 4` 时追加
/// `scale >> 2` 的 varint。返回 `None` = 缓冲区不足（畸形包）。
pub(crate) fn read_lp_vec3(buf: &[u8], off: &mut usize) -> Option<(f64, f64, f64)> {
    let lowest = *buf.get(*off)?;
    *off += 1;
    if lowest == 0 {
        return Some((0.0, 0.0, 0.0));
    }
    let middle = *buf.get(*off)? as i64;
    let highest = u32::from_be_bytes([
        *buf.get(*off + 1)?,
        *buf.get(*off + 2)?,
        *buf.get(*off + 3)?,
        *buf.get(*off + 4)?,
    ]) as i64;
    *off += 5;
    let buffer = (highest << 16) | (middle << 8) | (lowest as i64);
    let mut scale = (lowest & 3) as i64;
    if lowest & 4 == 4 {
        scale |= (p::read_varint(buf, off) as i64) << 2;
    }
    let unpack = |v: i64| -> f64 {
        ((v & 32767).min(32766) as f64 * 2.0 / 32766.0) - 1.0
    };
    Some((
        unpack(buffer >> 3) * scale as f64,
        unpack(buffer >> 18) * scale as f64,
        unpack(buffer >> 33) * scale as f64,
    ))
}

/// CB 103 `set_entity_motion` (from `ClientboundSetEntityMotionPacket`):/// `[varint entityId][LpVec3 motion]`.
pub fn encode_set_entity_motion(entity: u32, motion: (f64, f64, f64)) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    p::write_varint(&mut out, entity);
    write_lp_vec3(&mut out, motion.0, motion.1, motion.2);
    out
}

/// CB 128 `teleport_entity` (from `ClientboundTeleportEntityPacket`):
/// `[varint entityId][f64×3 pos][f64×3 velocity][f32 yRot][f32 xRot]
///  [i32 relatives bitmask][bool onGround]`.
pub fn encode_teleport_entity(
    entity: u32,
    pos: (f64, f64, f64),
    velocity: (f64, f64, f64),
    y_rot: f32,
    x_rot: f32,
    relatives_mask: u32,
    on_ground: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(56);
    p::write_varint(&mut out, entity);
    for v in [pos.0, pos.1, pos.2] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    for v in [velocity.0, velocity.1, velocity.2] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&y_rot.to_be_bytes());
    out.extend_from_slice(&x_rot.to_be_bytes());
    out.extend_from_slice(&relatives_mask.to_be_bytes());
    out.push(if on_ground { 1 } else { 0 });
    out
}

// ---------------------------------------------------------------- E115 ----

/// CB 96 `set_chunk_cache_center`: `[varint chunkX][varint chunkZ]`.
pub fn encode_set_chunk_cache_center(chunk_x: u32, chunk_z: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    p::write_varint(&mut out, chunk_x);
    p::write_varint(&mut out, chunk_z);
    out
}

/// CB 97 `set_chunk_cache_radius`: `[varint radius]`.
pub fn encode_set_chunk_cache_radius(radius: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, radius);
    out
}

/// CB 113 `set_simulation_distance`: `[varint distance]`.
pub fn encode_set_simulation_distance(distance: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, distance);
    out
}

/// CB 95 `set_camera`: `[varint cameraId]` (0 = back to first-person).
pub fn encode_set_camera(entity: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, entity);
    out
}

/// CB 130 `ticking_state`: `[f32 tickRate][bool frozen]`.
pub fn encode_ticking_state(tick_rate: f32, frozen: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.extend_from_slice(&tick_rate.to_be_bytes());
    out.push(if frozen { 1 } else { 0 });
    out
}

/// CB 131 `ticking_step`: `[varint steps]`.
pub fn encode_ticking_step(steps: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, steps);
    out
}

/// CB 22 `cooldown`: `[Identifier group][varint duration]` (0 = clear).
pub fn encode_cooldown(group: &str, duration: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_identifier(&mut out, group);
    p::write_varint(&mut out, duration);
    out
}

/// CB 121 `stop_sound` (from `ClientboundStopSoundPacket.write`):
/// `[u8 flags]` with flags bit0 = source present, bit1 = name present;
/// optional `[varint source][Identifier name]`.
pub fn encode_stop_sound(source: Option<u32>, name: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    let flags = (source.is_some() as u8) | ((name.is_some() as u8) << 1);
    out.push(flags);
    if let Some(source) = source {
        p::write_varint(&mut out, source);
    }
    if let Some(name) = name {
        write_identifier(&mut out, name);
    }
    out
}

/// CB 125 `tab_list`: `[Component header][Component footer]`.
pub fn encode_tab_list(header: &str, footer: &str) -> Vec<u8> {
    let mut out = text_component(header);
    out.extend_from_slice(&text_component(footer));
    out
}

/// CB 14 `clear_titles`: `[bool reset]`.
pub fn encode_clear_titles(reset: bool) -> Vec<u8> {
    vec![if reset { 1 } else { 0 }]
}

/// CB 122 `store_cookie`: `[Identifier key][varint len + payload]`.
pub fn encode_store_cookie(key: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    write_identifier(&mut out, key);
    p::write_varint(&mut out, payload.len() as u32);
    out.extend_from_slice(payload);
    out
}

/// CB 132 `transfer`: `[utf host][varint port]`.
pub fn encode_transfer(host: &str, port: u32) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, host);
    p::write_varint(&mut out, port);
    out
}

/// CB 65 `player_abilities`: `[u8 flags][f32 flyingSpeed][f32 walkingSpeed]`
/// — flags bit0 invulnerable / bit1 flying / bit2 canFly / bit3 instabuild.
pub fn encode_player_abilities(
    invulnerable: bool,
    flying: bool,
    can_fly: bool,
    instabuild: bool,
    flying_speed: f32,
    walking_speed: f32,
) -> Vec<u8> {
    let mut flags = 0u8;
    if invulnerable {
        flags |= 1;
    }
    if flying {
        flags |= 2;
    }
    if can_fly {
        flags |= 4;
    }
    if instabuild {
        flags |= 8;
    }
    let mut out = Vec::with_capacity(9);
    out.push(flags);
    out.extend_from_slice(&flying_speed.to_be_bytes());
    out.extend_from_slice(&walking_speed.to_be_bytes());
    out
}

/// CB 61 `open_sign_editor`: `[i64 BlockPos][varint slot]`
/// (`SignTextSlot`: 0 back / 1 front).
pub fn encode_open_sign_editor(pos: (i32, i32, i32), slot: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    out.extend_from_slice(&crate::block_interaction::pack_block_pos(pos).to_be_bytes());
    p::write_varint(&mut out, slot);
    out
}

/// CB 123 `swing_animation`: `[varint entityId][varint hand]
/// [varint swingAnimationType]` (`SwingAnimationType`: 0 none / 1 whack /
/// 2 stab).
pub fn encode_swing_animation(entity: u32, hand: u32, animation: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    p::write_varint(&mut out, entity);
    p::write_varint(&mut out, hand);
    p::write_varint(&mut out, animation);
    out
}

/// CB 70 `player_info_remove`: `[varint count][u128 uuid]×n`.
pub fn encode_player_info_remove(uuids: &[u128]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + uuids.len() * 16);
    p::write_varint(&mut out, uuids.len() as u32);
    for &uuid in uuids {
        out.extend_from_slice(&uuid.to_be_bytes());
    }
    out
}

/// E115: `Mth.floor(yRot * 256 / 360)` — the entity-rotation byte quantiser.
fn pack_rot_byte(rot: f32) -> i8 {
    (rot * 256.0 / 360.0).floor() as i8
}

/// CB 57 `move_entity_rot`: `[varint entityId][bool onGround]
/// [i8 yRot][i8 xRot]` (angles = `Mth.byteToDegree` quantised).
pub fn encode_move_entity_rot(
    entity: u32,
    on_ground: bool,
    y_rot: f32,
    x_rot: f32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    p::write_varint(&mut out, entity);
    out.push(if on_ground { 1 } else { 0 });
    out.push(pack_rot_byte(y_rot) as u8);
    out.push(pack_rot_byte(x_rot) as u8);
    out
}

/// CB 55 `move_entity_pos_rot` (from `ClientboundMoveEntityPacket.PosRot`):
/// `[varint entityId][varint packed onGround/stepCount][VecDelta wire]
///  [i8 yRot][i8 xRot]`.
pub fn encode_move_entity_pos_rot(
    entity: u32,
    on_ground: bool,
    base: (f64, f64, f64),
    target: (f64, f64, f64),
    step_count: u32,
    y_rot: f32,
    x_rot: f32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    p::write_varint(&mut out, entity);
    p::write_varint(
        &mut out,
        crate::movement_packets::pack_properties(on_ground, step_count),
    );
    let base = crate::core::Vec3::new(base.0, base.1, base.2);
    let target = crate::core::Vec3::new(target.0, target.1, target.2);
    if let Some(deltas) = crate::movement_packets::AxisDeltas::from_base_to(&base, &target) {
        out.extend_from_slice(&crate::movement_packets::encode_vec_delta_wire(&deltas, None));
    }
    out.push(pack_rot_byte(y_rot) as u8);
    out.push(pack_rot_byte(x_rot) as u8);
    out
}

/// CB 63 `pong_response`: `[i32 id]`.
pub fn encode_pong_response(id: i32) -> Vec<u8> {
    id.to_be_bytes().to_vec()
}

/// CB 98 `set_cursor_item`: one ItemStack OPTIONAL_STREAM_CODEC
/// (empty = bare `varint 0`).
pub fn encode_set_cursor_item(item_registry_id: Option<u32>, count: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let stack = item_registry_id.map_or(crate::inventory::Stack::EMPTY, |id| crate::inventory::Stack::of(id,count));
    crate::inventory::write_stack(&mut out,&stack);
    out
}

// ---------------------------------------------------------------- E116 ----

/// CB 9 `boss_event` operation wire ids (from `OperationType` ordinal):
/// 0 ADD / 1 REMOVE / 2 UPDATE_PROGRESS / 3 UPDATE_NAME / 4 UPDATE_STYLE /
/// 5 UPDATE_PROPERTIES.
pub const BOSS_OP_ADD: u32 = 0;
pub const BOSS_OP_REMOVE: u32 = 1;

/// CB 9 `boss_event` (from `ClientboundBossEventPacket.write`):
/// `[u128 uuid][varint operation][operation payload]`.
/// ADD payload = `[Component name][f32 progress][varint color]
///  [varint overlay][u8 flags]` (flags bit0 darken / bit1 music / bit2 fog);
/// REMOVE payload = nothing. Colors: PINK0/BLUE1/RED2/GREEN3/YELLOW4/PURPLE5/
/// WHITE6; overlays: PROGRESS0/NOTCHED_6..20 1-4.
pub fn encode_boss_event_add(
    uuid: u128,
    name: &str,
    progress: f32,
    color: u32,
    overlay: u32,
    darken: bool,
    music: bool,
    fog: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(&uuid.to_be_bytes());
    p::write_varint(&mut out, BOSS_OP_ADD);
    out.extend_from_slice(&text_component(name));
    out.extend_from_slice(&progress.to_be_bytes());
    p::write_varint(&mut out, color);
    p::write_varint(&mut out, overlay);
    let mut flags = 0u8;
    if darken {
        flags |= 1;
    }
    if music {
        flags |= 2;
    }
    if fog {
        flags |= 4;
    }
    out.push(flags);
    out
}

/// CB 9 `boss_event` REMOVE variant: `[u128 uuid][varint 1]`.
pub fn encode_boss_event_remove(uuid: u128) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    out.extend_from_slice(&uuid.to_be_bytes());
    p::write_varint(&mut out, BOSS_OP_REMOVE);
    out
}

/// CB 3 `award_stats`: `[varint count] +
/// {varint statTypeRegistryId, varint statRegistryId, varint value}×n`.
/// Both registry ids are raw `IdMap` ids from `Stat.STREAM_CODEC`'s
/// `StatType.STREAM_CODEC` dispatch; values use VarInt. An empty map is legal.
pub fn encode_award_stats(stats: &[(u32, u32, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + stats.len() * 6);
    p::write_varint(&mut out, stats.len() as u32);
    for (stat_type, stat, value) in stats {
        p::write_varint(&mut out, *stat_type);
        p::write_varint(&mut out, *stat);
        p::write_varint(&mut out, *value);
    }
    out
}

/// CB 126 `tag_query`: `[varint transactionId][NBT tag]` — the tag uses the
/// E93 component convention (TAG_String + 1-byte overlay).
pub fn encode_tag_query(transaction_id: u32, tag: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + tag.len());
    p::write_varint(&mut out, transaction_id);
    out.push(crate::nbt::TAG_STRING);
    crate::nbt::write_java_utf(&mut out, tag);
    out.push(0); // overlay
    out
}

/// CB 72 `player_look_at`: `[varint fromAnchor][f64×3 x/y/z][bool atEntity]
///  [if atEntity: varint entity][varint toAnchor]`.
pub fn encode_player_look_at(
    from_anchor: u32,
    pos: (f64, f64, f64),
    at_entity: Option<(u32, u32)>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(28);
    p::write_varint(&mut out, from_anchor);
    out.extend_from_slice(&pos.0.to_be_bytes());
    out.extend_from_slice(&pos.1.to_be_bytes());
    out.extend_from_slice(&pos.2.to_be_bytes());
    match at_entity {
        Some((entity, to_anchor)) => {
            out.push(1);
            p::write_varint(&mut out, entity);
            p::write_varint(&mut out, to_anchor);
        }
        None => out.push(0),
    }
    out
}

/// CB 82 `resource_pack_push`: `[u128 uuid][utf url][utf hash][bool required]
///  [optional Component prompt]`.
pub fn encode_resource_pack_push(uuid: u128, url: &str, hash: &str, required: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + url.len());
    out.extend_from_slice(&uuid.to_be_bytes());
    p::write_string(&mut out, url);
    p::write_string(&mut out, hash);
    out.push(if required { 1 } else { 0 });
    out.push(0); // prompt = empty optional
    out
}

/// CB 81 `resource_pack_pop`: `[optional u128 uuid]` (`bool + uuid`).
pub fn encode_resource_pack_pop(uuid: Option<u128>) -> Vec<u8> {
    let mut out = Vec::new();
    match uuid {
        Some(id) => {
            out.push(1);
            out.extend_from_slice(&id.to_be_bytes());
        }
        None => out.push(0),
    }
    out
}

/// CB 23 `custom_chat_completions`: `[varint action][varint count][utf]×n`
/// (`Action`: 0 ADD / 1 REMOVE / 2 RESET).
pub fn encode_custom_chat_completions(action: u32, entries: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, action);
    p::write_varint(&mut out, entries.len() as u32);
    for entry in entries {
        p::write_string(&mut out, entry);
    }
    out
}

/// CB 31 `delete_chat`: one `MessageSignature.Packed` — the indexed form is
/// `[varint id + 1]` (0 = full-signature marker, unused by this server).
pub fn encode_delete_chat(signature_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(3);
    p::write_varint(&mut out, signature_id.wrapping_add(1));
    out
}

/// CB 67 `player_combat_end`: `[varint duration]`.
pub fn encode_player_combat_end(duration: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, duration);
    out
}

/// CB 68 `player_combat_enter`: empty payload.
pub fn encode_player_combat_enter() -> Vec<u8> {
    Vec::new()
}

/// CB 69 `player_combat_kill`: `[varint playerId][Component message]`.
pub fn encode_player_combat_kill(player: u32, message: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, player);
    out.extend_from_slice(&text_component(message));
    out
}

/// CB 38 `forget_level_chunk`: `[i64 ChunkPos.pack()]`
/// (`pack() = (z & 0xFFFFFFFF) << 32 | (x & 0xFFFFFFFF)`).
pub fn encode_forget_level_chunk(chunk_x: i32, chunk_z: i32) -> Vec<u8> {
    let packed = ((chunk_z as i64) << 32) | (chunk_x as i64 & 0xFFFF_FFFF);
    packed.to_be_bytes().to_vec()
}

/// CB 86 `section_blocks_update` (from `ClientboundSectionBlocksUpdatePacket`):
/// `[i64 sectionPos][varint count][varlong (stateId << 12) | packedRelativePos]×n`.
/// `section_pos` packs the same Y12/Z26/X26 layout shifted into section space.
pub fn encode_section_blocks_update(section_pos: i64, changes: &[(u16, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + changes.len() * 4);
    out.extend_from_slice(&section_pos.to_be_bytes());
    p::write_varint(&mut out, changes.len() as u32);
    for (packed_pos, state_id) in changes {
        let v = ((*state_id as i64) << 12) | (*packed_pos as i64 & 0xFFF);
        // varlong (two's-complement bit pattern through the varint64 writer,
        // matching vanilla's signed writeVarLong).
        p::write_varint64(&mut out, v as u64);
    }
    out
}

/// CB 111 `set_player_team` REMOVE (1): `[utf name][u8 method]` — no
/// parameters, no players. JOIN/LEAVE carry the player list instead.
pub fn encode_set_player_team_team_remove(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, name);
    out.push(1); // METHOD_REMOVE
    out
}

/// CB 111 `set_player_team` JOIN (3) / LEAVE (4): `[utf name][u8 method]
/// [varint count][utf player]×n`.
pub fn encode_set_player_team_members(method: u32, name: &str, players: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, name);
    out.push(method as u8);
    p::write_varint(&mut out, players.len() as u32);
    for player in players {
        p::write_string(&mut out, player);
    }
    out
}

// ---------------------------------------------------------------- E117 ----

/// CB 44 `initialize_border` (from `ClientboundInitializeBorderPacket.write`):
/// `[f64 centerX][f64 centerZ][f64 oldSize][f64 newSize][varlong lerpTime]
///  [varint absoluteMaxSize][varint warningBlocks][varint warningTime]`.
pub fn encode_initialize_border(
    center: (f64, f64),
    old_size: f64,
    new_size: f64,
    lerp_time: i64,
    absolute_max: u32,
    warning_blocks: u32,
    warning_time: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(44);
    out.extend_from_slice(&center.0.to_be_bytes());
    out.extend_from_slice(&center.1.to_be_bytes());
    out.extend_from_slice(&old_size.to_be_bytes());
    out.extend_from_slice(&new_size.to_be_bytes());
    p::write_varint64(&mut out, lerp_time as u64);
    p::write_varint(&mut out, absolute_max);
    p::write_varint(&mut out, warning_blocks);
    p::write_varint(&mut out, warning_time);
    out
}

/// CB 90 `set_border_center`: `[f64 centerX][f64 centerZ]`.
pub fn encode_set_border_center(center: (f64, f64)) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&center.0.to_be_bytes());
    out.extend_from_slice(&center.1.to_be_bytes());
    out
}

/// CB 92 `set_border_size`: `[f64 size]`.
pub fn encode_set_border_size(size: f64) -> Vec<u8> {
    size.to_be_bytes().to_vec()
}

/// CB 91 `set_border_lerp_size`: `[f64 oldSize][f64 newSize][varlong lerpTime]`.
pub fn encode_set_border_lerp_size(old_size: f64, new_size: f64, lerp_time: i64) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(&old_size.to_be_bytes());
    out.extend_from_slice(&new_size.to_be_bytes());
    p::write_varint64(&mut out, lerp_time as u64);
    out
}

/// CB 93 `set_border_warning_delay`: `[varint delay]`.
pub fn encode_set_border_warning_delay(delay: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, delay);
    out
}

/// CB 94 `set_border_warning_distance`: `[varint blocks]`.
pub fn encode_set_border_warning_distance(blocks: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, blocks);
    out
}

/// CB 74 `player_rotation`: `[f32 yRot][bool relativeY][f32 xRot]
/// [bool relativeX]`.
pub fn encode_player_rotation(y_rot: f32, relative_y: bool, x_rot: f32, relative_x: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    out.extend_from_slice(&y_rot.to_be_bytes());
    out.push(if relative_y { 1 } else { 0 });
    out.extend_from_slice(&x_rot.to_be_bytes());
    out.push(if relative_x { 1 } else { 0 });
    out
}

/// CB 43 `hurt_animation`: `[varint entityId][f32 yaw]`.
pub fn encode_hurt_animation(entity: u32, yaw: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(6);
    p::write_varint(&mut out, entity);
    out.extend_from_slice(&yaw.to_be_bytes());
    out
}

/// CB 42 `mount_screen_open`: `[varint containerId][varint inventoryColumns]
///  [i32 entityId]`.
pub fn encode_mount_screen_open(container_id: u32, columns: u32, entity: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, columns);
    out.extend_from_slice(&(entity as i32).to_be_bytes());
    out
}

/// CB 58 `move_vehicle` (from `PositionAndRotation.STREAM_CODEC`):
/// `[f64×3 pos][f32 yRot][f32 xRot]`.
pub fn encode_move_vehicle(pos: (f64, f64, f64), y_rot: f32, x_rot: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    for v in [pos.0, pos.1, pos.2] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&y_rot.to_be_bytes());
    out.extend_from_slice(&x_rot.to_be_bytes());
    out
}

/// One merchant trade for CB 53. Costs use the empty
/// `DataComponentExactPredicate` (a bare `varint 0`).
pub struct MerchantOfferWire {
    /// `(item registry id, count)` — cost A is mandatory, cost B optional.
    pub cost_a: (u32, u32),
    pub cost_b: Option<(u32, u32)>,
    /// `(result item registry id, count)`.
    pub result: (u32, u32),
    pub out_of_stock: bool,
    pub uses: u32,
    pub max_uses: u32,
    pub xp: u32,
    pub special_price_diff: u32,
    pub price_multiplier: f32,
    pub demand: u32,
}

fn write_item_cost(out: &mut Vec<u8>, item_id: u32, count: u32) {
    p::write_varint(out, item_id);
    p::write_varint(out, count);
    p::write_varint(out, 0); // empty DataComponentExactPredicate
}

/// CB 53 `merchant_offers` (from `ClientboundMerchantOffersPacket`):
/// `[varint containerId][list MerchantOffer][varint level][varint xp]
///  [bool showProgress][bool canRestock]`; offer = `[ItemCost A]
///  [ItemStack result][optional ItemCost B][bool outOfStock][i32 uses]
///  [i32 maxUses][i32 xp][i32 specialPriceDiff][f32 multiplier][i32 demand]`.
/// Note the field order: **result comes before cost B**.
pub fn encode_merchant_offers(
    container_id: u32,
    offers: &[MerchantOfferWire],
    villager_level: u32,
    villager_xp: u32,
    show_progress: bool,
    can_restock: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, offers.len() as u32);
    for offer in offers {
        write_item_cost(&mut out, offer.cost_a.0, offer.cost_a.1);
        // result ItemStack: count first (ItemStack, not ItemStackTemplate).
        p::write_varint(&mut out, offer.result.1);
        p::write_varint(&mut out, offer.result.0);
        p::write_varint(&mut out, 0);
        p::write_varint(&mut out, 0);
        match offer.cost_b {
            Some((id, count)) => {
                out.push(1);
                write_item_cost(&mut out, id, count);
            }
            None => out.push(0),
        }
        out.push(if offer.out_of_stock { 1 } else { 0 });
        out.extend_from_slice(&(offer.uses as i32).to_be_bytes());
        out.extend_from_slice(&(offer.max_uses as i32).to_be_bytes());
        out.extend_from_slice(&(offer.xp as i32).to_be_bytes());
        out.extend_from_slice(&(offer.special_price_diff as i32).to_be_bytes());
        out.extend_from_slice(&offer.price_multiplier.to_be_bytes());
        out.extend_from_slice(&(offer.demand as i32).to_be_bytes());
    }
    p::write_varint(&mut out, villager_level);
    p::write_varint(&mut out, villager_xp);
    out.push(if show_progress { 1 } else { 0 });
    out.push(if can_restock { 1 } else { 0 });
    out
}

// ---------------------------------------------------------------- E118 ----

/// CB 80 `reset_score`: `[utf owner][nullable utf objective]`.
pub fn encode_reset_score(owner: &str, objective: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, owner);
    match objective {
        Some(obj) => {
            out.push(1);
            p::write_string(&mut out, obj);
        }
        None => out.push(0),
    }
    out
}

/// CB 140 `server_links`: `[varint count] + {either type, utf link}×n`.
/// `either` = `[bool right]` — `false` picks the known-link-type side
/// (`varint typeId`), `true` the custom-component side.
pub fn encode_server_links(links: &[(u32, &str)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, links.len() as u32);
    for (type_id, link) in links {
        out.push(0); // left = known type
        p::write_varint(&mut out, *type_id);
        p::write_string(&mut out, link);
    }
    out
}

/// CB 139 `custom_report_details`: `[varint count]{utf key ≤128, utf value
/// ≤4096}×n` (max 32 entries).
pub fn encode_custom_report_details(details: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, details.len() as u32);
    for (key, value) in details {
        p::write_string(&mut out, key);
        p::write_string(&mut out, value);
    }
    out
}

/// CB 51 `low_disk_space_warning`: `StreamCodec.unit` — empty payload.
pub fn encode_low_disk_space_warning() -> Vec<u8> {
    Vec::new()
}

/// CB 83 `post_effects`: `[varint count][Identifier effect]×n`.
pub fn encode_post_effects(effects: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, effects.len() as u32);
    for effect in effects {
        write_identifier(&mut out, effect);
    }
    out
}

/// CB 138 `projectile_power`: `[varint id][f64 acceleration]`.
pub fn encode_projectile_power(entity: u32, acceleration: f64) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    p::write_varint(&mut out, entity);
    out.extend_from_slice(&acceleration.to_be_bytes());
    out
}

/// CB 41 `game_test_highlight_pos`: `[i64 absPos][i64 relPos]`.
pub fn encode_game_test_highlight_pos(abs_pos: (i32, i32, i32), rel_pos: (i32, i32, i32)) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&crate::block_interaction::pack_block_pos(abs_pos).to_be_bytes());
    out.extend_from_slice(&crate::block_interaction::pack_block_pos(rel_pos).to_be_bytes());
    out
}

/// CB 129 `test_instance_block_status`: `[Component status][optional Vec3i]`
/// — optional = `[bool + 3×varint]`.
pub fn encode_test_instance_block_status(status: &str, size: Option<(i32, i32, i32)>) -> Vec<u8> {
    let mut out = text_component(status);
    match size {
        Some((x, y, z)) => {
            out.push(1);
            p::write_varint(&mut out, (x as i32) as u32);
            p::write_varint(&mut out, (y as i32) as u32);
            p::write_varint(&mut out, (z as i32) as u32);
        }
        None => out.push(0),
    }
    out
}

/// CB 37 `add_transient_block`: `[i64 BlockPos][varint stateId]`.
pub fn encode_add_transient_block(pos: (i32, i32, i32), state_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&crate::block_interaction::pack_block_pos(pos).to_be_bytes());
    p::write_varint(&mut out, state_id);
    out
}

/// CB 35 `entity_position_sync` (from `ClientboundEntityPositionSyncPacket`):
/// `[varint id][varint 0 LINEAR path][f64×3 endPos][f32 yRot][f32 xRot]
///  [bool onGround]`.
pub fn encode_entity_position_sync(
    entity: u32,
    pos: (f64, f64, f64),
    y_rot: f32,
    x_rot: f32,
    on_ground: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    p::write_varint(&mut out, entity);
    p::write_varint(&mut out, 0); // PositionPath.Type.LINEAR
    out.extend_from_slice(&pos.0.to_be_bytes());
    out.extend_from_slice(&pos.1.to_be_bytes());
    out.extend_from_slice(&pos.2.to_be_bytes());
    out.extend_from_slice(&y_rot.to_be_bytes());
    out.extend_from_slice(&x_rot.to_be_bytes());
    out.push(if on_ground { 1 } else { 0 });
    out
}

/// E118: the unfiltered chat wire chain used by CB 66 — no signature, an
/// empty last-seen set and a pass-through filter mask.
fn write_chat_body(out: &mut Vec<u8>, content: &str, timestamp_millis: i64) {
    p::write_string(out, content);
    out.extend_from_slice(&timestamp_millis.to_be_bytes());
    out.extend_from_slice(&0i64.to_be_bytes()); // salt
    p::write_varint(out, 0); // lastSeen = empty list
}

/// CB 66 `player_chat` (from `ClientboundPlayerChatPacket`):
/// `[varint globalIndex][u128 sender][varint index][optional signature = 0]
///  [utf content][i64 ts][i64 salt][varint 0 lastSeen][optional unsigned = 0]
///  [varint 0 FilterMask PASS_THROUGH][chatType holder(id+1)][Component name]
///  [optional target]`.
pub fn encode_player_chat(
    global_index: u32,
    sender: u128,
    index: u32,
    content: &str,
    chat_type_id: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(48 + content.len());
    p::write_varint(&mut out, global_index);
    out.extend_from_slice(&sender.to_be_bytes());
    p::write_varint(&mut out, index);
    out.push(0); // no signature
    write_chat_body(&mut out, content, 0);
    out.push(0); // no unsigned content
    p::write_varint(&mut out, 0); // FilterMask PASS_THROUGH
    p::write_varint(&mut out, chat_type_id.wrapping_add(1));
    out.extend_from_slice(&text_component(content));
    out.push(0); // no target name
    out
}

/// CB 33 `disguised_chat`: `[Component message][chatType holder(id+1)]
///  [Component name][optional target]`.
pub fn encode_disguised_chat(message: &str, chat_type_id: u32) -> Vec<u8> {
    let mut out = text_component(message);
    p::write_varint(&mut out, chat_type_id.wrapping_add(1));
    out.extend_from_slice(&text_component(message));
    out.push(0);
    out
}

/// CB 111 `set_player_team` ADD (0) with full Parameters:
/// `[utf name][u8 0][Component displayName][Component prefix][Component suffix]
///  [varint nametagVisibility][varint collisionRule][varint color]
///  [u8 options]`.
pub fn encode_set_player_team_add(
    name: &str,
    display_name: &str,
    prefix: &str,
    suffix: &str,
    nametag_visibility: u32,
    collision_rule: u32,
    color: u32,
    options: u8,
) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, name);
    out.push(0); // METHOD_ADD
    out.extend_from_slice(&text_component(display_name));
    out.extend_from_slice(&text_component(prefix));
    out.extend_from_slice(&text_component(suffix));
    p::write_varint(&mut out, nametag_visibility);
    p::write_varint(&mut out, collision_rule);
    p::write_varint(&mut out, color);
    out.push(options);
    out
}

// ---------------------------------------------------------------- E119 ----

// Recipe-book dispatch ids dumped from the 26.3 server jar
// (`DumpRecipeBook.java` → recipe_book.tsv).
pub const RDISP_SHAPELESS: u32 = 0;
pub const RDISP_SHAPED: u32 = 1;
pub const RDISP_FURNACE: u32 = 2;

pub const SDISP_EMPTY: u32 = 0;
pub const SDISP_ANY_FUEL: u32 = 1;
pub const SDISP_ITEM_STACK: u32 = 5;

pub const RCAT_CRAFTING_MISC: u32 = 3;
pub const RCAT_FURNACE_MISC: u32 = 6;
pub const RCAT_BLAST_MISC: u32 = 8;
pub const RCAT_SMOKER_FOOD: u32 = 9;
pub const RCAT_CAMPFIRE: u32 = 12;

/// SlotDisplay `minecraft:item` (type 4): `[varint type][raw Item registry id]`.
fn write_slot_display_item(out: &mut Vec<u8>, item_id: u32) {
    p::write_varint(out, 4);
    p::write_varint(out, item_id);
}

/// SlotDisplay `minecraft:item_stack` (type 5): a full ItemStackTemplate —
/// `[varint type][Item holder][varint count][empty DataComponentPatch]`.
fn write_slot_display_item_stack(out: &mut Vec<u8>, item_id: u32, count: u32) {
    p::write_varint(out, SDISP_ITEM_STACK);
    p::write_varint(out, item_id);
    p::write_varint(out, count);
    p::write_varint(out, 0); // positive component count
    p::write_varint(out, 0); // removed component count
}

fn write_slot_display_unit(out: &mut Vec<u8>, type_id: u32) {
    p::write_varint(out, type_id);
}

/// One recipe-book entry for CB 75 (from `crafting_data` tables).
pub struct RecipeBookEntryWire {
    pub display: RecipeDisplayWire,
    pub notification: bool,
    pub highlight: bool,
}

/// The three RecipeDisplay variants this server can produce.
pub enum RecipeDisplayWire {
    /// `[RDISP 1][varint width][varint height][list SlotDisplay cells]
    ///  [SlotDisplay result][SlotDisplay station]`.
    Shaped {
        width: u32,
        height: u32,
        /// Row-major; `None` = empty slot display.
        cells: Vec<Option<(u32, u32)>>, // (item, count)
        result: (u32, u32),
        station: u32,
    },
    /// `[RDISP 0][list SlotDisplay][result][station]`.
    Shapeless {
        ingredients: Vec<(u32, u32)>,
        result: (u32, u32),
        station: u32,
    },
    /// `[RDISP 2][ingredient][fuel][result][station][varint duration][f32 xp]`.
    Furnace {
        ingredient: (u32, u32),
        result: (u32, u32),
        station: u32,
        duration: u32,
        experience: f32,
    },
}

fn write_recipe_display(out: &mut Vec<u8>, display: &RecipeDisplayWire) {
    match display {
        RecipeDisplayWire::Shaped { width, height, cells, result, station } => {
            p::write_varint(out, RDISP_SHAPED);
            p::write_varint(out, *width);
            p::write_varint(out, *height);
            p::write_varint(out, cells.len() as u32);
            for cell in cells {
                match cell {
                    Some((item, count)) => write_slot_display_item_stack(out, *item, *count),
                    None => write_slot_display_unit(out, SDISP_EMPTY),
                }
            }
            write_slot_display_item_stack(out, result.0, result.1);
            write_slot_display_item(out, *station);
        }
        RecipeDisplayWire::Shapeless { ingredients, result, station } => {
            p::write_varint(out, RDISP_SHAPELESS);
            p::write_varint(out, ingredients.len() as u32);
            for (item, count) in ingredients {
                write_slot_display_item_stack(out, *item, *count);
            }
            write_slot_display_item_stack(out, result.0, result.1);
            write_slot_display_item(out, *station);
        }
        RecipeDisplayWire::Furnace { ingredient, result, station, duration, experience } => {
            p::write_varint(out, RDISP_FURNACE);
            write_slot_display_item_stack(out, ingredient.0, ingredient.1);
            write_slot_display_unit(out, SDISP_ANY_FUEL);
            write_slot_display_item_stack(out, result.0, result.1);
            write_slot_display_item(out, *station);
            p::write_varint(out, *duration);
            out.extend_from_slice(&experience.to_be_bytes());
        }
    }
}

/// CB 75 `recipe_book_add` (from `ClientboundRecipeBookAddPacket`):
/// `[list Entry][bool replace]`; entry = `[RecipeDisplayEntry][u8 flags]`,
/// RecipeDisplayEntry = `[varint id][RecipeDisplay][optionalInt group]
///  [varint category][optional list<Ingredient>]`.
pub fn encode_recipe_book_add(
    entries: &[(u32, &RecipeBookEntryWire, u32)], // (entry id, entry, category)
    replace: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    p::write_varint(&mut out, entries.len() as u32);
    for (id, entry, category) in entries {
        p::write_varint(&mut out, *id);
        write_recipe_display(&mut out, &entry.display);
        p::write_varint(&mut out, 0); // group = absent (OPTIONAL_VAR_INT)
        p::write_varint(&mut out, *category);
        out.push(0); // craftingRequirements = absent
        let mut flags = 0u8;
        if entry.notification {
            flags |= 1;
        }
        if entry.highlight {
            flags |= 2;
        }
        out.push(flags);
    }
    out.push(if replace { 1 } else { 0 });
    out
}

/// CB 64 `place_ghost_recipe`: `[varint containerId][RecipeDisplay]`.
pub fn encode_place_ghost_recipe(container_id: u32, display: &RecipeDisplayWire) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    p::write_varint(&mut out, container_id);
    write_recipe_display(&mut out, display);
    out
}

/// CB 120 `start_configuration`: `StreamCodec.unit` — empty payload; it asks
/// the client to re-enter the configuration phase.
pub fn encode_start_configuration() -> Vec<u8> {
    Vec::new()
}

/// CB 142 `clear_dialog`: `StreamCodec.unit` — empty payload.
pub fn encode_clear_dialog() -> Vec<u8> {
    Vec::new()
}

/// CB 137 `update_tags` (from `ClientboundUpdateTagsPacket`):
/// `[varint registryCount]{Identifier registry, [varint tagCount]
///  {Identifier tag, [varint idCount][varint entryId]×n}}×m`.
pub fn encode_update_tags(
    registries: &[(&str, Vec<(&str, Vec<u32>)>)],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    p::write_varint(&mut out, registries.len() as u32);
    for (registry, tags) in registries {
        write_identifier(&mut out, registry);
        p::write_varint(&mut out, tags.len() as u32);
        for (tag, ids) in tags {
            write_identifier(&mut out, tag);
            p::write_varint(&mut out, ids.len() as u32);
            for &id in ids {
                p::write_varint(&mut out, id);
            }
        }
    }
    out
}

// ---------------------------------------------------------------- E139 ----

/// CB 88 `server_data` (from `ClientboundServerDataPacket`):
/// `[Component motd][Optional<byte[]> iconBytes]`.
///
/// 26.3 dropped the old `enforcesSecureChat` boolean: the payload is exactly
/// the MOTD plus the optional 64×64 PNG icon (`ByteBufCodecs.BYTE_ARRAY
/// .apply(optional)` = `1` + varint length + bytes, or a single `0`).
pub fn encode_server_data(motd: &str, icon: Option<&[u8]>) -> Vec<u8> {
    let mut out = text_component(motd);
    match icon {
        Some(bytes) => {
            out.push(1);
            p::write_varint(&mut out, bytes.len() as u32);
            out.extend_from_slice(bytes);
        }
        None => out.push(0),
    }
    out
}

/// CB 110 `set_player_inventory` (from `ClientboundSetPlayerInventoryPacket`):
/// `[varint slot][ItemStack.OPTIONAL_STREAM_CODEC contents]`.
///
/// The stack codec is the same `[varint count=0 | count][id+1][components]`
/// form the container packets use (`inventory::write_stack`).
pub fn encode_set_player_inventory(slot: u32, stack: &crate::inventory::Stack) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    p::write_varint(&mut out, slot);
    crate::inventory::write_stack(&mut out, stack);
    out
}

/// CB 13 `chunks_biomes` (from `ClientboundChunksBiomesPacket`):
/// `[varint count]{[i64 packed ChunkPos][varint len][biome buffer]}`.
///
/// `ChunkPos.STREAM_CODEC` = `FriendlyByteBuf.writeChunkPos` = one BE i64
/// (`pack` = x in the low 32 bits, z in the high 32). The buffer is
/// `ChunkBiomeData.extractChunkData`: every section's `PalettedContainer
/// <Biome>.write`, i.e. the concatenation of the biome palettes.
pub fn encode_chunks_biomes(chunks: &[(i32, i32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + chunks.len() * 32);
    p::write_varint(&mut out, chunks.len() as u32);
    for (cx, cz, buffer) in chunks {
        let packed = ((*cx as i64) & 0xFFFF_FFFF) | (((*cz as i64) & 0xFFFF_FFFF) << 32);
        out.extend_from_slice(&packed.to_be_bytes());
        p::write_varint(&mut out, buffer.len() as u32);
        out.extend_from_slice(buffer);
    }
    out
}

/// E144: `NewMinecartBehavior.MinecartStep`（CB 56 的列表元素）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinecartStep {
    pub position: (f64, f64, f64),
    pub movement: (f64, f64, f64),
    pub y_rot: f32,
    pub x_rot: f32,
    pub weight: f32,
}

/// CB 56 `move_minecart_along_track`（`ClientboundMoveMinecartPacket`）：
/// `[varint entityId][varint count]{[Vec3 position][Vec3 movement]
/// [byte yRot][byte xRot][f32 weight]}`。
///
/// 依据 `NewMinecartBehavior.MinecartStep.STREAM_CODEC`：Vec3 = 3 个 big-endian
/// double，旋转是 `ByteBufCodecs.ROTATION_BYTE`（`Mth.packDegrees`），weight 是
/// f32。E139 的空列表版本（当时没有矿车实体）由本函数取代。
pub fn encode_move_minecart_along_track(entity_id: u32, steps: &[MinecartStep]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + steps.len() * 65);
    p::write_varint(&mut out, entity_id);
    p::write_varint(&mut out, steps.len() as u32);
    for s in steps {
        for v in [s.position.0, s.position.1, s.position.2] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        for v in [s.movement.0, s.movement.1, s.movement.2] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.push(crate::entity_packets::pack_degrees(s.y_rot));
        out.push(crate::entity_packets::pack_degrees(s.x_rot));
        out.extend_from_slice(&s.weight.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Y12@0 | Z26@12 | X26@38`, big-endian on the wire.
    fn packed(x: i32, y: i32, z: i32) -> u64 {
        (y as u64 & 0xFFF) | ((z as u64 & 0x3FF_FFFF) << 12) | ((x as u64 & 0x3FF_FFFF) << 38)
    }

    /// E139: `server_data` = MOTD component + optional icon (26.3 dropped the
    /// secure-chat boolean).
    #[test]
    fn server_data_layout() {
        let out = encode_server_data("Hello", None);
        // TAG_String(8) + u16 len(5) + "Hello" + optional-empty(0)
        assert_eq!(out[0], 8);
        assert_eq!(&out[1..3], &5u16.to_be_bytes());
        assert_eq!(&out[3..8], b"Hello");
        assert_eq!(out[8], 0, "no icon");
        assert_eq!(out.len(), 9);
        let with_icon = encode_server_data("", Some(&[0xAA, 0xBB]));
        assert_eq!(with_icon[with_icon.len() - 4], 1, "icon present");
        assert_eq!(&with_icon[with_icon.len() - 3..], &[2, 0xAA, 0xBB]);
    }

    /// E139: `set_player_inventory` = varint slot + optional ItemStack.
    #[test]
    fn set_player_inventory_layout() {
        use crate::inventory::Stack;
        let empty = encode_set_player_inventory(3, &Stack::EMPTY);
        assert_eq!(empty, vec![3, 0], "empty stack is a single 0");
        let stack = encode_set_player_inventory(4, &Stack::of(5, 7));
        assert_eq!(stack[0], 4);
        assert_eq!(stack[1], 7, "count");
        assert_eq!(stack[2], 5, "raw item registry ID");
    }

    /// E139: `chunks_biomes` = varint count + {BE i64 ChunkPos, byte array}.
    #[test]
    fn chunks_biomes_layout() {
        let out = encode_chunks_biomes(&[(2, -3, vec![1, 2, 3])]);
        assert_eq!(out[0], 1, "one chunk");
        let packed = u64::from_be_bytes(out[1..9].try_into().unwrap());
        assert_eq!(packed as u32, 2, "x is the low word");
        assert_eq!((packed >> 32) as u32, (-3i32) as u32, "z is the high word");
        assert_eq!(out[9], 3, "buffer length");
        assert_eq!(&out[10..], &[1, 2, 3]);
    }

    /// E139: `move_minecart_along_track` with the only honest payload (no
    /// minecart entities): entity id + empty step list.
    #[test]
    fn move_minecart_step_layout() {
        // 空列表：entity id + count 0。
        assert_eq!(encode_move_minecart_along_track(1001, &[]), vec![0xE9, 0x07, 0]);
        let step = MinecartStep {
            position: (1.5, 62.1, 8.5),
            movement: (0.5, 0.0, 0.0),
            y_rot: 270.0,
            x_rot: 0.0,
            weight: 1.0,
        };
        let out = encode_move_minecart_along_track(7, &[step]);
        assert_eq!(&out[0..2], &[7, 1], "id + count");
        assert_eq!(f64::from_be_bytes(out[2..10].try_into().unwrap()), 1.5);
        assert_eq!(f64::from_be_bytes(out[10..18].try_into().unwrap()), 62.1);
        assert_eq!(f64::from_be_bytes(out[18..26].try_into().unwrap()), 8.5);
        assert_eq!(f64::from_be_bytes(out[26..34].try_into().unwrap()), 0.5);
        assert_eq!(f64::from_be_bytes(out[34..42].try_into().unwrap()), 0.0);
        assert_eq!(f64::from_be_bytes(out[42..50].try_into().unwrap()), 0.0);
        assert_eq!(out[50], 192, "packDegrees(270)");
        assert_eq!(out[51], 0);
        assert_eq!(f32::from_be_bytes(out[52..56].try_into().unwrap()), 1.0);
        assert_eq!(out.len(), 56);
    }

    #[test]
    fn keep_alive_is_a_big_endian_i64() {
        let out = encode_keep_alive(0x0102_0304_0506_0708);
        assert_eq!(out, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(encode_keep_alive(-1), vec![0xFF; 8]);
    }

    #[test]
    fn block_event_layout() {
        let out = encode_block_event((1, 2, 3), 5, 1, 2);
        // 8 (pos) + 1 (b0) + 1 (b1) + 1 (varint 5)
        assert_eq!(out.len(), 11);
        assert_eq!(u64::from_be_bytes(out[0..8].try_into().unwrap()), packed(1, 2, 3));
        assert_eq!(out[8], 1);
        assert_eq!(out[9], 2);
        assert_eq!(out[10], 5);
    }

    #[test]
    fn level_event_layout() {
        let out = encode_level_event(1000, (1, 2, 3), 7, true);
        // 4 (type) + 8 (pos) + 4 (data) + 1 (bool)
        assert_eq!(out.len(), 17);
        assert_eq!(i32::from_be_bytes(out[0..4].try_into().unwrap()), 1000);
        assert_eq!(u64::from_be_bytes(out[4..12].try_into().unwrap()), packed(1, 2, 3));
        assert_eq!(i32::from_be_bytes(out[12..16].try_into().unwrap()), 7);
        assert_eq!(out[16], 1);
        // Negative coordinates must stay packed (26-bit signed fields).
        let neg = encode_level_event(0, (-1, -64, -1), 0, false);
        assert_eq!(
            u64::from_be_bytes(neg[4..12].try_into().unwrap()),
            packed(-1, -64, -1)
        );
    }

    #[test]
    fn animate_layout() {
        assert_eq!(encode_animate(5, 0), vec![5, 0]);
        assert_eq!(encode_animate(300, 1), vec![0xAC, 0x02, 1]);
    }

    #[test]
    fn rotate_head_uses_pack_degrees() {
        // `Mth.packDegrees`: 256 steps per turn.
        assert_eq!(encode_rotate_head(5, 0.0), vec![5, 0]);
        assert_eq!(encode_rotate_head(5, 90.0), vec![5, 64]);
        assert_eq!(encode_rotate_head(5, 180.0), vec![5, 128]);
        assert_eq!(encode_rotate_head(5, 270.0), vec![5, 192]);
        // Negative and out-of-range angles wrap into the same byte space.
        assert_eq!(encode_rotate_head(5, -90.0), vec![5, 192]);
        assert_eq!(encode_rotate_head(5, 450.0), vec![5, 64]);
    }

    #[test]
    fn change_difficulty_layout() {
        assert_eq!(encode_change_difficulty(0, false), vec![0, 0]);
        assert_eq!(encode_change_difficulty(2, false), vec![2, 0]);
        assert_eq!(encode_change_difficulty(3, true), vec![3, 1]);
        // 300 needs two varint bytes.
        assert_eq!(encode_change_difficulty(300, false), vec![0xAC, 0x02, 0]);
    }

    #[test]
    fn particle_options_forms() {
        // SimpleParticleType = just the dispatch id.
        assert_eq!(simple_particle(30), vec![30]);
        // `block` particle adds the VAR_INT state id (idMapper, no +1).
        // 4930 = (66 & 0x7F | 0x80), 38 → 0xC2 0x26.
        assert_eq!(block_particle(1, 4930), vec![1, 0xC2, 0x26]);
    }

    /// Minimal big-endian/varint cursor for the layout assertions below.
    struct Cursor<'a> {
        buf: &'a [u8],
        off: usize,
    }

    impl<'a> Cursor<'a> {
        fn f64(&mut self) -> f64 {
            let v = f64::from_be_bytes(self.buf[self.off..self.off + 8].try_into().unwrap());
            self.off += 8;
            v
        }
        fn f32(&mut self) -> f32 {
            let v = f32::from_be_bytes(self.buf[self.off..self.off + 4].try_into().unwrap());
            self.off += 4;
            v
        }
        fn i32(&mut self) -> i32 {
            let v = i32::from_be_bytes(self.buf[self.off..self.off + 4].try_into().unwrap());
            self.off += 4;
            v
        }
        fn i64(&mut self) -> i64 {
            let v = i64::from_be_bytes(self.buf[self.off..self.off + 8].try_into().unwrap());
            self.off += 8;
            v
        }
        fn byte(&mut self) -> u8 {
            let v = self.buf[self.off];
            self.off += 1;
            v
        }
        fn varint(&mut self) -> u32 {
            let mut val = 0u32;
            let mut shift = 0;
            loop {
                let b = self.buf[self.off];
                self.off += 1;
                val |= ((b & 0x7F) as u32) << shift;
                shift += 7;
                if b & 0x80 == 0 {
                    return val;
                }
            }
        }
    }

    #[test]
    fn explode_layout() {
        let particle = simple_particle(30);
        let out = encode_explode(
            (8.5, 64.5, -3.5),
            4.0,
            7,
            Some((0.5, 1.0, -0.5)),
            &particle,
            704, // entity.generic.explode holder wire id (703 + 1)
            &[(&particle, 1.0, 2.0)],
            true,
        );
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.f64(), 8.5);
        assert_eq!(c.f64(), 64.5);
        assert_eq!(c.f64(), -3.5);
        assert_eq!(c.f32(), 4.0);
        assert_eq!(c.i32(), 7);
        assert_eq!(c.byte(), 1); // knockback present
        assert_eq!(c.f64(), 0.5);
        assert_eq!(c.f64(), 1.0);
        assert_eq!(c.f64(), -0.5);
        assert_eq!(c.varint(), 30); // particle id
        assert_eq!(c.varint(), 704); // holder wire id
        assert_eq!(c.varint(), 1); // block particle entry count
        assert_eq!(c.varint(), 30);
        assert_eq!(c.f32(), 1.0); // scaling
        assert_eq!(c.f32(), 2.0); // speed
        assert_eq!(c.varint(), 1); // weight
        assert_eq!(c.byte(), 1); // playSound
        assert_eq!(c.off, out.len());

        // No knockback / no entries.
        let simple = encode_explode((0.0, 0.0, 0.0), 1.0, 0, None, &particle, 704, &[], false);
        let mut c = Cursor { buf: &simple, off: 0 };
        assert_eq!(c.f64(), 0.0);
        assert_eq!(c.f64(), 0.0);
        assert_eq!(c.f64(), 0.0);
        assert_eq!(c.f32(), 1.0);
        assert_eq!(c.i32(), 0);
        assert_eq!(c.byte(), 0); // no knockback
        assert_eq!(c.varint(), 30);
        assert_eq!(c.varint(), 704);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.byte(), 0);
        assert_eq!(c.off, simple.len());
    }

    #[test]
    fn level_particles_layout() {
        let out = encode_level_particles(
            &simple_particle(11),
            false,
            true,
            (1.5, 64.0, -2.5),
            (0.25, 0.25, 0.25),
            (0.1, 0.2, 0.3),
            12,
            0,
        );
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 11);
        assert_eq!(c.byte(), 0);
        assert_eq!(c.byte(), 1);
        assert_eq!(c.f64(), 1.5);
        assert_eq!(c.f64(), 64.0);
        assert_eq!(c.f64(), -2.5);
        assert_eq!(c.f32(), 0.25);
        assert_eq!(c.f32(), 0.25);
        assert_eq!(c.f32(), 0.25);
        assert_eq!(c.f32(), 0.1);
        assert_eq!(c.f32(), 0.2);
        assert_eq!(c.f32(), 0.3);
        assert_eq!(c.varint(), 12);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn sound_layout_uses_fixed_point_coordinates() {
        let out = encode_sound(1601, 4, (8.5, 64.25, -3.125), 1.0, 1.0, 42);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 1601);
        assert_eq!(c.varint(), 4);
        assert_eq!(c.i32(), 68); // 8.5 * 8
        assert_eq!(c.i32(), 514); // 64.25 * 8
        assert_eq!(c.i32(), -25); // -3.125 * 8
        assert_eq!(c.f32(), 1.0);
        assert_eq!(c.f32(), 1.0);
        assert_eq!(c.i64(), 42);
        assert_eq!(c.off, out.len());
        // Negative coordinates truncate toward zero like the Java cast.
        let neg = encode_sound(5, 4, (-1.5, -64.0, 0.0625), 1.0, 1.0, 0);
        let mut c = Cursor { buf: &neg, off: 2 };
        assert_eq!(c.i32(), -12);
        assert_eq!(c.i32(), -512);
        assert_eq!(c.i32(), 0);
    }

    #[test]
    fn consumable_sound_reference_uses_dynamic_registry_id_plus_one() {
        let registry = component_core::registry_context::RegistryContext::default();
        let holder = component_core::SoundEventHolder::Reference(702);
        let (out, range) = encode_consumable_sound_holder(
            &holder, &registry, 7, (0.5, 64.5, 0.5), 1.0, 1.0, 42,
        ).unwrap();
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 703);
        assert_eq!(c.varint(), 7);
        assert_eq!((c.i32(), c.i32(), c.i32()), (4, 516, 4));
        assert_eq!((c.f32(), c.f32(), c.i64()), (1.0, 1.0, 42));
        assert_eq!(c.off, out.len());
        assert_eq!(range, 16.0);

        let fixed = component_core::SoundEventHolder::Direct(component_core::SoundEventData {
            location: "minecraft:test.fixed".into(),
            fixed_range_bits: Some(4.0f32.to_bits()),
        });
        let (_, fixed_range) = encode_consumable_sound_holder(
            &fixed, &registry, 7, (0.5, 64.5, 0.5), 2.0, 1.0, 43,
        ).unwrap();
        assert_eq!(fixed_range, 4.0, "fixed SoundEvent ranges do not scale with volume");
    }

    #[test]
    fn sound_entity_layout() {
        let out = encode_sound_entity(1601, 4, 1, 0.5, 1.0, -1);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 1601);
        assert_eq!(c.varint(), 4);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.f32(), 0.5);
        assert_eq!(c.f32(), 1.0);
        assert_eq!(c.i64(), -1);
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn set_objective_layout() {
        // method 0 (ADD): name + method + component + renderType + empty format.
        let out = encode_set_objective("kills", 0, "Kill Count", 0);
        let mut c = Cursor { buf: &out, off: 0 };
        let (name, len) = {
            let n = c.varint() as usize;
            let s = core::str::from_utf8(&out[c.off..c.off + n]).unwrap();
            c.off += n;
            (s.to_string(), n)
        };
        assert_eq!(name, "kills");
        assert_eq!(c.byte(), 0); // method ADD
        // Component = TAG_String header + u16 BE MUTF-8 length + text.
        assert_eq!(c.byte(), crate::nbt::TAG_STRING);
        let dlen = u16::from_be_bytes(out[c.off..c.off + 2].try_into().unwrap()) as usize;
        c.off += 2;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + dlen]).unwrap(), "Kill Count");
        c.off += dlen;
        assert_eq!(c.varint(), 0); // renderType INTEGER
        assert_eq!(c.byte(), 0); // empty NumberFormat
        assert_eq!(c.off, out.len());

        // method 1 (REMOVE): only name + method.
        let remove = encode_set_objective("kills", 1, "", 0);
        let mut c = Cursor { buf: &remove, off: 0 };
        assert_eq!(c.varint() as usize, 5); // "kills"
        c.off += 5;
        assert_eq!(c.byte(), 1);
        assert_eq!(c.off, remove.len());
    }

    #[test]
    fn set_score_layout() {
        let out = encode_set_score("S1Probe", "kills", 42);
        let mut c = Cursor { buf: &out, off: 0 };
        let owner_len = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + owner_len]).unwrap(), "S1Probe");
        c.off += owner_len;
        let obj_len = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + obj_len]).unwrap(), "kills");
        c.off += obj_len;
        assert_eq!(c.varint(), 42);
        assert_eq!(c.byte(), 0); // no display component
        assert_eq!(c.byte(), 0); // no number format
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn set_display_objective_layout() {
        let out = encode_set_display_objective(1, "kills");
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 1); // SIDEBAR
        let len = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + len]).unwrap(), "kills");
        c.off += len;
        assert_eq!(c.off, out.len());
        // Empty name clears the slot (vanilla passes "" for a null objective).
        let clear = encode_set_display_objective(0, "");
        let mut c = Cursor { buf: &clear, off: 0 };
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.off, clear.len());
    }

    #[test]
    fn title_text_layouts() {
        for pid in [
            crate::game_packets_data::CB_SET_TITLE_TEXT,
            crate::game_packets_data::CB_SET_SUBTITLE_TEXT,
            crate::game_packets_data::CB_SET_ACTION_BAR_TEXT,
        ] {
            let out = encode_title_text("Hello");
            assert_eq!(out[0], crate::nbt::TAG_STRING);
            // u16 BE len 5 + "Hello"; no packet-specific fields.
            assert_eq!(&out[1..3], &[0, 5]);
            assert_eq!(&out[3..8], b"Hello");
            assert_eq!(out.len(), 8);
        }
    }

    #[test]
    fn titles_animation_layout() {
        assert_eq!(
            encode_titles_animation(10, 70, 20),
            [0, 0, 0, 10, 0, 0, 0, 70, 0, 0, 0, 20]
        );
    }

    #[test]
    fn update_recipes_minimal_is_two_empty_varints() {
        assert_eq!(encode_update_recipes_minimal(), [0, 0]);
    }

    #[test]
    fn recipe_book_settings_layout() {
        // Four TypeSettings × two bools = 8 bytes, fixed order.
        assert_eq!(encode_recipe_book_settings(false, false, false, false, false, false, false, false), [0u8; 8]);
        assert_eq!(
            encode_recipe_book_settings(true, true, false, true, true, false, false, true),
            [1, 1, 0, 1, 1, 0, 0, 1]
        );
    }

    #[test]
    fn recipe_book_remove_layout() {
        assert_eq!(encode_recipe_book_remove(&[]), [0]);
        // indices 0 and 300 (0xAC 0x02 varint).
        assert_eq!(encode_recipe_book_remove(&[0, 300]), [2, 0, 0xAC, 0x02]);
    }

    #[test]
    fn select_advancements_tab_layout() {
        assert_eq!(encode_select_advancements_tab(None), [0]);
        let out = encode_select_advancements_tab(Some("minecraft:story/root"));
        assert_eq!(out[0], 1);
        // varint len 20 + the identifier text.
        assert_eq!(out[1], 20);
        assert_eq!(&out[2..22], b"minecraft:story/root");
        assert_eq!(out.len(), 22);
    }

    #[test]
    fn update_advancements_layout() {
        // One displayed root advancement with one granted criterion.
        let entry = AdvancementAdd {
            id: "minecraft:story/root",
            parent: None,
            display: Some(AdvancementDisplay {
                title: "Story",
                description: "The story arc",
                icon_item_id: 42,
                icon_count: 1,
                frame: 0,
                background: Some("minecraft:textures/gui/advancements/backgrounds/stone.png"),
                show_toast: true,
                hidden: false,
            }),
            x: 10.0,
            y: 20.0,
            requirements: &[&["story"]],
            progress: &[("story", Some(1_000))],
        };
        let out = encode_update_advancements(true, &[entry], &["minecraft:gone"], false);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.byte(), 1); // shouldReset
        assert_eq!(c.varint(), 1); // added count
        // holder id
        let idlen = c.varint() as usize;
        assert_eq!(
            core::str::from_utf8(&out[c.off..c.off + idlen]).unwrap(),
            "minecraft:story/root"
        );
        c.off += idlen;
        assert_eq!(c.byte(), 0); // no parent
        assert_eq!(c.byte(), 1); // display present
        // title component (u16 BE len inside a TAG_String)
        assert_eq!(c.byte(), crate::nbt::TAG_STRING);
        let tlen = u16::from_be_bytes(out[c.off..c.off + 2].try_into().unwrap()) as usize;
        c.off += 2;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + tlen]).unwrap(), "Story");
        c.off += tlen;
        // description
        assert_eq!(c.byte(), crate::nbt::TAG_STRING);
        let dlen = u16::from_be_bytes(out[c.off..c.off + 2].try_into().unwrap()) as usize;
        c.off += 2;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + dlen]).unwrap(), "The story arc");
        c.off += dlen;
        // icon: item holder (id+1), count, empty patch
        assert_eq!(c.varint(), 42);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0); // frame TASK
        // flags: background | showToast
        assert_eq!(c.i32(), 1 | 2);
        // background identifier
        let blen = c.varint() as usize;
        assert!(out[c.off..c.off + blen].starts_with(b"minecraft:textures"));
        c.off += blen;
        // requirements [[ "story" ]]
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 1);
        let clen = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + clen]).unwrap(), "story");
        c.off += clen;
        assert_eq!(c.byte(), 0); // sendsTelemetryEvent
        assert_eq!(c.f32(), 10.0);
        assert_eq!(c.f32(), 20.0);
        // removed
        assert_eq!(c.varint(), 1);
        let rlen = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + rlen]).unwrap(), "minecraft:gone");
        c.off += rlen;
        // progress map: one id, one criterion, granted at 1000 ms
        assert_eq!(c.varint(), 1);
        let plen = c.varint() as usize;
        assert_eq!(
            core::str::from_utf8(&out[c.off..c.off + plen]).unwrap(),
            "minecraft:story/root"
        );
        c.off += plen;
        assert_eq!(c.varint(), 1);
        let crlen = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + crlen]).unwrap(), "story");
        c.off += crlen;
        assert_eq!(c.byte(), 1);
        assert_eq!(c.i64(), 1_000);
        assert_eq!(c.byte(), 0); // showAdvancements = false
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn update_advancements_undisplayed_and_in_progress() {
        // No display, criterion in progress (no Instant).
        let entry = AdvancementAdd {
            id: "minecraft:hidden/x",
            parent: Some("minecraft:story/root"),
            display: None,
            x: 0.0,
            y: 0.0,
            requirements: &[],
            progress: &[("mine", None)],
        };
        let out = encode_update_advancements(false, &[entry], &[], true);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.byte(), 0); // reset
        assert_eq!(c.varint(), 1);
        let idlen = c.varint() as usize;
        c.off += idlen;
        assert_eq!(c.byte(), 1); // parent present
        let plen = c.varint() as usize;
        c.off += plen;
        assert_eq!(c.byte(), 0); // no display
        assert_eq!(c.varint(), 0); // empty requirements
        assert_eq!(c.byte(), 0); // no telemetry
        assert_eq!(c.f32(), 0.0);
        assert_eq!(c.f32(), 0.0);
        assert_eq!(c.varint(), 0); // removed
        assert_eq!(c.varint(), 1); // progress map
        let plen = c.varint() as usize;
        c.off += plen;
        assert_eq!(c.varint(), 1);
        let crlen = c.varint() as usize;
        c.off += crlen;
        assert_eq!(c.byte(), 0); // not obtained
        assert_eq!(c.byte(), 1); // showAdvancements
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn session_commands_include_parseable_greedy_argument_nodes() {
        let out = encode_session_commands(&["trigger", "scoreboard"]);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 5);
        assert_eq!(c.byte(), 0); assert_eq!(c.varint(), 2);
        assert_eq!((c.varint(), c.varint()), (1, 2));
        for (name, child) in [("trigger", 3), ("scoreboard", 4)] {
            assert_eq!(c.byte(), 1 | NODE_FLAG_EXECUTABLE);
            assert_eq!(c.varint(), 1); assert_eq!(c.varint(), child);
            let len = c.varint() as usize;
            assert_eq!(&out[c.off..c.off + len], name.as_bytes()); c.off += len;
        }
        for _ in 0..2 {
            assert_eq!(c.byte(), 2 | NODE_FLAG_EXECUTABLE | 16);
            assert_eq!(c.varint(), 0);
            let len = c.varint() as usize;
            assert_eq!(&out[c.off..c.off + len], b"arguments"); c.off += len;
            assert_eq!(c.varint(), 5, "brigadier:string registry ID");
            assert_eq!(c.varint(), 2, "greedy phrase argument");
            let len = c.varint() as usize;
            assert_eq!(&out[c.off..c.off + len], b"minecraft:ask_server"); c.off += len;
        }
        assert_eq!(c.varint(), 0); assert_eq!(c.off, out.len());
    }

    #[test]
    fn commands_tree_layout() {
        // Three commands: two unrestricted, one restricted.
        let out = encode_commands_tree(&[("say", 0), ("ban", 3), ("tick", 2)]);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 4); // root + 3 literals
        // Root: flags 0, children = 1,2,3.
        assert_eq!(c.byte(), 0);
        assert_eq!(c.varint(), 3);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 2);
        assert_eq!(c.varint(), 3);
        // "say": literal executable, unrestricted.
        assert_eq!(c.byte(), 1 | NODE_FLAG_EXECUTABLE);
        assert_eq!(c.varint(), 0);
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + n]).unwrap(), "say");
        c.off += n;
        // "ban": literal executable + restricted (permission 3).
        assert_eq!(c.byte(), 1 | NODE_FLAG_EXECUTABLE | NODE_FLAG_RESTRICTED);
        assert_eq!(c.varint(), 0);
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + n]).unwrap(), "ban");
        c.off += n;
        // "tick": restricted.
        assert_eq!(c.byte(), 1 | NODE_FLAG_EXECUTABLE | NODE_FLAG_RESTRICTED);
        assert_eq!(c.varint(), 0);
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + n]).unwrap(), "tick");
        c.off += n;
        assert_eq!(c.varint(), 0); // rootIndex
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn game_rule_values_layout() {
        let out = encode_game_rule_values(&[
            ("minecraft:keep_inventory", "false"),
            ("minecraft:random_tick_speed", "3"),
        ]);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 2);
        let k1 = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + k1]).unwrap(), "minecraft:keep_inventory");
        c.off += k1;
        let v1 = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + v1]).unwrap(), "false");
        c.off += v1;
        let k2 = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + k2]).unwrap(), "minecraft:random_tick_speed");
        c.off += k2;
        let v2 = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + v2]).unwrap(), "3");
        c.off += v2;
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn set_game_rule_decodes_the_same_map_layout() {
        // A well-formed SB 58 payload is the CB 40 map layout, serverbound.
        let out = encode_game_rule_values(&[
            ("minecraft:keep_inventory", "false"),
            ("minecraft:random_tick_speed", "7"),
        ]);
        assert_eq!(
            decode_set_game_rule(&out),
            vec![
                ("minecraft:keep_inventory".to_string(), "false".to_string()),
                ("minecraft:random_tick_speed".to_string(), "7".to_string()),
            ]
        );

        // Truncated / malformed payloads decode to an empty list, never panic.
        assert!(decode_set_game_rule(&[]).is_empty());
        assert!(decode_set_game_rule(&[0x02]).is_empty());
        assert!(decode_set_game_rule(&[0x01, 0x05, b'k', b'e', b'y']).is_empty());
        // A count larger than the remaining entries is rejected.
        assert!(decode_set_game_rule(&[0x7f, 0x7f, 0x7f, 0x7f, 0x0f]).is_empty());
    }

    #[test]
    fn simple_packets_layout() {
        // bundle_delimiter: nothing.
        assert!(encode_bundle_delimiter().is_empty());
        // cookie_request: identifier.
        let cookie = encode_cookie_request("minecraft:test");
        assert_eq!(cookie[0], 14);
        assert_eq!(&cookie[1..15], b"minecraft:test");
        // brand payload: channel + utf brand.
        let brand = encode_custom_payload_brand("re_minecraft");
        let mut c = Cursor { buf: &brand, off: 0 };
        let ch = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&brand[c.off..c.off + ch]).unwrap(), "minecraft:brand");
        c.off += ch;
        let blen = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&brand[c.off..c.off + blen]).unwrap(), "re_minecraft");
        c.off += blen;
        assert_eq!(c.off, brand.len());
        // disconnect: one NBT component.
        let disc = encode_disconnect("Bye");
        assert_eq!(disc[0], crate::nbt::TAG_STRING);
        assert_eq!(&disc[1..3], &[0, 3]);
        assert_eq!(&disc[3..6], b"Bye");
        assert_eq!(disc.len(), 6);
        // ping: bare i32.
        assert_eq!(encode_ping(7), [0, 0, 0, 7]);
        // open_book: varint hand.
        assert_eq!(encode_open_book(0), [0]);
        assert_eq!(encode_open_book(1), [1]);
    }

    #[test]
    fn set_equipment_layout() {
        // Two slots: mainhand sword + offhand empty.
        let slots = [
            EquipmentSlot { slot: 0, item: Some(("diamond_sword", 7788)), count: 1 },
            EquipmentSlot { slot: 1, item: None, count: 0 },
        ];
        let out = encode_set_equipment(5, &slots);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 5); // entity id
        assert_eq!(c.byte(), 0 | 0x80); // mainhand, more follow
        assert_eq!(c.varint(), 1); // count
        assert_eq!(c.varint(), 7788); // item holder (id + 1)
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.byte(), 1); // offhand, last
        assert_eq!(c.varint(), 0); // empty stack
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn map_item_data_layout() {
        // No patch: scale/locked + empty decorations + bare 0x00.
        let empty = encode_map_item_data(3, 0, false, None);
        assert_eq!(empty, [3, 0, 0, 0, 0]);
        // 1x1 patch at (0,0).
        let out = encode_map_item_data(3, 1, true, Some((1, 1, 0, 0, &[42])));
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 3);
        assert_eq!(c.byte(), 1); // scale
        assert_eq!(c.byte(), 1); // locked
        assert_eq!(c.byte(), 0); // decorations empty
        assert_eq!(c.byte(), 1); // width
        assert_eq!(c.byte(), 1); // height
        assert_eq!(c.byte(), 0); // startX
        assert_eq!(c.byte(), 0); // startY
        assert_eq!(c.varint(), 1); // colors len
        assert_eq!(c.byte(), 42);
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn update_attributes_layout() {
        let modifiers = [AttributeModifierWire {
            id: "minecraft:armor",
            amount: 3.5,
            operation: 1,
        }];
        let snapshots = [
            AttributeSnapshotWire { attribute_id: 16, base: 20.0, modifiers: &[] }, // max_health
            AttributeSnapshotWire { attribute_id: 5, base: 2.0, modifiers: &modifiers }, // armor
        ];
        let out = encode_update_attributes(9, &snapshots);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 9); // entity
        assert_eq!(c.varint(), 2); // snapshot count
        // snapshot 1: raw ATTRIBUTE registry id 16, base 20, no modifiers.
        assert_eq!(c.varint(), 16);
        assert_eq!(c.f64(), 20.0);
        assert_eq!(c.varint(), 0);
        // snapshot 2: raw ATTRIBUTE registry id 5, base 2, one modifier.
        assert_eq!(c.varint(), 5);
        assert_eq!(c.f64(), 2.0);
        assert_eq!(c.varint(), 1);
        let mlen = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&out[c.off..c.off + mlen]).unwrap(), "minecraft:armor");
        c.off += mlen;
        assert_eq!(c.f64(), 3.5);
        assert_eq!(c.varint(), 1); // add_multiplied_base
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn mob_effect_layouts() {
        // update: entity + raw MOB_EFFECT registry id + amplifier + duration + flags.
        let up = encode_update_mob_effect(7, 10, 1, 400, 1 | 2 | 4);
        let mut c = Cursor { buf: &up, off: 0 };
        assert_eq!(c.varint(), 7);
        assert_eq!(c.varint(), 10);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 400);
        assert_eq!(c.byte(), 7); // ambient | visible | show_icon
        assert_eq!(c.off, up.len());
        // remove: entity + raw MOB_EFFECT registry id.
        let rm = encode_remove_mob_effect(7, 10);
        assert_eq!(rm, [7, 10]);
    }

    #[test]
    fn passengers_and_link_layout() {
        let passengers = encode_set_passengers(4, &[5, 6]);
        let mut c = Cursor { buf: &passengers, off: 0 };
        assert_eq!(c.varint(), 4);
        assert_eq!(c.varint(), 2);
        assert_eq!(c.varint(), 5);
        assert_eq!(c.varint(), 6);
        assert_eq!(c.off, passengers.len());
        // Link: bare i32 pair.
        assert_eq!(encode_set_entity_link(3, 9), [0, 0, 0, 3, 0, 0, 0, 9]);
    }

    #[test]
    fn lp_vec3_zero_and_unit() {
        // Zero motion = single 0x00 byte.
        let mut zero = Vec::new();
        write_lp_vec3(&mut zero, 0.0, 0.0, 0.0);
        assert_eq!(zero, [0]);

        // (1, 0, 0): scale = 1 (no partial), markers = 1,
        // pack(v) = round((v/2 + 0.5) * 32766) → pack(1.0)=32766, pack(0.0)=16383.
        let mut out = Vec::new();
        write_lp_vec3(&mut out, 1.0, 0.0, 0.0);
        assert_eq!(out.len(), 6); // 6-byte buffer, no scale varint
        let pack = |v: f64| -> i64 { ((v * 0.5 + 0.5) * 32766.0).round() as i64 };
        let buffer = 1 | (pack(1.0) << 3) | (pack(0.0) << 18) | (pack(0.0) << 33);
        assert_eq!(out[0], (buffer & 0xFF) as u8);
        assert_eq!(out[1], ((buffer >> 8) & 0xFF) as u8);
        assert_eq!(i32::from_be_bytes(out[2..6].try_into().unwrap()), (buffer >> 16) as i32);
    }

    /// E122：`read_lp_vec3` 必须是 `write_lp_vec3` 的严格逆（SB 26 interact
    /// 的 location 也走这条码），且必须正好吃掉写入的字节数。
    #[test]
    fn lp_vec3_round_trips_through_the_reader() {
        for v in [
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0),
            (-0.4, 0.4, 0.0),
            (0.25, -1.75, 3.5),
            (1234.5, -0.5, 0.125),
        ] {
            let mut out = Vec::new();
            write_lp_vec3(&mut out, v.0, v.1, v.2);
            let mut off = 0usize;
            let (x, y, z) = read_lp_vec3(&out, &mut off).expect("must decode");
            assert_eq!(off, out.len(), "reader must consume exactly the writer output (v={v:?})");
            // LpVec3 是相对最大值的 15 位量化：误差与量级成正比。
            let tol = (v.0.abs().max(v.1.abs()).max(v.2.abs()) + 1.0) / 16383.0;
            assert!((x - v.0).abs() <= tol, "x {x} vs {} (tol {tol})", v.0);
            assert!((y - v.1).abs() <= tol, "y {y} vs {} (tol {tol})", v.1);
            assert!((z - v.2).abs() <= tol, "z {z} vs {} (tol {tol})", v.2);
        }
        // 缓冲区不足 → None（不能 panic）。首字节 0 是合法的零向量，
        // 所以这里要用一个非零首字节来触发越界分支。
        let short = [1u8, 2, 3];
        let mut off = 0usize;
        assert!(read_lp_vec3(&short, &mut off).is_none());
        // 首字节 0 = 零向量，只消耗 1 字节。
        let zero = [0u8, 9, 9];
        let mut off = 0usize;
        assert_eq!(read_lp_vec3(&zero, &mut off), Some((0.0, 0.0, 0.0)));
        assert_eq!(off, 1);
    }

    #[test]
    fn set_entity_motion_layout() {        // Zero motion: id + single 0x00.
        let out = encode_set_entity_motion(12, (0.0, 0.0, 0.0));
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 12);
        assert_eq!(c.byte(), 0);
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn teleport_entity_layout() {
        let out = encode_teleport_entity(
            20,
            (8.5, 64.5, -3.5),
            (0.0, -0.0784, 0.0),
            90.0,
            -15.0,
            0,
            false,
        );
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 20);
        assert_eq!(c.f64(), 8.5);
        assert_eq!(c.f64(), 64.5);
        assert_eq!(c.f64(), -3.5);
        assert_eq!(c.f64(), 0.0);
        assert_eq!(c.f64(), -0.0784);
        assert_eq!(c.f64(), 0.0);
        assert_eq!(c.f32(), 90.0);
        assert_eq!(c.f32(), -15.0);
        assert_eq!(c.i32(), 0); // relatives bitmask
        assert_eq!(c.byte(), 0); // onGround
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn e115_simple_varint_packets() {
        // chunk cache center / radius / simulation distance / camera / step.
        let center = encode_set_chunk_cache_center(3, 4);
        let mut c = Cursor { buf: &center, off: 0 };
        assert_eq!(c.varint(), 3);
        assert_eq!(c.varint(), 4);
        assert_eq!(c.off, center.len());
        assert_eq!(encode_set_chunk_cache_radius(10), [10]);
        assert_eq!(encode_set_simulation_distance(8), [8]);
        assert_eq!(encode_set_camera(0), [0]);
        assert_eq!(encode_ticking_step(5), [5]);
        // ticking state: f32 + bool.
        assert_eq!(encode_ticking_state(20.0, false), {
            let mut v = 20.0f32.to_be_bytes().to_vec();
            v.push(0);
            v
        });
        // clear titles / pong.
        assert_eq!(encode_clear_titles(false), [0]);
        assert_eq!(encode_pong_response(42), [0, 0, 0, 42]);
    }

    #[test]
    fn e115_cooldown_and_stop_sound() {
        // cooldown: identifier + varint duration.
        let cd = encode_cooldown("minecraft:ender_pearl", 20);
        let mut c = Cursor { buf: &cd, off: 0 };
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&cd[c.off..c.off + n]).unwrap(), "minecraft:ender_pearl");
        c.off += n;
        assert_eq!(c.varint(), 20);
        assert_eq!(c.off, cd.len());
        // stop_sound: 4 flag combinations.
        assert_eq!(encode_stop_sound(None, None), [0]);
        assert_eq!(encode_stop_sound(Some(3), None), [1, 3]);
        assert_eq!(encode_stop_sound(None, Some("minecraft:ui.click")), {
            let mut v = vec![2];
            v.push(18);
            v.extend_from_slice(b"minecraft:ui.click");
            v
        });
        let both = encode_stop_sound(Some(0), Some("minecraft:ui.click"));
        assert_eq!(both[0], 3);
        assert_eq!(both[1], 0);
        // tab_list: two components (header 4 bytes + footer 4 bytes).
        let tab = encode_tab_list("H", "F");
        assert_eq!(tab[0], crate::nbt::TAG_STRING);
        assert_eq!(tab[1..3], [0, 1]); // u16 len 1
        assert_eq!(tab[3], b'H');
        assert_eq!(tab[4], crate::nbt::TAG_STRING); // footer
        assert_eq!(tab[7], b'F');
        assert_eq!(tab.len(), 8);
    }

    #[test]
    fn e115_cookie_transfer_abilities() {
        // store_cookie: id + varint len + payload.
        let cookie = encode_store_cookie("minecraft:store", &[1, 2, 3]);
        let mut c = Cursor { buf: &cookie, off: 0 };
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&cookie[c.off..c.off + n]).unwrap(), "minecraft:store");
        c.off += n;
        assert_eq!(c.varint(), 3);
        assert_eq!(c.byte(), 1);
        assert_eq!(c.byte(), 2);
        assert_eq!(c.byte(), 3);
        // transfer: host + varint port.
        let tr = encode_transfer("localhost", 25765);
        let mut c = Cursor { buf: &tr, off: 0 };
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&tr[c.off..c.off + n]).unwrap(), "localhost");
        c.off += n;
        assert_eq!(c.varint(), 25765);
        // abilities: flags byte + two f32.
        let ab = encode_player_abilities(true, false, true, false, 0.05, 0.1);
        assert_eq!(ab[0], 1 | 4);
        assert_eq!(f32::from_be_bytes(ab[1..5].try_into().unwrap()), 0.05);
        assert_eq!(f32::from_be_bytes(ab[5..9].try_into().unwrap()), 0.1);
    }

    #[test]
    fn e115_sign_swing_info_remove() {
        // open_sign_editor: packed BlockPos long + varint slot.
        let sign = encode_open_sign_editor((5, 48, 0), 1);
        let mut c = Cursor { buf: &sign, off: 0 };
        let packed = c.i64();
        // Y12@0|Z26@12|X26@38 layout: recompute via the shared packer.
        assert_eq!(packed as u64, crate::block_interaction::pack_block_pos((5, 48, 0)));
        assert_eq!(c.varint(), 1);
        // swing: entity + hand + animation type.
        assert_eq!(encode_swing_animation(7, 0, 1), [7, 0, 1]);
        // info_remove: count + 16-byte uuids.
        let rm = encode_player_info_remove(&[0x0102, 0x0304]);
        assert_eq!(rm[0], 2);
        assert_eq!(&rm[1..17], 0x0102u128.to_be_bytes());
        assert_eq!(&rm[17..33], 0x0304u128.to_be_bytes());
    }

    #[test]
    fn e115_move_rot_packets() {
        // rot: entity + onGround + two quantised angle bytes (90° → 64).
        let rot = encode_move_entity_rot(9, true, 90.0, -15.0);
        assert_eq!(rot[0], 9);
        assert_eq!(rot[1], 1);
        assert_eq!(rot[2], 64); // floor(90 * 256 / 360)
        assert_eq!(rot[3] as i8, -11); // floor(-15 * 256 / 360) = -11
        // pos_rot: entity + packed properties + 3×i16 deltas + angles.
        let pr = encode_move_entity_pos_rot(
            9,
            false,
            (8.5, 64.5, -3.5),
            (9.5, 64.5, -3.5),
            0,
            0.0,
            0.0,
        );
        let mut c = Cursor { buf: &pr, off: 0 };
        assert_eq!(c.varint(), 9);
        assert_eq!(c.varint(), 0); // !onGround, step 0
        // delta x = round(1.0 * 4096) = 4096; y/z = 0.
        let dx = i16::from_be_bytes(pr[c.off..c.off + 2].try_into().unwrap());
        c.off += 2;
        assert_eq!(dx, 4096);
        let dy = i16::from_be_bytes(pr[c.off..c.off + 2].try_into().unwrap());
        c.off += 2;
        assert_eq!(dy, 0);
        let dz = i16::from_be_bytes(pr[c.off..c.off + 2].try_into().unwrap());
        c.off += 2;
        assert_eq!(dz, 0);
        assert_eq!(c.byte(), 0); // yRot
        assert_eq!(c.byte(), 0); // xRot
        assert_eq!(c.off, pr.len());
    }

    #[test]
    fn e115_cursor_item() {
        assert_eq!(encode_set_cursor_item(None, 0), [0]);
        let out = encode_set_cursor_item(Some(100), 3);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 3);
        assert_eq!(c.varint(), 100);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn e116_boss_event_layouts() {
        // ADD: uuid + op 0 + component + f32 + color + overlay + flags.
        let add = encode_boss_event_add(1, "Wither", 0.5, 2, 0, true, false, false);
        let mut c = Cursor { buf: &add, off: 0 };
        assert_eq!(c.i64(), 0); // uuid high
        assert_eq!(c.i64(), 1); // uuid low
        assert_eq!(c.varint(), 0); // ADD
        assert_eq!(c.byte(), crate::nbt::TAG_STRING);
        let n = u16::from_be_bytes(add[c.off..c.off + 2].try_into().unwrap()) as usize;
        c.off += 2;
        assert_eq!(core::str::from_utf8(&add[c.off..c.off + n]).unwrap(), "Wither");
        c.off += n;
        assert_eq!(c.f32(), 0.5);
        assert_eq!(c.varint(), 2); // RED
        assert_eq!(c.varint(), 0); // PROGRESS
        assert_eq!(c.byte(), 1); // darken only
        assert_eq!(c.off, add.len());
        // REMOVE: uuid + op 1.
        let rm = encode_boss_event_remove(1);
        assert_eq!(rm[16], 1);
        assert_eq!(rm.len(), 17);
    }

    #[test]
    fn e116_stats_tag_lookat_layouts() {
        // award_stats: empty map.
        assert_eq!(encode_award_stats(&[]), [0]);
        // Native registry bindings: custom type id 8; play_time id 1;
        // total_world_time id 2. Each entry is type id, stat id, count.
        assert_eq!(encode_award_stats(&[(8, 1, 3), (8, 2, 1)]), [2, 8, 1, 3, 8, 2, 1]);
        // tag_query: transaction + NBT string tag.
        let tq = encode_tag_query(5, "hello");
        let mut c = Cursor { buf: &tq, off: 0 };
        assert_eq!(c.varint(), 5);
        assert_eq!(c.byte(), crate::nbt::TAG_STRING);
        assert_eq!(tq[c.off..c.off + 2], [0, 5]);
        assert_eq!(&tq[c.off + 2..c.off + 7], b"hello");
        // player_look_at: pos form.
        let look = encode_player_look_at(0, (1.0, 2.0, 3.0), None);
        let mut c = Cursor { buf: &look, off: 0 };
        assert_eq!(c.varint(), 0);
        assert_eq!(c.f64(), 1.0);
        assert_eq!(c.f64(), 2.0);
        assert_eq!(c.f64(), 3.0);
        assert_eq!(c.byte(), 0);
        assert_eq!(c.off, look.len());
        // entity form.
        let look2 = encode_player_look_at(1, (0.0, 0.0, 0.0), Some((7, 0)));
        let mut c = Cursor { buf: &look2, off: 0 };
        c.off += 1 + 24;
        assert_eq!(c.byte(), 1);
        assert_eq!(c.varint(), 7);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.off, look2.len());
    }

    #[test]
    fn e116_resource_pack_layouts() {
        // push: uuid + url + hash + required + empty prompt.
        let push = encode_resource_pack_push(1, "http://a/b.zip", "deadbeef", true);
        let mut c = Cursor { buf: &push, off: 0 };
        c.off += 16;
        let url_len = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&push[c.off..c.off + url_len]).unwrap(), "http://a/b.zip");
        c.off += url_len;
        let hash_len = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&push[c.off..c.off + hash_len]).unwrap(), "deadbeef");
        c.off += hash_len;
        assert_eq!(c.byte(), 1); // required
        assert_eq!(c.byte(), 0); // no prompt
        assert_eq!(c.off, push.len());
        // pop: present / absent.
        assert_eq!(encode_resource_pack_pop(None), [0]);
        let pop = encode_resource_pack_pop(Some(2));
        assert_eq!(pop[0], 1);
        assert_eq!(i64::from_be_bytes(pop[1..9].try_into().unwrap()) as u128 >> 64, 0);
    }

    #[test]
    fn e116_chat_completion_delete_layouts() {
        // completions ADD with two entries.
        let cc = encode_custom_chat_completions(0, &["alice", "bob"]);
        let mut c = Cursor { buf: &cc, off: 0 };
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 2);
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&cc[c.off..c.off + n]).unwrap(), "alice");
        c.off += n;
        // delete_chat: indexed signature form.
        assert_eq!(encode_delete_chat(0), [1]);
        assert_eq!(encode_delete_chat(5), [6]);
        // combat packets.
        assert_eq!(encode_player_combat_end(40), [40]);
        assert!(encode_player_combat_enter().is_empty());
        let kill = encode_player_combat_kill(1, "slain");
        assert_eq!(kill[0], 1);
        assert_eq!(kill[1], crate::nbt::TAG_STRING);
    }

    #[test]
    fn e116_forget_chunk_and_section_blocks() {
        // forget chunk: packed (z<<32|x).
        let out = encode_forget_level_chunk(3, -2);
        assert_eq!(out, ((-2i64) << 32 | 3).to_be_bytes());
        // section blocks: one change, positive varlong.
        let out = encode_section_blocks_update(0x0102_0304_0506_0708, &[(0x123, 45)]);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.i64(), 0x0102_0304_0506_0708);
        assert_eq!(c.varint(), 1);
        // varlong 45<<12|0x123 = 0x2D123 → varint64: little-endian 7-bit groups.
        let v = ((45i64) << 12) | 0x123;
        let expected = {
            let mut e = Vec::new();
            p::write_varint64(&mut e, v as u64);
            e
        };
        assert_eq!(&out[c.off..c.off + expected.len()], &expected[..]);
        c.off += expected.len();
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn e116_set_player_team_layouts() {
        // remove: name + method 1 only.
        let rm = encode_set_player_team_team_remove("red");
        let mut c = Cursor { buf: &rm, off: 0 };
        let n = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&rm[c.off..c.off + n]).unwrap(), "red");
        c.off += n;
        assert_eq!(c.byte(), 1);
        assert_eq!(c.off, rm.len());
        // join: method 3 + player list.
        let join = encode_set_player_team_members(3, "red", &["S1Probe"]);
        let mut c = Cursor { buf: &join, off: 0 };
        let n = c.varint() as usize;
        c.off += n;
        assert_eq!(c.byte(), 3);
        assert_eq!(c.varint(), 1);
        let pn = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&join[c.off..c.off + pn]).unwrap(), "S1Probe");
        c.off += pn;
        assert_eq!(c.off, join.len());
    }

    #[test]
    fn e117_border_packets() {
        // initialize_border: 4 f64 + varlong + 3 varint.
        let init = encode_initialize_border((0.0, 0.0), 100.0, 200.0, 0, 29999984, 5, 15);
        let mut c = Cursor { buf: &init, off: 0 };
        assert_eq!(c.f64(), 0.0);
        assert_eq!(c.f64(), 0.0);
        assert_eq!(c.f64(), 100.0);
        assert_eq!(c.f64(), 200.0);
        assert_eq!(c.byte(), 0); // lerpTime 0 → varlong single byte 0
        assert_eq!(c.varint(), 29999984);
        assert_eq!(c.varint(), 5);
        assert_eq!(c.varint(), 15);
        assert_eq!(c.off, init.len());
        // center / size / lerp / warnings.
        let center = encode_set_border_center((1.5, -2.5));
        assert_eq!(f64::from_be_bytes(center[0..8].try_into().unwrap()), 1.5);
        assert_eq!(f64::from_be_bytes(center[8..16].try_into().unwrap()), -2.5);
        assert_eq!(encode_set_border_size(6.0).len(), 8);
        let lerp = encode_set_border_lerp_size(100.0, 200.0, 1000);
        assert_eq!(lerp.len(), 16 + 2); // two f64 + 2-byte varint(1000)
        assert_eq!(encode_set_border_warning_delay(5), [5]);
        assert_eq!(encode_set_border_warning_distance(10), [10]);
    }

    #[test]
    fn e117_rotation_hurt_mount_vehicle() {
        // player_rotation: f32/bool/f32/bool.
        let rot = encode_player_rotation(90.0, false, -15.0, true);
        assert_eq!(f32::from_be_bytes(rot[0..4].try_into().unwrap()), 90.0);
        assert_eq!(rot[4], 0);
        assert_eq!(f32::from_be_bytes(rot[5..9].try_into().unwrap()), -15.0);
        assert_eq!(rot[9], 1);
        // hurt_animation.
        let hurt = encode_hurt_animation(7, 45.0);
        let mut c = Cursor { buf: &hurt, off: 0 };
        assert_eq!(c.varint(), 7);
        assert_eq!(c.f32(), 45.0);
        // mount_screen_open.
        let mount = encode_mount_screen_open(2, 3, 9);
        let mut c = Cursor { buf: &mount, off: 0 };
        assert_eq!(c.varint(), 2);
        assert_eq!(c.varint(), 3);
        assert_eq!(c.i32(), 9);
        // move_vehicle.
        let mv = encode_move_vehicle((1.0, 2.0, 3.0), 90.0, 0.0);
        let mut c = Cursor { buf: &mv, off: 0 };
        assert_eq!(c.f64(), 1.0);
        assert_eq!(c.f64(), 2.0);
        assert_eq!(c.f64(), 3.0);
        assert_eq!(c.f32(), 90.0);
        assert_eq!(c.f32(), 0.0);
        assert_eq!(c.off, mv.len());
    }

    #[test]
    fn e117_merchant_offers_layout() {
        let offer = MerchantOfferWire {
            cost_a: (339, 1),    // emerald
            cost_b: None,
            result: (7788, 2),
            out_of_stock: false,
            uses: 0,
            max_uses: 4,
            xp: 2,
            special_price_diff: 0,
            price_multiplier: 0.05,
            demand: 0,
        };
        let out = encode_merchant_offers(1, &[offer], 2, 10, false, false);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 1); // containerId
        assert_eq!(c.varint(), 1); // offer count
        // cost A: holder 340 + count 1 + empty predicate
        assert_eq!(c.varint(), 339);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 0);
        // result: count FIRST (ItemStack), then holder 7789.
        assert_eq!(c.varint(), 2);
        assert_eq!(c.varint(), 7788);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.byte(), 0); // no cost B
        assert_eq!(c.byte(), 0); // not out of stock
        assert_eq!(c.i32(), 0); // uses
        assert_eq!(c.i32(), 4); // maxUses
        assert_eq!(c.i32(), 2); // xp
        assert_eq!(c.i32(), 0); // specialPriceDiff
        assert_eq!(c.f32(), 0.05);
        assert_eq!(c.i32(), 0); // demand
        assert_eq!(c.varint(), 2); // level
        assert_eq!(c.varint(), 10); // xp
        assert_eq!(c.byte(), 0); // showProgress
        assert_eq!(c.byte(), 0); // canRestock
        assert_eq!(c.off, out.len());
    }

    #[test]
    fn e118_small_packets() {
        // reset_score: owner + nullable objective.
        let rs = encode_reset_score("S1Probe", Some("obj"));
        let mut c = Cursor { buf: &rs, off: 0 };
        let n = c.varint() as usize;
        c.off += n;
        assert_eq!(c.byte(), 1);
        let m = c.varint() as usize;
        assert_eq!(core::str::from_utf8(&rs[c.off..c.off + m]).unwrap(), "obj");
        assert_eq!(encode_reset_score("x", None), [1, b'x', 0]);
        // server_links: known-type entries.
        let sl = encode_server_links(&[(0, "http://a")]);
        assert_eq!(sl, [1, 0, 0, 8, b'h', b't', b't', b'p', b':', b'/', b'/', b'a']);
        // custom_report_details.
        assert_eq!(encode_custom_report_details(&[("k", "v")]).len(), 5);
        // low_disk_space_warning: unit.
        assert!(encode_low_disk_space_warning().is_empty());
        // post_effects.
        assert_eq!(
            encode_post_effects(&["minecraft:speed"])[..2],
            [1, 15]
        );
        // projectile_power.
        let pp = encode_projectile_power(4, 3.0);
        assert_eq!(pp[0], 4);
        assert_eq!(f64::from_be_bytes(pp[1..9].try_into().unwrap()), 3.0);
        // game_test_highlight_pos: two packed longs.
        let gt = encode_game_test_highlight_pos((1, 2, 3), (4, 5, 6));
        assert_eq!(gt.len(), 16);
        assert_eq!(i64::from_be_bytes(gt[0..8].try_into().unwrap()) as u64,
            crate::block_interaction::pack_block_pos((1, 2, 3)));
        // test_instance_block_status: component + optional size.
        let ti = encode_test_instance_block_status("ok", None);
        assert_eq!(ti[0], crate::nbt::TAG_STRING);
        assert_eq!(*ti.last().unwrap(), 0);
        // add_transient_block: pos long + varint state.
        let at = encode_add_transient_block((0, 64, 0), 42);
        assert_eq!(i64::from_be_bytes(at[0..8].try_into().unwrap()) as u64,
            crate::block_interaction::pack_block_pos((0, 64, 0)));
        assert_eq!(at[8], 42); // varint state 42 (single byte)
        // entity_position_sync.
        let eps = encode_entity_position_sync(5, (1.0, 2.0, 3.0), 10.0, 20.0, true);
        let mut c = Cursor { buf: &eps, off: 0 };
        assert_eq!(c.varint(), 5);
        assert_eq!(c.varint(), 0); // LINEAR
        assert_eq!(c.f64(), 1.0);
        assert_eq!(c.f64(), 2.0);
        assert_eq!(c.f64(), 3.0);
        assert_eq!(c.f32(), 10.0);
        assert_eq!(c.f32(), 20.0);
        assert_eq!(c.byte(), 1);
        assert_eq!(c.off, eps.len());
    }

    #[test]
    fn e118_chat_chain() {
        // player_chat: globalIndex + sender + index + no-sig + body + no-unsigned
        // + pass-through mask + chatType holder + name + no target.
        let pc = encode_player_chat(1, 0x42, 2, "hi", 0);
        let mut c = Cursor { buf: &pc, off: 0 };
        assert_eq!(c.varint(), 1);
        c.off += 16; // sender uuid
        assert_eq!(c.varint(), 2);
        assert_eq!(c.byte(), 0); // no signature
        let n = c.varint() as usize; // content len
        assert_eq!(core::str::from_utf8(&pc[c.off..c.off + n]).unwrap(), "hi");
        c.off += n;
        assert_eq!(c.i64(), 0); // timestamp
        assert_eq!(c.i64(), 0); // salt
        assert_eq!(c.varint(), 0); // lastSeen empty
        assert_eq!(c.byte(), 0); // no unsigned content
        assert_eq!(c.varint(), 0); // FilterMask PASS_THROUGH
        assert_eq!(c.varint(), 1); // chatType holder (0+1)
        assert_eq!(c.byte(), crate::nbt::TAG_STRING);
        let tlen = u16::from_be_bytes(pc[c.off..c.off + 2].try_into().unwrap()) as usize;
        c.off += 2;
        assert_eq!(core::str::from_utf8(&pc[c.off..c.off + tlen]).unwrap(), "hi");
        c.off += tlen;
        assert_eq!(c.byte(), 0); // no target
        assert_eq!(c.off, pc.len());
        // disguised_chat: message component + holder + name component + no target.
        let dc = encode_disguised_chat("yo", 0);
        assert_eq!(dc[0], crate::nbt::TAG_STRING);
        // team ADD: parameters chain.
        let ta = encode_set_player_team_add("red", "Team", "[", "]", 0, 0, 14, 3);
        let mut c = Cursor { buf: &ta, off: 0 };
        let n = c.varint() as usize;
        c.off += n;
        assert_eq!(c.byte(), 0); // METHOD_ADD
        // three components + two varints + color + options.
        let mut comps = 0;
        while comps < 3 {
            assert_eq!(c.byte(), crate::nbt::TAG_STRING);
            let l = u16::from_be_bytes(ta[c.off..c.off + 2].try_into().unwrap()) as usize;
            c.off += 2 + l;
            comps += 1;
        }
        assert_eq!(c.varint(), 0); // nametagVisibility
        assert_eq!(c.varint(), 0); // collisionRule
        assert_eq!(c.varint(), 14); // color
        assert_eq!(c.byte(), 3); // options
        assert_eq!(c.off, ta.len());
    }

    #[test]
    fn e119_recipe_book_displays() {
        // shaped: width/height/cells/result/station.
        let display = RecipeDisplayWire::Shaped {
            width: 2,
            height: 1,
            cells: vec![Some((100, 1)), None],
            result: (200, 3),
            station: 7,
        };
        let mut out = Vec::new();
        write_recipe_display(&mut out, &display);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), RDISP_SHAPED);
        assert_eq!(c.varint(), 2);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 2); // cell count
        // cell 0 = item_stack: type 5 + holder 101 + count 1 + empty patch.
        assert_eq!(c.varint(), SDISP_ITEM_STACK);
        assert_eq!(c.varint(), 100);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        // cell 1 = empty (unit).
        assert_eq!(c.varint(), SDISP_EMPTY);
        // result item_stack.
        assert_eq!(c.varint(), SDISP_ITEM_STACK);
        assert_eq!(c.varint(), 200);
        assert_eq!(c.varint(), 3);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        // station = plain item display (type 4).
        assert_eq!(c.varint(), 4);
        assert_eq!(c.varint(), 7); // 7+1
        assert_eq!(c.off, out.len());

        // furnace: ingredient + any_fuel + result + station + duration + xp.
        let furnace = RecipeDisplayWire::Furnace {
            ingredient: (100, 1),
            result: (200, 1),
            station: 7,
            duration: 200,
            experience: 0.35,
        };
        let mut out = Vec::new();
        write_recipe_display(&mut out, &furnace);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), RDISP_FURNACE);
        assert_eq!(c.varint(), SDISP_ITEM_STACK);
        c.off += 4; // item_stack body: holder(1) + count(1) + patch zeros (2)
        assert_eq!(c.varint(), SDISP_ANY_FUEL);
        c.off += 6; // result item_stack: type(1) + holder(2B) + count(1) + patch(2)
        assert_eq!(c.varint(), 4); // station type
        assert_eq!(c.varint(), 7);
        assert_eq!(c.varint(), 200);
        assert_eq!(c.f32(), 0.35);
        assert_eq!(c.off, out.len());

        // full packet: one entry, category, replace.
        let entry = RecipeBookEntryWire {
            display: furnace,
            notification: true,
            highlight: false,
        };
        let pkt = encode_recipe_book_add(&[(5, &entry, RCAT_FURNACE_MISC)], false);
        let mut c = Cursor { buf: &pkt, off: 0 };
        assert_eq!(c.varint(), 1); // entry count
        assert_eq!(c.varint(), 5); // entry id
        // display bytes start with RDISP_FURNACE
        assert_eq!(c.varint(), RDISP_FURNACE);
        // jump: the rest of the display is furnace(2+4+5+2+1+4) + category…
        // instead of replaying, re-decode from the tail.
        let tail = &pkt[c.off..];
        // furnace display after RDISP: item_stack(1+1+1+1+1=5?) … compute:
        // holder(varint 101=1B)+count(1B)+patch(2B) = 5; any_fuel=1;
        // result stack=5; station item=type(1)+holder(1)=2; duration=2; xp=4.
        let display_len = 20; // furnace content after the RDISP byte
        let after = &tail[display_len..]; // display_len must equal 19
        let mut c2 = Cursor { buf: after, off: 0 };
        assert_eq!(c2.varint(), 0); // group absent
        assert_eq!(c2.varint(), RCAT_FURNACE_MISC);
        assert_eq!(c2.byte(), 0); // no craftingRequirements
        assert_eq!(c2.byte(), 1); // notification flag
        assert_eq!(c2.byte(), 0); // replace=false
        assert_eq!(c2.off, after.len());
    }

    #[test]
    fn e119_place_ghost_recipe() {
        let display = RecipeDisplayWire::Shapeless {
            ingredients: vec![(100, 2)],
            result: (200, 1),
            station: 7,
        };
        let out = encode_place_ghost_recipe(3, &display);
        let mut c = Cursor { buf: &out, off: 0 };
        assert_eq!(c.varint(), 3); // containerId
        assert_eq!(c.varint(), RDISP_SHAPELESS);
        assert_eq!(c.varint(), 1); // ingredient count
        assert_eq!(c.varint(), SDISP_ITEM_STACK);
        assert_eq!(c.varint(), 100);
        assert_eq!(c.varint(), 2);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), SDISP_ITEM_STACK);
        assert_eq!(c.varint(), 200);
        assert_eq!(c.varint(), 1);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 0);
        assert_eq!(c.varint(), 4);
        assert_eq!(c.varint(), 7);
        assert_eq!(c.off, out.len());
    }
}

#[cfg(test)]
mod official_item_packet_tests {
    use super::*;
    #[test]
    fn optional_item_helpers_match_actual_official_packet_codecs() {
        let f:serde_json::Value=serde_json::from_str(include_str!("../tests/fixtures/item_packet_envelopes_26_3.json")).unwrap();
        let expected=|name:&str| hex::decode(f[name].as_str().unwrap()).unwrap();
        assert_eq!(encode_set_cursor_item(Some(1),3),expected("cursor_stone3"));
        assert_eq!(encode_set_cursor_item(None,0),expected("cursor_empty"));
        assert_eq!(encode_set_cursor_item(Some(0),1),expected("cursor_air"));
        assert_eq!(encode_set_player_inventory(9,&crate::inventory::Stack::of(1,3)),expected("player_inventory"));
        assert_eq!(encode_set_equipment(7,&[
            EquipmentSlot {slot:0,item:Some(("stone",1)),count:3},
            EquipmentSlot {slot:1,item:None,count:0},
        ]),expected("equipment"));
        assert_eq!(crate::block_interaction::encode_item_entity_data(42,1,3),expected("item_entity"));
        assert_eq!(crate::block_interaction::encode_item_entity_data(42,0,0),expected("empty_item_entity"));
    }
}
