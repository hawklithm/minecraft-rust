// AUTO-GENERATED evidence: LeavesBlock.getLightDampening -> 1 (L86-88) for all 14 leaf blocks;
// TintedGlassBlock.getLightDampening -> 15 (L18-20). Everything else follows the base rule in
// BlockBehaviour.getLightDampening (L302-306): isSolidRender ? 15 : propagatesSkylightDown ? 0 : 1.

pub const DAMPENING_OVERRIDES: [(&str, u8); 16] = [
    ("oak_leaves", 1),
    ("spruce_leaves", 1),
    ("birch_leaves", 1),
    ("jungle_leaves", 1),
    ("acacia_leaves", 1),
    ("cherry_leaves", 1),
    ("dark_oak_leaves", 1),
    ("pale_oak_leaves", 1),
    ("mangrove_leaves", 1),
    ("red_poplar_leaves", 1),
    ("orange_poplar_leaves", 1),
    ("yellow_poplar_leaves", 1),
    ("azalea_leaves", 1),
    ("flowering_azalea_leaves", 1),
    ("snow", 1),
    ("tinted_glass", 15),
];
