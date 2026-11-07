//! Chunk generation status (L3-301 part 1), replicated from
//! `net.minecraft.world.level.chunk.status.ChunkStatus` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E22):
//!  - 10 statuses, declaration order == CHUNK_STATUS registry ID (ChunkStatus.java L19-28):
//!    empty=0, structure_starts=1, structure_references=2, biomes=3, terrain=4,
//!    features=5, initialize_light=6, light=7, spawn=8, full=9.
//!  - parent == previous declaration (EMPTY's parent is itself); index =
//!    parent index + 1 (L60).
//!  - ChunkType: statuses 0..8 are PROTOCHUNK, 9 (full) is LEVELCHUNK (L28).
//!  - Heightmap sets: WORLDGEN (OCEAN_FLOOR_WG + WORLD_SURFACE_WG) for
//!    statuses 0..3; FINAL (OCEAN_FLOOR, WORLD_SURFACE, MOTION_BLOCKING,
//!    MOTION_BLOCKING_NO_LEAVES) for statuses 4..9 (L17-28).
//!  - MAX_STRUCTURE_DISTANCE = 8 (L16).
//!  - Heightmap.Types 26.3 has 6 entries (id 0..5): WORLD_SURFACE_WG,
//!    WORLD_SURFACE, OCEAN_FLOOR_WG, OCEAN_FLOOR, MOTION_BLOCKING,
//!    MOTION_BLOCKING_NO_LEAVES — the old MOTION_BLOCKING_WG is gone
//!    (Heightmap.java L48-57). Serialization key == enum name.
//!  - getStatusList() walks FULL's parent chain and reverses (L39-53) —
//!    i.e. the canonical status order empty..full.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChunkStatus {
    Empty = 0,
    StructureStarts = 1,
    StructureReferences = 2,
    Biomes = 3,
    Terrain = 4,
    Features = 5,
    InitializeLight = 6,
    Light = 7,
    Spawn = 8,
    Full = 9,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkType {
    ProtoChunk,
    LevelChunk,
}

pub const MAX_STRUCTURE_DISTANCE: usize = 8;

/// Heightmap.Types (Heightmap.java L48-57), id == ordinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeightmapType {
    WorldSurfaceWg = 0,
    WorldSurface = 1,
    OceanFloorWg = 2,
    OceanFloor = 3,
    MotionBlocking = 4,
    MotionBlockingNoLeaves = 5,
}

impl HeightmapType {
    /// NBT serialization key (== enum name, Heightmap.java L48-57).
    pub const fn serialization_key(self) -> &'static str {
        match self {
            Self::WorldSurfaceWg => "WORLD_SURFACE_WG",
            Self::WorldSurface => "WORLD_SURFACE",
            Self::OceanFloorWg => "OCEAN_FLOOR_WG",
            Self::OceanFloor => "OCEAN_FLOOR",
            Self::MotionBlocking => "MOTION_BLOCKING",
            Self::MotionBlockingNoLeaves => "MOTION_BLOCKING_NO_LEAVES",
        }
    }

    pub const ALL: [Self; 6] = [
        Self::WorldSurfaceWg,
        Self::WorldSurface,
        Self::OceanFloorWg,
        Self::OceanFloor,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];

    /// Inverse of `serialization_key` (E65: restoring stored chunks).
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.serialization_key() == key)
    }

    pub fn from_id(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::WorldSurfaceWg),
            1 => Some(Self::WorldSurface),
            2 => Some(Self::OceanFloorWg),
            3 => Some(Self::OceanFloor),
            4 => Some(Self::MotionBlocking),
            5 => Some(Self::MotionBlockingNoLeaves),
            _ => None,
        }
    }
}

impl ChunkStatus {
    pub const ALL: [Self; 10] = [
        Self::Empty,
        Self::StructureStarts,
        Self::StructureReferences,
        Self::Biomes,
        Self::Terrain,
        Self::Features,
        Self::InitializeLight,
        Self::Light,
        Self::Spawn,
        Self::Full,
    ];

    pub const fn index(self) -> u8 {
        self as u8
    }

    pub fn by_index(i: u8) -> Option<Self> {
        Self::ALL.get(i as usize).copied()
    }

    /// ChunkStatus.parent (L57): EMPTY's parent is itself.
    pub const fn parent(self) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::StructureStarts => Self::Empty,
            Self::StructureReferences => Self::StructureStarts,
            Self::Biomes => Self::StructureReferences,
            Self::Terrain => Self::Biomes,
            Self::Features => Self::Terrain,
            Self::InitializeLight => Self::Features,
            Self::Light => Self::InitializeLight,
            Self::Spawn => Self::Light,
            Self::Full => Self::Spawn,
        }
    }

    /// ChunkStatus.getChunkType (L28): full is the only LEVELCHUNK status.
    pub const fn chunk_type(self) -> ChunkType {
        if matches!(self, Self::Full) {
            ChunkType::LevelChunk
        } else {
            ChunkType::ProtoChunk
        }
    }

    /// Worldgen heightmaps (OCEAN_FLOOR_WG, WORLD_SURFACE_WG) for statuses 0..3,
    /// final heightmaps for 4..9 (ChunkStatus.java L19-28).
    pub const fn heightmaps_after(self) -> &'static [HeightmapType] {
        match self {
            Self::Empty | Self::StructureStarts | Self::StructureReferences | Self::Biomes => &[
                HeightmapType::OceanFloorWg,
                HeightmapType::WorldSurfaceWg,
            ],
            _ => &[
                HeightmapType::OceanFloor,
                HeightmapType::WorldSurface,
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
            ],
        }
    }

    /// isOrAfter / isAfter / isOrBefore / isBefore (L83-97), by index.
    #[inline]
    pub const fn is_or_after(self, step: Self) -> bool {
        self.index() >= step.index()
    }
    #[inline]
    pub const fn is_after(self, step: Self) -> bool {
        self.index() > step.index()
    }
    #[inline]
    pub const fn is_or_before(self, step: Self) -> bool {
        self.index() <= step.index()
    }
    #[inline]
    pub const fn is_before(self, step: Self) -> bool {
        self.index() < step.index()
    }

    /// ChunkStatus.max (L99-101): the later of two by index.
    #[inline]
    pub const fn max(a: Self, b: Self) -> Self {
        if a.is_after(b) {
            a
        } else {
            b
        }
    }

    /// byName (L75-77): registry key lookup.
    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|s| s.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::StructureStarts => "structure_starts",
            Self::StructureReferences => "structure_references",
            Self::Biomes => "biomes",
            Self::Terrain => "terrain",
            Self::Features => "features",
            Self::InitializeLight => "initialize_light",
            Self::Light => "light",
            Self::Spawn => "spawn",
            Self::Full => "full",
        }
    }

    /// getStatusList (L39-53): walk FULL's parent chain, reverse —
    /// canonical empty..full order.
    pub fn status_list() -> Vec<Self> {
        let mut list: Vec<Self> = Vec::new();
        let mut cur = Self::Full;
        loop {
            list.push(cur);
            if cur.parent() == cur {
                break;
            }
            cur = cur.parent();
        }
        list.reverse();
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_order_is_registry_id() {
        for (i, s) in ChunkStatus::ALL.iter().enumerate() {
            assert_eq!(s.index() as usize, i);
        }
        assert_eq!(ChunkStatus::by_index(9), Some(ChunkStatus::Full));
        assert_eq!(ChunkStatus::by_index(10), None);
    }

    #[test]
    fn parent_chain_and_names() {
        assert_eq!(ChunkStatus::Empty.parent(), ChunkStatus::Empty);
        assert_eq!(ChunkStatus::Full.parent(), ChunkStatus::Spawn);
        assert_eq!(ChunkStatus::Light.parent(), ChunkStatus::InitializeLight);
        assert_eq!(ChunkStatus::by_name("full"), Some(ChunkStatus::Full));
        assert_eq!(ChunkStatus::by_name("terrain"), Some(ChunkStatus::Terrain));
        assert_eq!(ChunkStatus::by_name("bogus"), None);
        assert_eq!(ChunkStatus::Full.name(), "full");
    }

    #[test]
    fn chunk_type_split() {
        for s in ChunkStatus::ALL {
            assert_eq!(s.chunk_type(), if s == ChunkStatus::Full { ChunkType::LevelChunk } else { ChunkType::ProtoChunk });
        }
    }

    #[test]
    fn heightmap_sets_per_status() {
        // worldgen pair for statuses 0..3
        for s in [ChunkStatus::Empty, ChunkStatus::StructureStarts, ChunkStatus::StructureReferences, ChunkStatus::Biomes] {
            assert_eq!(s.heightmaps_after(), &[HeightmapType::OceanFloorWg, HeightmapType::WorldSurfaceWg]);
        }
        // final four from terrain onwards
        for s in [ChunkStatus::Terrain, ChunkStatus::Features, ChunkStatus::Full] {
            assert_eq!(
                s.heightmaps_after(),
                &[
                    HeightmapType::OceanFloor,
                    HeightmapType::WorldSurface,
                    HeightmapType::MotionBlocking,
                    HeightmapType::MotionBlockingNoLeaves,
                ]
            );
        }
    }

    #[test]
    fn ordering_predicates() {
        assert!(ChunkStatus::Light.is_or_after(ChunkStatus::Light));
        assert!(ChunkStatus::Light.is_after(ChunkStatus::Features));
        assert!(!ChunkStatus::Biomes.is_after(ChunkStatus::Terrain));
        assert!(ChunkStatus::Biomes.is_or_before(ChunkStatus::Biomes));
        assert!(ChunkStatus::Empty.is_before(ChunkStatus::Spawn));
        assert_eq!(ChunkStatus::max(ChunkStatus::Terrain, ChunkStatus::Features), ChunkStatus::Features);
        assert_eq!(ChunkStatus::max(ChunkStatus::Full, ChunkStatus::Empty), ChunkStatus::Full);
    }

    #[test]
    fn status_list_walks_parent_chain_reversed() {
        let list = ChunkStatus::status_list();
        assert_eq!(list.len(), 10);
        assert_eq!(list[0], ChunkStatus::Empty);
        assert_eq!(list[9], ChunkStatus::Full);
    }

    #[test]
    fn heightmap_serialization_keys() {
        for t in HeightmapType::ALL {
            assert_eq!(t.serialization_key(), match t {
                HeightmapType::WorldSurfaceWg => "WORLD_SURFACE_WG",
                HeightmapType::WorldSurface => "WORLD_SURFACE",
                HeightmapType::OceanFloorWg => "OCEAN_FLOOR_WG",
                HeightmapType::OceanFloor => "OCEAN_FLOOR",
                HeightmapType::MotionBlocking => "MOTION_BLOCKING",
                HeightmapType::MotionBlockingNoLeaves => "MOTION_BLOCKING_NO_LEAVES",
            });
            assert_eq!(HeightmapType::from_id(t as u8), Some(t));
        }
        assert_eq!(HeightmapType::from_id(6), None);
    }
}
