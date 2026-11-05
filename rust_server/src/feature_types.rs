//! Feature types (L3-304 part 1), replicated from
//! `net.minecraft.world.level.levelgen.feature.FeatureTypes.bootstrap`
//! (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E25):
//!  - 57 built-in feature types, bootstrap call order == FEATURE_TYPE
//!    registry ID (bamboo=0 ... waterlogged_vegetation_patch=56). 26.3 adds
//!    netherrack_replace_blobs, projected_random_patchy_square,
//!    simple_random_selector, speleothem(_cluster), spring_feature,
//!    stepped_column_cluster, waterlogged_vegetation_patch etc. on top of
//!    the classic set.
//!  - `Feature.place(WorldGenLevel, ChunkGenerator, RandomSource, BlockPos)`
//!    is the only behavioral entry point; each type's placement algorithm is
//!    world-simulation (L4 territory). This module fixes the registry surface.

use crate::feature_types_data::FEATURE_TYPE_IDS;
use crate::registry::{Identifier, Registry};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy)]
pub struct FeatureType {
    pub id: usize,
    pub path: &'static str,
}

#[derive(Debug, Clone)]
pub struct FeatureTypeRegistry {
    registry: Registry<FeatureType>,
}

impl FeatureTypeRegistry {
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "feature_type"));
        for path in FEATURE_TYPE_IDS.iter().copied() {
            registry
                .register(Identifier::literal("minecraft", path), FeatureType { id: registry.len(), path })
                .expect("duplicate feature type");
        }
        registry.freeze();
        FeatureTypeRegistry { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn by_id(&self, id: usize) -> Option<&FeatureType> {
        self.registry.by_id(id)
    }

    pub fn id_of(&self, path: &str) -> Option<usize> {
        Identifier::try_parse(&format!("minecraft:{path}"))
            .and_then(|ident| self.registry.get_id(&ident))
    }
}

pub static FEATURE_TYPES: LazyLock<FeatureTypeRegistry> = LazyLock::new(FeatureTypeRegistry::builtin);

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> FeatureTypeRegistry {
        FeatureTypeRegistry::builtin()
    }

    #[test]
    fn registry_size_and_bounds() {
        let r = reg();
        assert_eq!(r.len(), 57);
        assert_eq!(r.by_id(0).unwrap().path, "bamboo");
        assert_eq!(r.by_id(56).unwrap().path, "waterlogged_vegetation_patch");
    }

    #[test]
    fn known_feature_ids() {
        let r = reg();
        assert_eq!(r.id_of("ore"), Some(31));
        assert_eq!(r.id_of("tree"), Some(51));
        assert_eq!(r.id_of("template"), Some(50));
        assert_eq!(r.id_of("iceberg"), Some(24));
        assert_eq!(r.id_of("no_op"), Some(30));
        assert_eq!(r.id_of("bonus_chest"), Some(5));
        assert_eq!(r.id_of("bogus"), None);
        assert_eq!(r.id_of("jigsaw"), None); // jigsaw is a STRUCTURE type, not a feature type
    }
}
