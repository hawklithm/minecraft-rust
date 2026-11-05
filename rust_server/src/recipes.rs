//! Recipe types + serializers (L2-207 part 1), replicated from
//! `net.minecraft.world.item.crafting.RecipeType` / `RecipeSerializers`
//! (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E21):
//!  - 8 built-in recipe types, declaration order == RECIPE_TYPE registry ID:
//!    crafting=0, smelting=1, blasting=2, smoking=3, campfire_cooking=4,
//!    stonecutting=5, smithing=6, brewing=7 (RecipeType.java L9-16). 26.3
//!    dropped the pre-1.20.5 SCHEDULED type; SMITHING_TRANSFORM survives only
//!    as a serializer, not a type.
//!  - 22 built-in recipe serializers in RecipeSerializers.bootstrap() call
//!    order: 14 crafting_* (shaped/shapeless/dye/imbue/transmute/
//!    decorated_pot + 8 special), then smelting/blasting/smoking/
//!    campfire_cooking/stonecutting/smithing_transform/brewing/smithing_trim.
//!  - The actual recipe JSONs (data/minecraft/recipe/) are datapack-driven;
//!    this module fixes the registry surface only.

use crate::recipe_types_data::{RECIPE_SERIALIZERS, RECIPE_TYPES};
use crate::registry::{Identifier, Registry};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy)]
pub struct RecipeType {
    pub id: usize,
    pub path: &'static str,
}

#[derive(Debug, Clone)]
pub struct RecipeRegistry {
    types: Registry<RecipeType>,
}

impl RecipeRegistry {
    pub fn builtin() -> Self {
        let mut types = Registry::new(Identifier::literal("minecraft", "recipe_type"));
        for path in RECIPE_TYPES.iter().copied() {
            types
                .register(Identifier::literal("minecraft", path), RecipeType { id: types.len(), path })
                .expect("duplicate recipe type");
        }
        types.freeze();
        RecipeRegistry { types }
    }

    /// RECIPE_TYPE registry size.
    pub fn len(&self) -> usize {
        self.types.len()
    }

    /// Built-in RECIPE_SERIALIZER count (bootstrap order == serializer ID).
    pub const fn serializer_count() -> usize {
        RECIPE_SERIALIZERS.len()
    }

    pub fn type_by_id(&self, id: usize) -> Option<&RecipeType> {
        self.types.by_id(id)
    }

    pub fn type_id_of(&self, path: &str) -> Option<usize> {
        Identifier::try_parse(&format!("minecraft:{path}"))
            .and_then(|ident| self.types.get_id(&ident))
    }

    /// Serializer path by bootstrap-order id.
    pub fn serializer_path(id: usize) -> Option<&'static str> {
        RECIPE_SERIALIZERS.get(id).copied()
    }
}

pub static RECIPES: LazyLock<RecipeRegistry> = LazyLock::new(RecipeRegistry::builtin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_registry_order() {
        let r = RecipeRegistry::builtin();
        assert_eq!(r.len(), 8);
        assert_eq!(r.type_by_id(0).unwrap().path, "crafting");
        assert_eq!(r.type_by_id(6).unwrap().path, "smithing");
        assert_eq!(r.type_by_id(7).unwrap().path, "brewing");
        assert_eq!(r.type_id_of("stonecutting"), Some(5));
    }

    #[test]
    fn serializer_bootstrap_order() {
        assert_eq!(RecipeRegistry::serializer_count(), 22);
        assert_eq!(RecipeRegistry::serializer_path(0), Some("crafting_shaped"));
        assert_eq!(RecipeRegistry::serializer_path(1), Some("crafting_shapeless"));
        assert_eq!(RecipeRegistry::serializer_path(2), Some("crafting_dye"));
        assert_eq!(RecipeRegistry::serializer_path(19), Some("smithing_transform"));
        assert_eq!(RecipeRegistry::serializer_path(20), Some("brewing"));
        assert_eq!(RecipeRegistry::serializer_path(21), Some("smithing_trim"));
        assert_eq!(RecipeRegistry::serializer_path(22), None);
    }

    #[test]
    fn no_scheduled_type_in_26_3() {
        let r = RecipeRegistry::builtin();
        assert_eq!(r.type_id_of("scheduled"), None);
        assert_eq!(r.type_id_of("smithing_transform"), None); // serializer only
    }
}
