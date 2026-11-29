use crate::nbt::{Compound, Tag};
use crate::terrain::DimensionProfile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldgenPlan {
    pub overworld_dimension_type: String,
    pub overworld_generator_type: String,
    pub overworld_noise_settings: String,
    pub overworld_biome_source: String,
    pub preserved_unexecuted_dimensions: Vec<String>,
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
        let expected = [
            (
                "minecraft:overworld",
                "minecraft:overworld",
                "minecraft:overworld",
                "minecraft:overworld",
            ),
            (
                "minecraft:the_nether",
                "minecraft:the_nether",
                "minecraft:nether",
                "minecraft:nether",
            ),
            (
                "minecraft:the_end",
                "minecraft:the_end",
                "minecraft:end",
                "minecraft:the_end",
            ),
        ];
        if dimensions.len() != expected.len() {
            return Err(format!(
                "unsupported world_gen_settings dimension set: expected exactly the three Native default dimensions, found {}",
                dimensions.len()
            ));
        }
        for (key, dimension_type, noise_settings, biome_source) in expected {
            let dimension = dimensions
                .get_compound(key)
                .ok_or_else(|| format!("world_gen_settings lacks dimension {key}"))?;
            if dimension.len() != 2 {
                return Err(format!("unsupported fields in dimension {key}"));
            }
            let actual_type = string_field(dimension, "type", key)?;
            if actual_type != dimension_type {
                return Err(format!(
                    "unsupported dimension type for {key}: {actual_type} (expected {dimension_type})"
                ));
            }
            let generator = dimension
                .get_compound("generator")
                .ok_or_else(|| format!("dimension {key} lacks generator"))?;
            if generator.len() != 3 {
                return Err(format!("unsupported fields in generator for {key}"));
            }
            let generator_type = string_field(generator, "type", key)?;
            if generator_type != "minecraft:noise" {
                return Err(format!(
                    "unsupported generator for {key}: {generator_type}; only the pinned Native noise generator is executable"
                ));
            }
            let settings = string_field(generator, "settings", key)?;
            if settings != noise_settings {
                return Err(format!(
                    "unsupported noise settings for {key}: {settings} (expected {noise_settings})"
                ));
            }
            let biome = generator
                .get_compound("biome_source")
                .ok_or_else(|| format!("dimension {key} lacks biome_source"))?;
            let expected_biome_fields = if key == "minecraft:the_end" { 1 } else { 2 };
            if biome.len() != expected_biome_fields {
                return Err(format!("unsupported fields in biome source for {key}"));
            }
            let biome_type = string_field(biome, "type", key)?;
            let expected_biome_type = if key == "minecraft:the_end" {
                "minecraft:the_end"
            } else {
                "minecraft:multi_noise"
            };
            if biome_type != expected_biome_type {
                return Err(format!("unsupported biome source for {key}: {biome_type}"));
            }
            let actual_biome_source = if key == "minecraft:the_end" {
                biome_type.to_string()
            } else {
                string_field(biome, "preset", key)?.to_string()
            };
            if actual_biome_source != biome_source {
                return Err(format!(
                    "unsupported biome source preset for {key}: {actual_biome_source} (expected {biome_source})"
                ));
            }
        }
        Ok(Self {
            overworld_dimension_type: "minecraft:overworld".to_string(),
            overworld_generator_type: "minecraft:noise".to_string(),
            overworld_noise_settings: "minecraft:overworld".to_string(),
            overworld_biome_source: "minecraft:overworld".to_string(),
            preserved_unexecuted_dimensions: vec![
                "minecraft:the_nether".to_string(),
                "minecraft:the_end".to_string(),
            ],
        })
    }

    pub fn profile(&self) -> DimensionProfile {
        DimensionProfile::OVERWORLD
    }

    pub fn generate_chunk(
        &self,
        chunk_x: i32,
        chunk_z: i32,
        seed: u64,
    ) -> crate::worldgen::WorldChunk {
        crate::worldgen::generate_chunk_with_profile(chunk_x, chunk_z, seed, self.profile())
    }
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
