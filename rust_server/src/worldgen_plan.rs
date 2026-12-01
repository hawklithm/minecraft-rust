use crate::nbt::{Compound, Tag};
use crate::terrain::DimensionProfile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldgenPlan {
    pub overworld_dimension_type: String,
    pub overworld_generator_type: String,
    pub overworld_noise_settings: String,
    pub overworld_biome_source: String,
    pub preserved_unexecuted_dimensions: Vec<String>,
    pub profile: DimensionProfile,
}

impl WorldgenPlan {
    pub fn from_saved_data(
        saved: &crate::world_gen_saved_data::WorldGenSavedData,
    ) -> Result<Self, String> {
        let data = saved
            .root()
            .get_compound("data")
            .ok_or("world_gen_settings lacks data")?;
        if !bool_field(data, "generate_structures", "world_gen_settings data")? {
            return Err("unsupported world_gen_settings generate_structures: expected true".into());
        }
        if bool_field(data, "bonus_chest", "world_gen_settings data")? {
            return Err("unsupported world_gen_settings bonus_chest: expected false".into());
        }
        let dimensions = data
            .get_compound("dimensions")
            .ok_or("world_gen_settings data.dimensions must be a compound")?;
        if dimensions.len() != 3 {
            return Err(format!(
                "unsupported world_gen_settings dimension set: expected exactly the three Native default dimensions, found {}",
                dimensions.len()
            ));
        }
        let overworld = dimensions.get_compound("minecraft:overworld")
            .ok_or("world_gen_settings lacks dimension minecraft:overworld")?;
        validate_dimension_type(overworld, "minecraft:overworld", "minecraft:overworld")?;
        let generator = overworld.get_compound("generator")
            .ok_or("dimension minecraft:overworld lacks generator")?;
        let generator_type = string_field(generator, "type", "minecraft:overworld")?;
        let (noise_settings, biome_source, profile) = match generator_type {
            "minecraft:noise" => {
                validate_noise_generator(generator, "minecraft:overworld", "minecraft:overworld", "minecraft:overworld", 2)?;
                ("minecraft:overworld".to_string(), "minecraft:overworld".to_string(), DimensionProfile::OVERWORLD)
            }
            "minecraft:flat" => {
                validate_default_flat_generator(generator)?;
                (String::new(), "minecraft:plains".to_string(), DimensionProfile::FLAT)
            }
            other => return Err(format!("unsupported overworld generator: {other}")),
        };
        for (key, dimension_type, noise, biome, fields) in [
            ("minecraft:the_nether", "minecraft:the_nether", "minecraft:nether", "minecraft:nether", 2),
            ("minecraft:the_end", "minecraft:the_end", "minecraft:end", "minecraft:the_end", 1),
        ] {
            let dimension = dimensions.get_compound(key)
                .ok_or_else(|| format!("world_gen_settings lacks dimension {key}"))?;
            validate_dimension_type(dimension, key, dimension_type)?;
            let generator = dimension.get_compound("generator")
                .ok_or_else(|| format!("dimension {key} lacks generator"))?;
            validate_noise_generator(generator, key, noise, biome, fields)?;
        }
        Ok(Self {
            overworld_dimension_type: "minecraft:overworld".to_string(),
            overworld_generator_type: generator_type.to_string(),
            overworld_noise_settings: noise_settings,
            overworld_biome_source: biome_source,
            preserved_unexecuted_dimensions: vec![
                "minecraft:the_nether".to_string(),
                "minecraft:the_end".to_string(),
            ],
            profile,
        })
    }

    pub fn profile(&self) -> DimensionProfile {
        self.profile
    }

    pub fn is_flat(&self) -> bool {
        self.overworld_generator_type == "minecraft:flat"
    }

    pub fn sea_level(&self) -> i32 {
        self.profile.sea_level
    }

    /// Generate only the plan's executable Overworld preset. The Nether has
    /// its own explicit `worldgen::generate_nether_chunk` entry and is never
    /// selected implicitly from this Overworld plan.
    pub fn generate_chunk(
        &self,
        chunk_x: i32,
        chunk_z: i32,
        seed: u64,
    ) -> crate::worldgen::WorldChunk {
        if self.overworld_generator_type == "minecraft:flat" {
            crate::worldgen::generate_flat_chunk(chunk_x, chunk_z, seed)
        } else {
            crate::worldgen::generate_chunk_with_profile(chunk_x, chunk_z, seed, self.profile)
        }
    }
}

fn validate_dimension_type(dimension: &Compound, key: &str, expected: &str) -> Result<(), String> {
    if dimension.len() != 2 {
        return Err(format!("unsupported fields in dimension {key}"));
    }
    let actual = string_field(dimension, "type", key)?;
    if actual != expected {
        return Err(format!("unsupported dimension type for {key}: {actual} (expected {expected})"));
    }
    Ok(())
}

fn validate_noise_generator(
    generator: &Compound,
    key: &str,
    noise_settings: &str,
    biome_source: &str,
    biome_fields: usize,
) -> Result<(), String> {
    if generator.len() != 3 {
        return Err(format!("unsupported fields in generator for {key}"));
    }
    let generator_type = string_field(generator, "type", key)?;
    if generator_type != "minecraft:noise" {
        return Err(format!("unsupported generator for {key}: {generator_type}"));
    }
    let settings = string_field(generator, "settings", key)?;
    if settings != noise_settings {
        return Err(format!("unsupported noise settings for {key}: {settings} (expected {noise_settings})"));
    }
    let biome = generator.get_compound("biome_source")
        .ok_or_else(|| format!("dimension {key} lacks biome_source"))?;
    if biome.len() != biome_fields {
        return Err(format!("unsupported fields in biome source for {key}"));
    }
    let biome_type = string_field(biome, "type", key)?;
    let expected_type = if key == "minecraft:the_end" { "minecraft:the_end" } else { "minecraft:multi_noise" };
    if biome_type != expected_type {
        return Err(format!("unsupported biome source for {key}: {biome_type}"));
    }
    let actual = if key == "minecraft:the_end" { biome_type.to_string() } else {
        string_field(biome, "preset", key)?.to_string()
    };
    if actual != biome_source {
        return Err(format!("unsupported biome source preset for {key}: {actual} (expected {biome_source})"));
    }
    Ok(())
}

fn validate_default_flat_generator(generator: &Compound) -> Result<(), String> {
    if generator.len() != 3 {
        return Err("unsupported fields in flat generator".into());
    }
    let settings = generator.get_compound("settings").ok_or("unsupported flat generator lacks settings")?;
    if settings.len() != 5 {
        return Err("unsupported fields in default flat settings".into());
    }
    if string_field(settings, "biome", "flat settings")? != "minecraft:plains" {
        return Err("unsupported flat biome: expected minecraft:plains".into());
    }
    for flag in ["features", "lakes"] {
        if !matches!(settings.get(flag), Some(Tag::Byte(0))) {
            return Err(format!("unsupported flat settings {flag}: expected TAG_Byte 0"));
        }
    }
    let layers = settings.get_list("layers").ok_or("flat settings layers must be a list")?;
    if layers.len() != 3 {
        return Err("unsupported default flat layers".into());
    }
    for (layer, (block, height)) in layers.iter().zip([
        ("minecraft:bedrock", 1), ("minecraft:dirt", 2), ("minecraft:grass_block", 1),
    ]) {
        let Tag::Compound(layer) = layer else { return Err("flat layer must be a compound".into()) };
        if layer.len() != 2 || string_field(layer, "block", "flat layer")? != block
            || !matches!(layer.get("height"), Some(Tag::Byte(value)) if *value == height) {
            return Err(format!("unsupported default flat layer: expected {block} height {height}"));
        }
    }
    let structures = settings.get_list("structure_overrides").ok_or("flat structure_overrides must be a list")?;
    let expected = [Tag::String("minecraft:strongholds".into()), Tag::String("minecraft:villages".into())];
    if structures != &expected {
        return Err("unsupported flat structure_overrides".into());
    }
    let biome = generator.get_compound("biome_source").ok_or("flat generator lacks biome_source")?;
    if biome.len() != 2 || string_field(biome, "type", "flat biome_source")? != "minecraft:fixed"
        || string_field(biome, "biome", "flat biome_source")? != "minecraft:plains" {
        return Err("unsupported flat biome_source".into());
    }
    Ok(())
}

fn string_field<'a>(compound: &'a Compound, name: &str, context: &str) -> Result<&'a str, String> {
    match compound.get(name) {
        Some(Tag::String(value)) => Ok(value),
        _ => Err(format!("{context}.{name} must be a string")),
    }
}

fn bool_field(compound: &Compound, name: &str, context: &str) -> Result<bool, String> {
    match compound.get(name) {
        Some(Tag::Byte(value)) => Ok(*value != 0),
        _ => Err(format!("{context}.{name} must be TAG_Byte")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_gen_saved_data::WorldGenSavedData;

    fn saved() -> WorldGenSavedData {
        WorldGenSavedData::fresh(42).unwrap()
    }

    fn mutate<F>(_label: &str, change: F) -> WorldGenSavedData
    where
        F: FnOnce(&mut Compound),
    {
        let original = saved();
        let mut root = original.root().clone();
        change(&mut root);
        let raw = crate::nbt::to_bytes(&root, "");
        WorldGenSavedData::from_root(root, raw).unwrap()
    }

    #[test]
    fn valid_default_flat_plan_uses_native_overworld_bounds() {
        let saved = WorldGenSavedData::fresh_with_preset(
            42, crate::world_gen_saved_data::WorldPreset::Flat,
        ).unwrap();
        let plan = WorldgenPlan::from_saved_data(&saved).unwrap();
        assert_eq!(plan.overworld_dimension_type, "minecraft:overworld");
        assert_eq!(plan.overworld_generator_type, "minecraft:flat");
        assert_eq!(plan.overworld_biome_source, "minecraft:plains");
        assert_eq!(plan.profile(), DimensionProfile::FLAT);
        assert!(plan.is_flat());
        assert_eq!(plan.sea_level(), -63);
        let chunk = plan.generate_chunk(0, 0, 42);
        assert_eq!(chunk.min_y(), -64);
        assert_eq!(chunk.block_at(0, -61, 0), crate::worldgen::GRASS_BLOCK);
        assert_eq!(chunk.height_surface(0, 0), -60);
    }

    #[test]
    fn native_default_dimensions_select_the_executable_overworld_plan() {
        let plan = WorldgenPlan::from_saved_data(&saved()).unwrap();
        assert_eq!(plan.overworld_dimension_type, "minecraft:overworld");
        assert_eq!(plan.overworld_generator_type, "minecraft:noise");
        assert_eq!(plan.overworld_noise_settings, "minecraft:overworld");
        assert_eq!(plan.overworld_biome_source, "minecraft:overworld");
        assert_eq!(plan.profile(), DimensionProfile::OVERWORLD);
        assert_eq!(
            plan.preserved_unexecuted_dimensions,
            ["minecraft:the_nether", "minecraft:the_end"]
        );
    }

    #[test]
    fn changed_world_flags_are_rejected_instead_of_ignored() {
        for (field, value, expected) in [
            ("generate_structures", false, "unsupported world_gen_settings generate_structures"),
            ("bonus_chest", true, "unsupported world_gen_settings bonus_chest"),
        ] {
            let changed = mutate(field, |root| {
                let mut data = root.get_compound("data").unwrap().clone();
                data.put_bool(field, value);
                root.put_compound("data", data);
            });
            let error = WorldgenPlan::from_saved_data(&changed).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        let missing = mutate("missing_generate_structures", |root| {
            let mut data = root.get_compound("data").unwrap().clone();
            data.remove("generate_structures");
            root.put_compound("data", data);
        });
        let error = WorldgenPlan::from_saved_data(&missing).unwrap_err();
        assert!(error.contains("data.generate_structures must be TAG_Byte"), "{error}");
        let wrong_type = mutate("wrong_bonus_chest_type", |root| {
            let mut data = root.get_compound("data").unwrap().clone();
            data.put_int("bonus_chest", 0);
            root.put_compound("data", data);
        });
        let error = WorldgenPlan::from_saved_data(&wrong_type).unwrap_err();
        assert!(error.contains("data.bonus_chest must be TAG_Byte"), "{error}");
    }

    #[test]
    fn changed_overworld_generator_is_rejected_instead_of_ignored() {
        let changed = mutate("changed_generator", |root| {
            let mut data = root.get_compound("data").unwrap().clone();
            let mut dimensions = data.get_compound("dimensions").unwrap().clone();
            let mut overworld = dimensions
                .get_compound("minecraft:overworld")
                .unwrap()
                .clone();
            let mut generator = overworld.get_compound("generator").unwrap().clone();
            generator.put_string("settings", "minecraft:large_biomes");
            overworld.put_compound("generator", generator);
            dimensions.put_compound("minecraft:overworld", overworld);
            data.put_compound("dimensions", dimensions);
            root.put_compound("data", data);
        });
        let error = WorldgenPlan::from_saved_data(&changed).unwrap_err();
        assert!(error.contains("unsupported noise settings"), "{error}");
    }

    #[test]
    fn changed_biome_source_is_rejected_instead_of_ignored() {
        let changed = mutate("changed_biome_source", |root| {
            let mut data = root.get_compound("data").unwrap().clone();
            let mut dimensions = data.get_compound("dimensions").unwrap().clone();
            let mut overworld = dimensions
                .get_compound("minecraft:overworld")
                .unwrap()
                .clone();
            let mut generator = overworld.get_compound("generator").unwrap().clone();
            let mut biome = generator.get_compound("biome_source").unwrap().clone();
            biome.put_string("preset", "minecraft:nether");
            generator.put_compound("biome_source", biome);
            overworld.put_compound("generator", generator);
            dimensions.put_compound("minecraft:overworld", overworld);
            data.put_compound("dimensions", dimensions);
            root.put_compound("data", data);
        });
        let error = WorldgenPlan::from_saved_data(&changed).unwrap_err();
        assert!(error.contains("unsupported biome source preset"), "{error}");
    }

    #[test]
    fn changed_nether_and_end_settings_are_also_rejected() {
        for (dimension, expected) in [
            ("minecraft:the_nether", "unsupported noise settings"),
            ("minecraft:the_end", "unsupported noise settings"),
        ] {
            let changed = mutate(dimension, |root| {
                let mut data = root.get_compound("data").unwrap().clone();
                let mut dimensions = data.get_compound("dimensions").unwrap().clone();
                let mut entry = dimensions.get_compound(dimension).unwrap().clone();
                let mut generator = entry.get_compound("generator").unwrap().clone();
                generator.put_string("settings", "minecraft:overworld");
                entry.put_compound("generator", generator);
                dimensions.put_compound(dimension, entry);
                data.put_compound("dimensions", dimensions);
                root.put_compound("data", data);
            });
            let error = WorldgenPlan::from_saved_data(&changed).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn malformed_or_unsupported_dimension_variants_fail_closed() {
        for (case, dimension, edit) in [
            ("overworld_flat", "minecraft:overworld", 0),
            ("nether_flat", "minecraft:the_nether", 0),
            ("end_flat", "minecraft:the_end", 0),
            ("extra_dimension_field", "minecraft:overworld", 1),
            ("missing_generator_field", "minecraft:the_end", 2),
            ("extra_end_biome_field", "minecraft:the_end", 3),
        ] {
            let mut root = saved().root().clone();
            {
                let mut data = root.get_compound("data").unwrap().clone();
                let mut dimensions = data.get_compound("dimensions").unwrap().clone();
                let mut entry = dimensions.get_compound(dimension).unwrap().clone();
                match edit {
                    0 => {
                        let mut generator = entry.get_compound("generator").unwrap().clone();
                        generator.put_string("type", "minecraft:flat");
                        entry.put_compound("generator", generator);
                    }
                    1 => { entry.put_string("unsupported", "value"); }
                    2 => {
                        let mut generator = entry.get_compound("generator").unwrap().clone();
                        generator.remove("settings");
                        entry.put_compound("generator", generator);
                    }
                    3 => {
                        let mut generator = entry.get_compound("generator").unwrap().clone();
                        let mut biome = generator.get_compound("biome_source").unwrap().clone();
                        biome.put_string("preset", "minecraft:end");
                        generator.put_compound("biome_source", biome);
                        entry.put_compound("generator", generator);
                    }
                    _ => unreachable!(),
                }
                dimensions.put_compound(dimension, entry);
                data.put_compound("dimensions", dimensions);
                root.put_compound("data", data);
            }
            let raw = crate::nbt::to_bytes(&root, "");
            let changed = WorldGenSavedData::from_root(root, raw).unwrap();
            let error = WorldgenPlan::from_saved_data(&changed).unwrap_err();
            assert!(error.contains("unsupported"), "{case}: {error}");
        }
    }

    #[test]
    fn custom_dimension_set_is_rejected_before_generation() {
        let changed = mutate("custom_dimension", |root| {
            let mut data = root.get_compound("data").unwrap().clone();
            let mut dimensions = data.get_compound("dimensions").unwrap().clone();
            let mut custom = Compound::new();
            custom.put_string("type", "minecraft:overworld");
            let mut generator = Compound::new();
            generator.put_string("type", "minecraft:noise");
            generator.put_string("settings", "minecraft:overworld");
            let mut biome = Compound::new();
            biome.put_string("type", "minecraft:multi_noise");
            biome.put_string("preset", "minecraft:overworld");
            generator.put_compound("biome_source", biome);
            custom.put_compound("generator", generator);
            dimensions.put_compound("example:custom", custom);
            data.put_compound("dimensions", dimensions);
            root.put_compound("data", data);
        });
        let error = WorldgenPlan::from_saved_data(&changed).unwrap_err();
        assert!(
            error.contains("unsupported world_gen_settings dimension set"),
            "{error}"
        );
    }

    #[test]
    fn missing_overworld_is_rejected_before_generation() {
        let changed = mutate("missing_overworld", |root| {
            let mut data = root.get_compound("data").unwrap().clone();
            let mut dimensions = data.get_compound("dimensions").unwrap().clone();
            dimensions.remove("minecraft:overworld");
            data.put_compound("dimensions", dimensions);
            root.put_compound("data", data);
        });
        let error = WorldgenPlan::from_saved_data(&changed).unwrap_err();
        assert!(
            error.contains("unsupported world_gen_settings dimension set"),
            "{error}"
        );
    }
}
