//! Dimension travel (26.3): nether-portal transition timing, destination
//! resolution and exit placement, replicated from the pinned `server-26.3.jar`.
//!
//! Evidence:
//!  - `PortalProcessor.processPortalTeleportation`: the timer only advances on
//!    ticks where the entity was inside the portal this tick, and completes when
//!    the previous count reached `Portal#getPortalTransitionTime`; otherwise it
//!    decays by 4 and expires at 0.
//!  - `NetherPortalBlock.getPortalTransitionTime`: players use
//!    `players_nether_portal_creative_delay` (0) when invulnerable and
//!    `players_nether_portal_default_delay` (80) otherwise; non-players use 0.
//!  - `Entity.setAsInsidePortal`: a portal on cooldown only refreshes the
//!    cooldown; a different portal replaces the process.
//!  - `NetherPortalBlock.getPortalDestination`: target is Nether from anywhere
//!    else and Overworld from the Nether; the exit X/Z are
//!    `entity * getTeleportationScale(from, to)` (Overworld scale 1.0, Nether
//!    8.0, End 1.0).
//!  - `createDimensionTransition`: the exit position is derived from the
//!    rectangle's bottom-left corner, the portal axis, the entity's relative
//!    position inside the entry portal, the entity size and a 90° rotation when
//!    the exit axis differs from the entry axis.
//!  - `PortalForcer.createPortal`: a 4-wide × 5-high frame search around the
//!    origin within radius 16, falling back to a synthetic obsidian platform
//!    between y=70 and `maxPlaceableY - 9`.

use crate::storage::DimensionKey;

/// `DimensionType.coordinateScale` for the three vanilla dimensions.
pub fn coordinate_scale(dimension: DimensionKey) -> f64 {
    match dimension {
        DimensionKey::Overworld => 1.0,
        DimensionKey::TheNether => 8.0,
        DimensionKey::TheEnd => 1.0,
    }
}

/// `DimensionType.getTeleportationScale(from, to)` = `from / to`.
pub fn teleportation_scale(from: DimensionKey, to: DimensionKey) -> f64 {
    coordinate_scale(from) / coordinate_scale(to)
}

/// `NetherPortalBlock.getPortalDestination`: Nether from anywhere else,
/// Overworld from the Nether.
pub fn nether_portal_target(from: DimensionKey) -> DimensionKey {
    if from == DimensionKey::TheNether { DimensionKey::Overworld } else { DimensionKey::TheNether }
}

/// `ServerLevel.END_SPAWN_POINT`.
pub const END_SPAWN_POINT: (i32, i32, i32) = (100, 50, 0);

/// `EndPortalBlock.getPortalDestination`: the End from anywhere else, and the
/// shared respawn dimension when leaving the End.
pub fn end_portal_target(from: DimensionKey, respawn_dimension: DimensionKey) -> DimensionKey {
    if from == DimensionKey::TheEnd { respawn_dimension } else { DimensionKey::TheEnd }
}

/// `EndPlatformFeature.createEndPlatform`: a 5×5 obsidian floor at `origin`
/// with a 5×5×3 air pocket above it. Returns `(offset_x, offset_y, offset_z,
/// is_obsidian)` relative to `origin`.
pub fn end_platform(origin: (i32, i32, i32)) -> Vec<(i32, i32, i32, bool)> {
    let mut out = Vec::with_capacity(5 * 5 * 4);
    for dz in -2..=2 {
        for dx in -2..=2 {
            for dy in -1..3 {
                out.push((origin.0 + dx, origin.1 + dy, origin.2 + dz, dy == -1));
            }
        }
    }
    out
}

/// `GameRules.PLAYERS_NETHER_PORTAL_DEFAULT_DELAY` / `_CREATIVE_DELAY`.
pub const PLAYERS_NETHER_PORTAL_DEFAULT_DELAY: i32 = 80;
pub const PLAYERS_NETHER_PORTAL_CREATIVE_DELAY: i32 = 0;

/// `NetherPortalBlock.getPortalTransitionTime`.
pub fn portal_transition_time(is_player: bool, invulnerable: bool) -> i32 {
    if !is_player {
        return 0;
    }
    if invulnerable { PLAYERS_NETHER_PORTAL_CREATIVE_DELAY } else { PLAYERS_NETHER_PORTAL_DEFAULT_DELAY }
}

/// `Entity.getDimensionChangingDelay` (the value `setPortalCooldown` uses).
pub const DIMENSION_CHANGING_DELAY: i32 = 300;

/// `PortalProcessor`: the per-entity portal timer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalProcess {
    /// The entry portal position, updated when re-entered.
    pub entry_position: (i32, i32, i32),
    portal_time: i32,
    inside_portal_this_tick: bool,
}

impl PortalProcess {
    pub fn new(entry_position: (i32, i32, i32)) -> Self {
        Self { entry_position, portal_time: 0, inside_portal_this_tick: true }
    }

    pub fn portal_time(&self) -> i32 { self.portal_time }
    pub fn is_inside_portal_this_tick(&self) -> bool { self.inside_portal_this_tick }

    /// `setAsInsidePortalThisTick`.
    pub fn set_inside_portal_this_tick(&mut self, inside: bool) {
        self.inside_portal_this_tick = inside;
    }

    /// `processPortalTeleportation`: returns true on the tick the transition
    /// completes. The counter advances only while inside and allowed.
    pub fn process(&mut self, allowed_to_teleport: bool, transition_time: i32) -> bool {
        if self.inside_portal_this_tick {
            self.inside_portal_this_tick = false;
            if allowed_to_teleport {
                let previous = self.portal_time;
                self.portal_time = previous + 1;
                if previous >= transition_time {
                    return true;
                }
            }
            return false;
        }
        self.decay();
        false
    }

    /// `decayTick`.
    fn decay(&mut self) {
        self.portal_time = (self.portal_time - 4).max(0);
    }

    /// `hasExpired`.
    pub fn has_expired(&self) -> bool {
        self.portal_time <= 0
    }

    /// `updateEntryPosition`.
    pub fn update_entry_position(&mut self, position: (i32, i32, i32)) {
        self.entry_position = position;
    }
}

/// `BlockUtil.FoundRectangle` for a portal surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalRectangle {
    pub min_corner: (i32, i32, i32),
    pub axis1_size: i32,
    pub axis2_size: i32,
}

/// `Entity.getRelativePortalPosition`: the entity's relative position inside
/// the entry portal, as fractions of the portal's width/height.
pub fn relative_portal_position(
    entity: (f64, f64, f64),
    rectangle: PortalRectangle,
    axis: crate::portals::Axis,
) -> (f64, f64, f64) {
    use crate::portals::Axis;
    let (min_x, min_y, min_z) = rectangle.min_corner;
    let right_axis_size = rectangle.axis1_size as f64;
    let up_axis_size = rectangle.axis2_size as f64;
    match axis {
        Axis::X => {
            let right = (entity.0 - f64::from(min_x)) / right_axis_size;
            let up = (entity.1 - f64::from(min_y)) / up_axis_size;
            (right.clamp(0.0, 1.0), up.clamp(0.0, 1.0), 0.0)
        }
        Axis::Z => {
            // `Axis#choose` swaps the horizontal components for a Z portal.
            let right = (entity.2 - f64::from(min_z)) / right_axis_size;
            let up = (entity.1 - f64::from(min_y)) / up_axis_size;
            (right.clamp(0.0, 1.0), up.clamp(0.0, 1.0), 0.0)
        }
    }
}

/// `createDimensionTransition`: the exit position, the output rotation and
/// whether the axes differ.
pub fn exit_transition(
    rectangle: PortalRectangle,
    entry_axis: crate::portals::Axis,
    exit_axis: crate::portals::Axis,
    offset: (f64, f64, f64),
    entity_width: f64,
    entity_height: f64,
) -> ((f64, f64, f64), f32) {
    use crate::portals::Axis;
    let (min_x, min_y, min_z) = rectangle.min_corner;
    let width = f64::from(rectangle.axis1_size);
    let height = f64::from(rectangle.axis2_size);
    let output_rotation = if entry_axis == exit_axis { 0.0 } else { 90.0 };
    let offset_right = entity_width / 2.0 + (width - entity_width) * offset.0;
    let offset_up = (height - entity_height) * offset.1;
    let offset_forward = 0.5 + offset.2;
    let x_aligned = exit_axis == Axis::X;
    let position = (
        f64::from(min_x) + if x_aligned { offset_right } else { offset_forward },
        f64::from(min_y) + offset_up,
        f64::from(min_z) + if x_aligned { offset_forward } else { offset_right },
    );
    (position, output_rotation)
}

/// `PortalForcer` frame dimensions.
pub const FRAME_WIDTH: i32 = 4;
pub const FRAME_HEIGHT: i32 = 5;
pub const PORTAL_INTERIOR_WIDTH: i32 = 2;
pub const PORTAL_INTERIOR_HEIGHT: i32 = 3;
pub const NETHER_PORTAL_RADIUS: i32 = 16;
pub const OVERWORLD_PORTAL_RADIUS: i32 = 128;

/// A completed portal transition waiting for the connection to perform the
/// dimension move. The exit portal cannot be resolved here because the
/// destination's blocks live in the `WorldSet` runtimes, not in this world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingTravel {
    pub from: DimensionKey,
    pub to: DimensionKey,
    /// The entry portal cell the player was standing in.
    pub entry_portal: (i32, i32, i32),
    pub entry_axis: crate::portals::Axis,
    /// The entity position at the moment the timer completed, used for the
    /// approximate exit coordinate.
    pub entity: (i64, i64, i64),
    /// Which portal block triggered the transfer.
    pub kind: PortalKind,
}

/// The two `Portal` implementations this server models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalKind {
    /// `NetherPortalBlock`: the exit is searched for or built.
    Nether,
    /// `EndPortalBlock`: the exit is the End spawn platform or the respawn
    /// dimension's spawn point.
    End,
}

/// The approximate exit block before a portal is searched for:
/// `clamp(entity * teleportationScale)` in X/Z at the entity's Y.
pub fn approximate_exit(from: DimensionKey, to: DimensionKey, entity: (f64, f64, f64))
    -> (i32, i32, i32)
{
    let scale = teleportation_scale(from, to);
    let x = (entity.0 * scale).round() as i32;
    let z = (entity.2 * scale).round() as i32;
    (x, entity.1.floor() as i32, z)
}

/// `PortalForcer.findClosestPortalPosition` search radius for the direction of
/// travel.
pub fn search_radius(to_nether: bool) -> i32 {
    if to_nether { NETHER_PORTAL_RADIUS } else { OVERWORLD_PORTAL_RADIUS }
}

/// The Y range `PortalForcer.createPortal` falls back to when no natural site
/// exists: `clamp(origin.y, max(minY + 1, 70), maxPlaceableY - 9)`.
pub fn fallback_y(origin_y: i32, min_y: i32, max_placeable_y: i32) -> Option<i32> {
    let start = (min_y + 1).max(70);
    let end = max_placeable_y - 9;
    if end < start { return None; }
    Some(origin_y.clamp(start, end))
}

/// The obsidian platform and portal blocks `createPortal` places for the
/// fallback site, as `(offset_x, offset_y, offset_z, is_frame)` relative to the
/// rectangle's bottom-left corner. `direction` is the portal's positive axis
/// direction; `clockwise` is its clockwise neighbour.
pub fn fallback_platform(axis: crate::portals::Axis) -> Vec<(i32, i32, i32, bool)> {
    use crate::portals::Axis;
    // `direction` is the positive horizontal axis; `clockWise` the other one.
    let (dx, dz, cx, cz) = match axis {
        Axis::X => (1, 0, 0, 1),
        Axis::Z => (0, 1, -1, 0),
    };
    let mut out = Vec::new();
    // The obsidian floor and air column: box -1..1, width 0..1, height -1..3.
    for side in -1..2 {
        for width in 0..2 {
            for height in -1..3 {
                out.push((width * dx + side * cx, height, width * dz + side * cz, height < 0));
            }
        }
    }
    out
}

/// `PortalForcer.createPortal`'s frame: the ring of obsidian around the
/// 2×3 interior, as offsets from the bottom-left corner.
pub fn frame_offsets(axis: crate::portals::Axis) -> Vec<(i32, i32, i32)> {
    use crate::portals::Axis;
    let (dx, dz) = match axis { Axis::X => (1, 0), Axis::Z => (0, 1) };
    let mut out = Vec::new();
    for width in -1..3 {
        for height in -1..4 {
            if width == -1 || width == 2 || height == -1 || height == 3 {
                out.push((width * dx, height, width * dz));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portals::Axis;

    #[test]
    fn scales_and_targets_match_the_jar() {
        assert_eq!(teleportation_scale(DimensionKey::Overworld, DimensionKey::TheNether), 0.125);
        assert_eq!(teleportation_scale(DimensionKey::TheNether, DimensionKey::Overworld), 8.0);
        assert_eq!(teleportation_scale(DimensionKey::Overworld, DimensionKey::TheEnd), 1.0);
        assert_eq!(nether_portal_target(DimensionKey::Overworld), DimensionKey::TheNether);
        assert_eq!(nether_portal_target(DimensionKey::TheEnd), DimensionKey::TheNether);
        assert_eq!(nether_portal_target(DimensionKey::TheNether), DimensionKey::Overworld);
        assert_eq!(portal_transition_time(true, false), 80);
        assert_eq!(portal_transition_time(true, true), 0);
        assert_eq!(portal_transition_time(false, false), 0);
        assert_eq!(search_radius(true), 16);
        assert_eq!(search_radius(false), 128);
    }

    #[test]
    fn portal_process_matches_the_native_timer() {
        // Survival: the transition completes once the previous count reaches 80.
        let mut process = PortalProcess::new((10, 64, 10));
        let mut completed_at = None;
        for tick in 0..200 {
            // `entityInside` runs every tick the entity overlaps the portal.
            process.set_inside_portal_this_tick(true);
            if process.process(true, 80) { completed_at = Some(tick); break; }
        }
        assert_eq!(completed_at, Some(80),
            "the transition completes once the previous count reaches 80");
        // Creative (delay 0) completes on the first inside tick, because the
        // previous count is already 0 and `0 >= 0`.
        let mut creative = PortalProcess::new((0, 64, 0));
        assert!(creative.process(true, 0), "delay 0 completes immediately");
        // A tick outside the portal decays by four and eventually expires.
        let mut decaying = PortalProcess::new((0, 64, 0));
        for _ in 0..10 {
            decaying.set_inside_portal_this_tick(true);
            decaying.process(true, 80);
        }
        assert_eq!(decaying.portal_time(), 10);
        for _ in 0..3 { decaying.process(false, 80); }
        assert_eq!(decaying.portal_time(), 0, "decay is 4 per outside tick");
        assert!(decaying.has_expired());
        // Not allowed to teleport: no advance, no completion.
        let mut blocked = PortalProcess::new((0, 64, 0));
        for _ in 0..5 {
            blocked.set_inside_portal_this_tick(true);
            assert!(!blocked.process(false, 80));
        }
        assert_eq!(blocked.portal_time(), 0);
    }

    #[test]
    fn exit_transition_places_the_entity_inside_the_destination_portal() {
        let rect = PortalRectangle { min_corner: (10, 64, 20), axis1_size: 2, axis2_size: 3 };
        // A 0.6 × 1.8 player centred in an X-aligned portal.
        let (position, rotation) = exit_transition(rect, Axis::X, Axis::X, (0.5, 0.0, 0.0), 0.6, 1.8);
        assert_eq!(rotation, 0.0);
        assert!((position.0 - 11.0).abs() < 1e-9, "centred across the 2-wide interior");
        assert!((position.1 - 64.0).abs() < 1e-9, "feet on the bottom row");
        assert!((position.2 - 20.5).abs() < 1e-9, "half a block into the portal plane");
        // A 90° rotation when the destination axis differs.
        let (_, rotation) = exit_transition(rect, Axis::X, Axis::Z, (0.5, 0.0, 0.0), 0.6, 1.8);
        assert_eq!(rotation, 90.0);
        // The Z-aligned exit swaps which component carries the forward offset.
        let (position, _) = exit_transition(rect, Axis::Z, Axis::Z, (0.5, 0.0, 0.0), 0.6, 1.8);
        assert!((position.0 - 10.5).abs() < 1e-9);
        assert!((position.2 - 21.0).abs() < 1e-9);
        // Relative offsets clamp into the portal.
        assert_eq!(relative_portal_position((9.0, 60.0, 20.0), rect, Axis::X), (0.0, 0.0, 0.0));
        assert_eq!(relative_portal_position((99.0, 99.0, 99.0), rect, Axis::X), (1.0, 1.0, 0.0));
    }

    #[test]
    fn fallback_site_and_frame_geometry_match_the_forcer() {
        // `EndPortalBlock.getPortalDestination`: into the End from anywhere
        // else, back to the shared respawn dimension from the End.
        assert_eq!(end_portal_target(DimensionKey::Overworld, DimensionKey::Overworld),
            DimensionKey::TheEnd);
        assert_eq!(end_portal_target(DimensionKey::TheNether, DimensionKey::Overworld),
            DimensionKey::TheEnd);
        assert_eq!(end_portal_target(DimensionKey::TheEnd, DimensionKey::Overworld),
            DimensionKey::Overworld);
        assert_eq!(end_portal_target(DimensionKey::TheEnd, DimensionKey::TheNether),
            DimensionKey::TheNether);
        assert_eq!(END_SPAWN_POINT, (100, 50, 0));
        // `createEndPlatform`: 5x5 obsidian at dy = -1, air for dy = 0..2.
        let platform = end_platform((100, 49, 0));
        assert_eq!(platform.len(), 5 * 5 * 4);
        assert_eq!(platform.iter().filter(|entry| entry.3).count(), 25);
        assert!(platform.iter().filter(|entry| entry.3).all(|entry| entry.1 == 48),
            "the obsidian floor is one block below the origin");
        assert!(platform.iter().all(|entry| {
            (entry.0 - 100).abs() <= 2 && (entry.2 - 0).abs() <= 2
                && (-1..3).contains(&(entry.1 - 49))
        }));

        assert_eq!(fallback_y(64, -64, 320), Some(70), "clamped up to the 70 floor");
        assert_eq!(fallback_y(100, -64, 320), Some(100));
        assert_eq!(fallback_y(400, -64, 320), Some(311), "clamped to maxPlaceableY - 9");
        assert_eq!(fallback_y(64, -64, 78), None, "no room below maxPlaceableY - 9");
        // The frame is the 4×5 ring around a 2×3 interior: 14 obsidian blocks.
        let frame = frame_offsets(Axis::X);
        assert_eq!(frame.len(), 14);
        assert!(frame.contains(&(-1, -1, 0)) && frame.contains(&(2, 3, 0)));
        assert!(!frame.contains(&(0, 0, 0)), "the interior is not frame");
        assert_eq!(FRAME_WIDTH, 4);
        assert_eq!(FRAME_HEIGHT, 5);
        assert_eq!(PORTAL_INTERIOR_WIDTH, 2);
        assert_eq!(PORTAL_INTERIOR_HEIGHT, 3);
        // The fallback platform lays obsidian at height -1 and air above.
        let platform = fallback_platform(Axis::X);
        assert_eq!(platform.len(), 2 * 3 * 4);
        assert_eq!(platform.iter().filter(|entry| entry.3).count(), 2 * 3);
        assert!(platform.iter().filter(|entry| entry.3).all(|entry| entry.1 == -1));
        assert_eq!(DIMENSION_CHANGING_DELAY, 300);
    }
}
