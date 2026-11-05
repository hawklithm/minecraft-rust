//! Entity metadata serializers (L2-203 part 2), replicated from
//! `net.minecraft.network.syncher.EntityDataSerializers` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E18):
//!  - 44 `EntityDataSerializer` constants stored in a
//!    `CrudeIncrementalIntIdentityHashBiMap` — **wire ID = order of the
//!    `registerSerializer(...)` calls in the static block, NOT field
//!    declaration order**. E.g. BLOCK_STATE is declared right after ITEM_STACK
//!    but registers at ID 14; OPTIONAL_GLOBAL_POS registers at 33.
//!  - This replaces the 1.21.x `Metadata.Type` enum: variant registries
//!    (CAT/COW/PIG/CHICKEN/WOLF/FROG variants + sound variants), entity
//!    state types (SNIFFER_STATE, ARMADILLO_STATE, COPPER_GOLEM_STATE,
//!    WEATHERING_COPPER_STATE) and RESOLVABLE_PROFILE are new in this version.
//!  - Primitive codecs (BYTE/INT/LONG/FLOAT/STRING/BOOLEAN/BLOCK_POS/DIRECTION
//!    and their Optional wrappers) map 1:1 onto the ByteBufCodecs already used
//!    in L1 framing; the composite codecs (COMPONENT/ITEM_STACK/BLOCK_STATE/
//!    PARTICLE*/*_VARIANT/VECTOR3/QUATERNION/...) are registry- or codec-level
//!    concerns that the entity-data packet sync (L5) will wire up against the
//!    L0/L2 modules built so far.

use crate::entity_data_serializers_data::SERIALIZER_NAMES;
use crate::registry::{Identifier, Registry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataKind {
    Byte,
    VarInt,
    VarLong,
    Float,
    String,
    Component,
    OptionalComponent,
    ItemStack,
    Boolean,
    Rotations,
    BlockPos,
    OptionalBlockPos,
    Direction,
    OptionalEntityReference,
    BlockState,
    OptionalBlockState,
    Particle,
    Particles,
    VillagerData,
    OptionalUnsignedInt,
    Pose,
    OptionalGlobalPos,
    HolderVariant,
    EntityState,
    Vector3,
    Quaternion,
    ResolvableProfile,
    HumanoidArm,
    DyeColor,
}

#[derive(Debug, Clone, Copy)]
pub struct EntityDataSerializer {
    pub id: usize,
    pub name: &'static str,
    pub kind: MetadataKind,
}

#[derive(Debug, Clone)]
pub struct EntityDataSerializerRegistry {
    registry: Registry<EntityDataSerializer>,
}

impl EntityDataSerializerRegistry {
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "entity_data_serializer"));
        for name in SERIALIZER_NAMES.iter().copied() {
            let key = format!("minecraft:{}", name.to_ascii_lowercase());
            let ident = Identifier::parse(&key).expect("serializer name is a valid identifier path");
            registry
                .register(
                    ident,
                    EntityDataSerializer { id: registry.len(), name, kind: kind_of(name) },
                )
                .expect("duplicate serializer");
        }
        registry.freeze();
        EntityDataSerializerRegistry { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn by_id(&self, id: usize) -> Option<&EntityDataSerializer> {
        self.registry.by_id(id)
    }

    pub fn id_of(&self, name: &str) -> Option<usize> {
        Identifier::parse(&format!("minecraft:{}", name.to_ascii_lowercase()))
            .ok()
            .and_then(|ident| self.registry.get_id(&ident))
    }
}

fn kind_of(name: &str) -> MetadataKind {
    match name {
        "BYTE" => MetadataKind::Byte,
        "INT" => MetadataKind::VarInt,
        "LONG" => MetadataKind::VarLong,
        "FLOAT" => MetadataKind::Float,
        "STRING" => MetadataKind::String,
        "COMPONENT" => MetadataKind::Component,
        "OPTIONAL_COMPONENT" => MetadataKind::OptionalComponent,
        "ITEM_STACK" => MetadataKind::ItemStack,
        "BOOLEAN" => MetadataKind::Boolean,
        "ROTATIONS" => MetadataKind::Rotations,
        "BLOCK_POS" => MetadataKind::BlockPos,
        "OPTIONAL_BLOCK_POS" => MetadataKind::OptionalBlockPos,
        "DIRECTION" => MetadataKind::Direction,
        "OPTIONAL_LIVING_ENTITY_REFERENCE" => MetadataKind::OptionalEntityReference,
        "BLOCK_STATE" => MetadataKind::BlockState,
        "OPTIONAL_BLOCK_STATE" => MetadataKind::OptionalBlockState,
        "PARTICLE" => MetadataKind::Particle,
        "PARTICLES" => MetadataKind::Particles,
        "VILLAGER_DATA" => MetadataKind::VillagerData,
        "OPTIONAL_UNSIGNED_INT" => MetadataKind::OptionalUnsignedInt,
        "POSE" => MetadataKind::Pose,
        "OPTIONAL_GLOBAL_POS" => MetadataKind::OptionalGlobalPos,
        "VECTOR3" => MetadataKind::Vector3,
        "QUATERNION" => MetadataKind::Quaternion,
        "RESOLVABLE_PROFILE" => MetadataKind::ResolvableProfile,
        "HUMANOID_ARM" => MetadataKind::HumanoidArm,
        "DYE_COLOR" => MetadataKind::DyeColor,
        // variant holders + state serializers
        _ if name.ends_with("_VARIANT") || name.ends_with("_SOUND_VARIANT") => MetadataKind::HolderVariant,
        _ => MetadataKind::EntityState, // SNIFFER_STATE, ARMADILLO_STATE, COPPER_GOLEM_STATE, WEATHERING_COPPER_STATE, PAINTING_VARIANT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> EntityDataSerializerRegistry {
        EntityDataSerializerRegistry::builtin()
    }

    #[test]
    fn registry_size() {
        assert_eq!(reg().len(), 44);
    }

    #[test]
    fn primitive_ids_match_static_block_order() {
        let r = reg();
        // EntityDataSerializers.java static block L140-185
        assert_eq!(r.id_of("BYTE"), Some(0));
        assert_eq!(r.id_of("INT"), Some(1));
        assert_eq!(r.id_of("LONG"), Some(2));
        assert_eq!(r.id_of("FLOAT"), Some(3));
        assert_eq!(r.id_of("STRING"), Some(4));
        assert_eq!(r.id_of("COMPONENT"), Some(5));
        assert_eq!(r.id_of("OPTIONAL_COMPONENT"), Some(6));
        assert_eq!(r.id_of("ITEM_STACK"), Some(7));
        assert_eq!(r.id_of("BOOLEAN"), Some(8));
        assert_eq!(r.id_of("ROTATIONS"), Some(9));
        assert_eq!(r.id_of("BLOCK_POS"), Some(10));
        assert_eq!(r.id_of("OPTIONAL_BLOCK_POS"), Some(11));
        assert_eq!(r.id_of("DIRECTION"), Some(12));
        assert_eq!(r.id_of("OPTIONAL_LIVING_ENTITY_REFERENCE"), Some(13));
    }

    #[test]
    fn block_state_registers_after_declaration_order() {
        let r = reg();
        // declared between ITEM_STACK and OPTIONAL_BLOCK_STATE, but registered at 14
        assert_eq!(r.id_of("BLOCK_STATE"), Some(14));
        assert_eq!(r.id_of("OPTIONAL_BLOCK_STATE"), Some(15));
        assert_eq!(r.by_id(14).unwrap().kind, MetadataKind::BlockState);
    }

    #[test]
    fn optional_global_pos_and_tail_ids() {
        let r = reg();
        assert_eq!(r.id_of("OPTIONAL_GLOBAL_POS"), Some(33));
        assert_eq!(r.id_of("DYE_COLOR"), Some(43));
        assert_eq!(r.by_id(43).unwrap().name, "DYE_COLOR");
        assert_eq!(r.by_id(32).unwrap().name, "ZOMBIE_NAUTILUS_VARIANT");
    }

    #[test]
    fn variant_and_state_kinds() {
        let r = reg();
        assert_eq!(r.by_id(21).unwrap().kind, MetadataKind::HolderVariant); // CAT_VARIANT
        assert_eq!(r.by_id(35).unwrap().kind, MetadataKind::EntityState); // SNIFFER_STATE
        assert_eq!(r.by_id(40).unwrap().kind, MetadataKind::Quaternion);
        assert_eq!(r.by_id(19).unwrap().kind, MetadataKind::OptionalUnsignedInt);
    }
}
