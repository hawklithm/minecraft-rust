//! S2 fluid dynamics (E56): the tick-driven water/lava spread runtime,
//! replicated from the decompiled server-26.3.jar.
//!
//! Evidence (work/FINDINGS_LEDGER.md E56):
//!  - `FlowingFluid.spread` (L136-158): try DOWN first; when the liquid can be
//!    poured downwards it does so and only also spreads sideways when
//!    `sourceNeighborCount(pos) >= 3`. Otherwise (`isSource` or not a water
//!    hole) `spreadToSides`.
//!  - `FlowingFluid.spreadToSides` (L160-175): `neighbor = getAmount() -
//!    getDropOff(level)`, forced to 7 when the fluid is FALLING; `<= 0` stops
//!    the spread. Targets come from `getSpread`.
//!  - `FlowingFluid.getNewLiquid` (L177-210): highest same-fluid horizontal
//!    neighbour amount (only via `canPassThroughWall`); `>= 2` source
//!    neighbours AND `canConvertToSource(level)` AND (solid below OR a source
//!    of the same fluid below) -> a NEW SOURCE; same fluid above -> falling
//!    amount 8; otherwise `highest - getDropOff`.
//!  - `FlowingFluid.getSpread` (L418-451) + `getSlopeDistance` (L318-339):
//!    horizontal candidates ranked by distance-to-a-hole, capped by
//!    `getSlopeFindDistance` (water 4, lava fast 4 / slow 2); only the minimum
//!    distance directions survive.
//!  - `isWaterHole` (L341-349) = can pass down through the wall AND the cell
//!    below is the same fluid or can hold it.
//!  - `FlowingFluid.tick` (L479-495): a non-source cell recomputes itself
//!    first — empty -> the block becomes AIR, changed -> the new legacy block
//!    (`LEVEL` property) plus a reschedule with `getSpreadDelay` — then
//!    spreads.
//!  - `Fluid.tick` is driven by scheduled ticks: `LiquidBlock.onPlace` /
//!    `neighborChanged` (LiquidBlock.java L128-165) call
//!    `level.scheduleTick(pos, fluid, getTickDelay(level))`; `updateShape`
//!    reschedules when either side is a source. Water tick delay 5,
//!    lava 30 (slow, Overworld) / 10 (fast, Nether).
//!  - `LavaFluid.getSpreadDelay` (L173-178): base delay, ×4 when both states
//!    are non-empty and non-falling, the new height is GREATER and
//!    `random.nextInt(4) != 0` (i.e. 3 out of 4 rolls). NOTE: the L2 data
//!    plane helper `fluids::lava_spread_delay` had this roll inverted
//!    (`== 0`); fixed in this round.
//!  - Source conversion game rules (`GameRules.java` L110/L149):
//!    `water_source_conversion` default **true**, `lava_source_conversion`
//!    default **false**.
//!  - `LiquidBlock.POSSIBLE_FLOW_DIRECTIONS` = DOWN, SOUTH, NORTH, EAST, WEST;
//!    `shouldSpreadLiquid` (L167-190) inspects the opposite neighbours
//!    (UP + the four horizontal ones) for water: a lava SOURCE becomes
//!    obsidian, a flowing lava becomes cobblestone, then fizzes and stops
//!    spreading.
//!  - `LavaFluid.spreadTo` (L191-203): lava poured DOWN onto water turns the
//!    water block into stone.
//!  - `WaterFluid.canBeReplacedWith` (L106-108): only downwards, and only by a
//!    non-water fluid. `LavaFluid.canBeReplacedWith` (L163-165): only when its
//!    own height is `>= 0.44444445` (amount >= 4) and the incoming fluid is
//!    water. `EmptyFluid.canBeReplacedWith` = true.
//!  - `BlockTags.WASHED_AWAY_BY_FLUIDS` is flattened from the pinned jar's
//!    `data/minecraft/tags/block/washed_away_by_fluids.json` and nested tags.
//!    `canHoldAnyFluid` uses that membership; `canPassThroughWall` uses the
//!    cached Native collision-shape face flags when available.
//!
//! Documented boundaries (honest deltas, pinned so a later round can lift them):
//!  - The wire block id space is the L2 block registry ordinal (one id per
//!    block, no block-state palette), so the fluid `LEVEL`/`FALLING` state
//!    lives in a side map (`BlockWorld::fluid_levels`) and a LEVEL-only change
//!    sends no `block_update`; only id changes (air <-> water/lava, fluid ->
//!    stone/obsidian/cobblestone) reach the client.
//!  - `LiquidBlockContainer` fluid insertion is not modeled; non-tag solid
//!    containers (including waterlogged blocks) fail closed and remain intact.
//!  - `beforeDestroyingBlock` drops for washed-away blocks and lava random-tick
//!    fire spread remain unimplemented.
//!  - `getSlopeDistance` result caching (`SpreadContext`) is omitted — the
//!    search is bounded by `slopeFindDistance` (<= 4) so the recursion stays
//!    cheap; behaviour is identical, only the constant factor differs.
//!  - The scheduled-tick queue is a deterministic `BTreeMap` ordered by
//!    `(due_tick, pos)` instead of vanilla's chunk-section buckets.
//!  - The level random source is a deterministic xorshift keyed by
//!    `(tick, pos)`, not `Level.random`.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use crate::block_interaction::{BlockWorld, Pos};
use crate::fluids::{FluidKind, FluidRegistry, SOURCE_AMOUNT};
use crate::worldgen::{is_solid, AIR, LAVA, STONE, WATER};

// ---------------------------------------------------------------------------
// Directions (Direction.BY_ID order: DOWN, UP, NORTH, SOUTH, WEST, EAST)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Down = 0,
    Up = 1,
    North = 2,
    South = 3,
    West = 4,
    East = 5,
}

impl Dir {
    /// `Direction.Plane.HORIZONTAL` iteration order (NORTH, SOUTH, WEST, EAST).
    pub const HORIZONTAL: [Dir; 4] = [Dir::North, Dir::South, Dir::West, Dir::East];
    /// All six values in `Direction` enum order.
    pub const ALL: [Dir; 6] = [Dir::Down, Dir::Up, Dir::North, Dir::South, Dir::West, Dir::East];

    #[inline]
    pub fn step(self) -> Pos {
        match self {
            Dir::Down => (0, -1, 0),
            Dir::Up => (0, 1, 0),
            Dir::North => (0, 0, -1),
            Dir::South => (0, 0, 1),
            Dir::West => (-1, 0, 0),
            Dir::East => (1, 0, 0),
        }
    }

    #[inline]
    pub fn opposite(self) -> Dir {
        match self {
            Dir::Down => Dir::Up,
            Dir::Up => Dir::Down,
            Dir::North => Dir::South,
            Dir::South => Dir::North,
            Dir::West => Dir::East,
            Dir::East => Dir::West,
        }
    }
}

#[inline]
pub fn offset((x, y, z): Pos, (dx, dy, dz): Pos) -> Pos {
    (x + dx, y + dy, z + dz)
}

// ---------------------------------------------------------------------------
// Fluid state (FlowingFluid.FluidState: amount + FALLING, source has no LEVEL)
// ---------------------------------------------------------------------------

/// The observable `FluidState` of one cell: `source` mirrors
/// `FlowingFluid#isSource`, `amount` mirrors `getAmount` (8 for a source),
/// `falling` mirrors the `FALLING` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FluidState {
    pub kind: FluidKind,
    pub amount: u8,
    pub falling: bool,
    pub source: bool,
}

impl FluidState {
    pub fn source(kind: FluidKind) -> Self {
        FluidState { kind, amount: SOURCE_AMOUNT, falling: false, source: true }
    }

    pub fn flowing(kind: FluidKind, amount: u8, falling: bool) -> Self {
        FluidState { kind, amount, falling, source: false }
    }

    /// `FlowingFluid#getAmount`: sources report 8, flowing ones their LEVEL.
    #[inline]
    pub fn get_amount(&self) -> u8 {
        if self.source {
            SOURCE_AMOUNT
        } else {
            self.amount
        }
    }

    /// `FlowingFluid#getLegacyLevel` (L497-502): source -> 0, flowing ->
    /// `8 - min(amount, 8)`, +8 when falling.
    #[inline]
    pub fn legacy_level(&self) -> u8 {
        if self.source {
            0
        } else {
            let base = 8u16.saturating_sub(self.get_amount() as u16);
            (base + if self.falling { 8 } else { 0 }) as u8
        }
    }

    /// `FlowingFluid#getOwnHeight`: amount / 9.
    #[inline]
    pub fn own_height(&self) -> f32 {
        self.get_amount() as f32 / 9.0
    }

    /// The block id this state materialises as (`createLegacyBlock`).
    #[inline]
    pub fn block_id(&self) -> u32 {
        match self.kind {
            FluidKind::Lava => LAVA,
            _ => WATER,
        }
    }
}

fn fluid_kind_of_block(id: u32) -> Option<FluidKind> {
    match id {
        WATER => Some(FluidKind::Water),
        LAVA => Some(FluidKind::Lava),
        _ => None,
    }
}

pub fn fluid_registry() -> &'static FluidRegistry {
    static REG: OnceLock<FluidRegistry> = OnceLock::new();
    REG.get_or_init(FluidRegistry::builtin)
}

/// `Fluid` registry id for a kind: water = 2, lava = 4 (Fluids.java order).
pub fn fluid_id(kind: FluidKind) -> usize {
    match kind {
        FluidKind::Empty => 0,
        FluidKind::Water => 2,
        FluidKind::Lava => 4,
    }
}

fn resolve_block(name: &str) -> u32 {
    static CACHE: OnceLock<std::collections::HashMap<&'static str, u32>> = OnceLock::new();
    let map = CACHE.get_or_init(|| {
        let mut m = std::collections::HashMap::new();
        let reg = crate::block_interaction::block_registry();
        for name in ["obsidian", "cobblestone", "stone", "basalt"] {
            if let Some(id) = reg.id_of(name) {
                m.insert(name, id as u32);
            }
        }
        m
    });
    *map.get(name).unwrap_or(&AIR)
}

pub fn obsidian_block() -> u32 {
    resolve_block("obsidian")
}
pub fn cobblestone_block() -> u32 {
    resolve_block("cobblestone")
}
pub fn stone_block() -> u32 {
    STONE
}

// ---------------------------------------------------------------------------
// The scheduled-tick runtime
// ---------------------------------------------------------------------------

/// Fluid scheduler with Native `(fluid type, position)` identity and ordered
/// `(due_tick, priority, sub_tick_order)` draining.
#[derive(Debug, Clone)]
pub struct FluidRuntime {
    queue: BTreeMap<(u64, i8, i64, Pos, u32), FluidKind>,
    scheduled: HashSet<(u32, Pos)>,
    /// Monotonic scheduling counter for the native `subTickOrder` tiebreak.
    next_order: i64,
    /// Mirrors `ServerLevel`'s gameTicks for this runtime.
    pub ticks: u64,
    /// `EnvironmentAttributes.FAST_LAVA` (Nether true, Overworld false).
    pub fast_lava: bool,
    /// `GameRules.WATER_SOURCE_CONVERSION` default true (GameRules.java L149).
    pub water_source_conversion: bool,
    /// `GameRules.LAVA_SOURCE_CONVERSION` default false (GameRules.java L110).
    pub lava_source_conversion: bool,
    /// Safety valve: at most this many scheduled ticks run per tick.
    pub max_steps_per_tick: usize,
    rng: u64,
}

impl Default for FluidRuntime {
    fn default() -> Self {
        FluidRuntime {
            queue: BTreeMap::new(),
            scheduled: HashSet::new(),
            next_order: 0,
            ticks: 0,
            fast_lava: false,
            water_source_conversion: true,
            lava_source_conversion: false,
            max_steps_per_tick: 8192,
            rng: 0x9E37_79B9_7F4A_7C15,
        }
    }
}

impl FluidRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// `FlowingFluid#getTickDelay` for the kind at this dimension.
    pub fn tick_delay(&self, kind: FluidKind) -> u32 {
        fluid_registry()
            .flow_params(fluid_id(kind), self.fast_lava)
            .map(|p| p.tick_delay)
            .unwrap_or(0)
    }

    pub fn drop_off(&self, kind: FluidKind) -> u32 {
        fluid_registry()
            .flow_params(fluid_id(kind), self.fast_lava)
            .map(|p| p.drop_off)
            .unwrap_or(0)
    }

    pub fn slope_find_distance(&self, kind: FluidKind) -> i32 {
        fluid_registry()
            .flow_params(fluid_id(kind), self.fast_lava)
            .map(|p| p.slope_find_distance as i32)
            .unwrap_or(0)
    }

    pub fn can_convert_to_source(&self, kind: FluidKind) -> bool {
        match kind {
            FluidKind::Water => self.water_source_conversion,
            FluidKind::Lava => self.lava_source_conversion,
            FluidKind::Empty => false,
        }
    }

    /// Number of queued scheduled ticks (tests + diagnostics).
    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    pub fn has_scheduled_tick(&self, pos: Pos, kind: FluidKind) -> bool {
        self.scheduled.contains(&(fluid_id(kind) as u32, pos))
    }

    /// A config-and-clock-identical runtime with an empty queue. Used while the
    /// real runtime is lent out for a tick: schedules made *during* the tick
    /// land here (with the correct `ticks` base) and are merged back after.
    pub fn stub_placeholder(&self) -> FluidRuntime {
        FluidRuntime {
            queue: BTreeMap::new(),
            scheduled: HashSet::new(),
            next_order: self.next_order,
            ticks: self.ticks,
            fast_lava: self.fast_lava,
            water_source_conversion: self.water_source_conversion,
            lava_source_conversion: self.lava_source_conversion,
            max_steps_per_tick: self.max_steps_per_tick,
            rng: self.rng,
        }
    }

    /// Merge the schedules collected in a [`stub_placeholder`](Self::stub_placeholder)
    /// during a tick.
    pub fn absorb(&mut self, other: FluidRuntime) {
        for (key, kind) in other.queue {
            if self.scheduled.insert((key.4, key.3)) {
                self.queue.insert(key, kind);
            }
        }
        self.next_order = self.next_order.max(other.next_order);
    }

    /// Advance the world-clock base used for relative fluid schedules.
    pub fn advance(&mut self, now: u64) {
        self.ticks = now;
    }

    /// Drop every scheduled tick (test helper; vanilla would keep them).
    pub fn clear(&mut self) {
        self.queue.clear();
        self.scheduled.clear();
    }

    /// Persistent view using native SavedTick fields and absolute triggers.
    pub fn saved_ticks(&self) -> Vec<crate::block_ticks_saved_data::SavedFluidTick> {
        self.queue.iter().map(|(&(trigger, priority, order, pos, _), &kind)| {
            crate::block_ticks_saved_data::SavedFluidTick {
                fluid_id: fluid_id(kind) as u32,
                pos,
                trigger_tick: trigger,
                priority,
                sub_tick_order: order,
            }
        }).collect()
    }

    /// Restore persisted fluid ticks, rebuilding the dedupe set and the
    /// native `(trigger, priority, subTickOrder)` drain order.
    pub fn restore_saved(
        &mut self,
        game_ticks: u64,
        ticks: &[crate::block_ticks_saved_data::SavedFluidTick],
    ) {
        self.clear();
        self.ticks = game_ticks;
        for tick in ticks {
            let kind = match tick.fluid_id {
                2 => FluidKind::Water,
                4 => FluidKind::Lava,
                _ => continue,
            };
            let id = fluid_id(kind) as u32;
            if !self.scheduled.insert((id, tick.pos)) { continue; }
            let key = (tick.trigger_tick, tick.priority, tick.sub_tick_order, tick.pos, id);
            self.queue.insert(key, kind);
        }
        self.next_order = self.queue.keys().map(|key| key.2)
            .max().unwrap_or(-1).wrapping_add(1).max(0);
    }

    /// `Level#scheduleTick(pos, fluid, delay)` with the native NORMAL priority.
    /// Returns false when the same fluid type and position is already scheduled.
    pub fn schedule(&mut self, pos: Pos, kind: FluidKind, delay: u32) -> bool {
        self.schedule_with_priority(pos, kind, delay, crate::block_ticks::TickPriority::Normal)
    }

    /// `Level#scheduleTick(pos, fluid, delay, priority)`.
    pub fn schedule_with_priority(
        &mut self,
        pos: Pos,
        kind: FluidKind,
        delay: u32,
        priority: crate::block_ticks::TickPriority,
    ) -> bool {
        let order = self.next_order;
        self.schedule_ordered_at(pos, kind, self.ticks.saturating_add(delay as u64), priority.as_i8(), order)
    }

    /// Insert a persisted Native tick retaining its absolute trigger and order.
    /// This accepts only one pending record per `(fluid type, position)`.
    pub fn schedule_ordered_at(&mut self, pos: Pos, kind: FluidKind, trigger_tick: u64,
        priority: i8, sub_tick_order: i64) -> bool {
        let id = fluid_id(kind) as u32;
        if !self.scheduled.insert((id, pos)) {
            return false;
        }
        self.queue.insert((trigger_tick, priority, sub_tick_order, pos, id), kind);
        self.next_order = self.next_order.max(sub_tick_order.saturating_add(1));
        true
    }

    /// `nextInt(bound)` replacement: deterministic xorshift keyed by
    /// (tick, pos) so tests and replays are stable.
    fn next_int(&mut self, bound: u32) -> u32 {
        if bound == 0 {
            return 0;
        }
        let mut x = self.rng ^ (self.ticks.wrapping_mul(0x2545_F491_4F6C_DD1D));
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x % bound as u64) as u32
    }

    /// One server tick: run every fluid scheduled tick that is due.
    pub fn tick(&mut self, world: &mut BlockWorld) -> Vec<(Pos, u32)> {
        let now = self.ticks;
        let mut due: Vec<(Pos, FluidKind)> = Vec::new();
        while due.len() < self.max_steps_per_tick {
            let Some((&key, &kind)) = self.queue.iter().next() else { break };
            if key.0 > now {
                break;
            }
            self.queue.remove(&key);
            self.scheduled.remove(&(key.4, key.3));
            due.push((key.3, kind));
        }
        let mut updates = Vec::new();
        for (pos, kind) in due {
            self.tick_cell(world, pos, kind, &mut updates);
        }
        self.ticks += 1;
        updates
    }

    /// `FlowingFluid#tick` + `Fluid#tick` for one scheduled position.
    /// Native ProtoChunk.postProcessGeneration invokes FluidState.tick
    /// immediately for an Aquifer-marked fluid position. Reuse that same core
    /// state transition here without draining or advancing the world tick queue.
    pub fn postprocess_generated_position(&mut self, world: &mut BlockWorld, pos: Pos) -> Vec<(Pos,u32)> {
        let Some(state)=world.fluid_state(pos) else { return Vec::new(); };
        let mut updates=Vec::new();
        self.tick_cell(world,pos,state.kind,&mut updates);
        updates
    }

    fn tick_cell(&mut self, world: &mut BlockWorld, pos: Pos, kind: FluidKind, updates: &mut Vec<(Pos, u32)>) {
        let Some(state) = world.fluid_state(pos).filter(|state| state.kind == kind) else { return };
        if !state.source {
            let kind = state.kind;
            let new_state = get_new_liquid(world, pos, kind, self);
            let delay = self.spread_delay(world, pos, state, new_state, kind);
            match new_state {
                None => {
                    // newFluidState.isEmpty() -> the block becomes AIR.
                    if world.set_block_raw(pos, AIR) {
                        updates.push((pos, AIR));
                    }
                    world.notify_block_change(pos);
                }
                Some(next) if next != state => {
                    // LEVEL-only change (the wire id does not change —
                    // documented boundary), but `Level#setBlockAndUpdate` still
                    // notifies the neighbours, which is what makes the drain
                    // cascade run: a stalled level is rescheduled by its
                    // neighbours' own level changes.
                    world.set_fluid_raw(pos, next);
                    self.schedule(pos, kind, delay);
                    world.notify_block_change(pos);
                }
                _ => {}
            }
        }
        if world.fluid_state(pos).is_some() {
            self.spread(world, pos, updates);
        }
    }

    /// `LavaFluid#getSpreadDelay` (L173-178) / `FlowingFluid#getSpreadDelay`.
    fn spread_delay(
        &mut self,
        world: &BlockWorld,
        pos: Pos,
        old: FluidState,
        new: Option<FluidState>,
        kind: FluidKind,
    ) -> u32 {
        let base = self.tick_delay(kind);
        if kind != FluidKind::Lava {
            return base;
        }
        let Some(new) = new else { return base };
        if old.falling || new.falling {
            return base;
        }
        let old_h = fluid_height_at(world, pos, old);
        let new_h = fluid_height_at(world, pos, new);
        if new_h > old_h && self.next_int(4) != 0 {
            base * 4
        } else {
            base
        }
    }

    /// `FlowingFluid#spread` (L136-158).
    fn spread(&mut self, world: &mut BlockWorld, pos: Pos, updates: &mut Vec<(Pos, u32)>) {
        let Some(state) = world.fluid_state(pos) else { return };
        let kind = state.kind;
        let below = offset(pos, Dir::Down.step());
        if can_maybe_pass_through(world, pos, below, kind, Dir::Down) {
            // newBelowFluid may be the EMPTY fluid (None) — it still replaces
            // the cell (with air) when the fluid below allows it.
            let new_below = get_new_liquid(world, below, kind, self);
            let target_kind = new_below.map(|s| s.kind).unwrap_or(FluidKind::Empty);
            let below_state = world.block(below).and_then(fluid_kind_of_block).map(|k| {
                world.fluid_state(below).unwrap_or(FluidState::source(k))
            });
            let replaced = can_be_replaced_with(world, below, below_state, target_kind, Dir::Down);
            if replaced {
                self.spread_to(world, below, kind, new_below, Dir::Down, updates);
                if self.source_neighbor_count(world, pos, kind) >= 3 {
                    self.spread_to_sides(world, pos, updates);
                }
                return;
            }
        }
        if state.source || !is_water_hole(world, pos) {
            self.spread_to_sides(world, pos, updates);
        }
    }

    /// `FlowingFluid#spreadToSides` (L160-175).
    fn spread_to_sides(&mut self, world: &mut BlockWorld, pos: Pos, updates: &mut Vec<(Pos, u32)>) {
        let Some(state) = world.fluid_state(pos) else { return };
        let kind = state.kind;
        let mut neighbor = state.get_amount() as i32 - self.drop_off(kind) as i32;
        if state.falling {
            neighbor = 7;
        }
        if neighbor <= 0 {
            return;
        }
        let spreads = self.get_spread(world, pos);
        for (dir, new_state) in spreads {
            let target = offset(pos, dir.step());
            self.spread_to(world, target, kind, Some(new_state), dir, updates);
        }
    }

    /// `FlowingFluid#getSpread` (L418-451). Returns the surviving directions in
    /// vanilla `Direction.Plane.HORIZONTAL` order (deterministic).
    fn get_spread(&mut self, world: &BlockWorld, pos: Pos) -> Vec<(Dir, FluidState)> {
        let Some(state) = world.fluid_state(pos) else { return Vec::new() };
        let kind = state.kind;
        let mut lowest = 1000i32;
        let mut result: Vec<(Dir, FluidState)> = Vec::new();
        for dir in Dir::HORIZONTAL {
            let test = offset(pos, dir.step());
            if !can_maybe_pass_through(world, pos, test, kind, dir) {
                continue;
            }
            let Some(new_fluid) = get_new_liquid(world, test, kind, self) else { continue };
            // canHoldSpecificFluid: no LiquidBlockContainer in this world model.
            let distance = if is_water_hole(world, test) {
                0
            } else {
                self.get_slope_distance(world, test, 1, dir.opposite())
            };
            if distance < lowest {
                result.clear();
            }
            if distance <= lowest {
                let test_state = world.block(test).and_then(fluid_kind_of_block).map(|k| {
                    world.fluid_state(test).unwrap_or(FluidState::source(k))
                });
                if can_be_replaced_with(world, test, test_state, new_fluid.kind, dir) {
                    result.push((dir, new_fluid));
                }
                lowest = distance;
            }
        }
        result
    }

    /// `FlowingFluid#getSlopeDistance` (L318-339).
    fn get_slope_distance(&mut self, world: &BlockWorld, pos: Pos, pass: i32, from: Dir) -> i32 {
        let Some(state) = world.fluid_state(pos) else { return 1000 };
        let kind = state.kind;
        let mut lowest = 1000i32;
        for dir in Dir::HORIZONTAL {
            if dir == from {
                continue;
            }
            let test = offset(pos, dir.step());
            if !can_pass_through(world, pos, test, kind, dir) {
                continue;
            }
            if is_water_hole(world, test) {
                return pass;
            }
            if pass < self.slope_find_distance(kind) {
                let v = self.get_slope_distance(world, test, pass + 1, dir.opposite());
                if v < lowest {
                    lowest = v;
                }
            }
        }
        lowest
    }

    /// `FlowingFluid#sourceNeighborCount` (L363-373).
    fn source_neighbor_count(&self, world: &BlockWorld, pos: Pos, kind: FluidKind) -> u32 {
        let mut count = 0;
        for dir in Dir::HORIZONTAL {
            let test = offset(pos, dir.step());
            if let Some(s) = world.fluid_state(test) {
                if s.kind == kind && s.source {
                    count += 1;
                }
            }
        }
        count
    }

    /// `FlowingFluid#spreadTo` (L305-316) with the `LavaFluid` override
    /// (L191-203): lava poured down onto water turns it into stone.
    /// `target == None` is the EMPTY fluid, whose legacy block is AIR.
    fn spread_to(
        &mut self,
        world: &mut BlockWorld,
        pos: Pos,
        moving_kind: FluidKind,
        target: Option<FluidState>,
        dir: Dir,
        updates: &mut Vec<(Pos, u32)>,
    ) {
        if moving_kind == FluidKind::Lava && dir == Dir::Down {
            if let Some(current) = world.fluid_state(pos) {
                if current.kind == FluidKind::Water {
                    // state.getBlock() instanceof LiquidBlock -> water is one.
                    if world.set_block_raw(pos, STONE) {
                        updates.push((pos, STONE));
                    }
                    world.notify_block_change(pos);
                    return;
                }
            }
        }
        let Some(target) = target else {
            // EmptyFluid.createLegacyBlock() == AIR
            if world.set_block_raw(pos, AIR) {
                updates.push((pos, AIR));
            }
            world.notify_block_change(pos);
            return;
        };
        // Level#setBlock with an identical state is a no-op (no reschedule).
        if world.fluid_state(pos) == Some(target) {
            return;
        }
        let before = world.block(pos);
        // BlockWorld performs the checked Native water-wash loot path before
        // replacing an age block. Unsupported/LBC/container targets remain in
        // place; do not publish a fluid update for a rejected replacement.
        if !world.set_fluid_raw(pos, target) {
            return;
        }
        let after = Some(target.block_id());
        if before != after {
            updates.push((pos, target.block_id()));
        }
        // LiquidBlock.onPlace: shouldSpreadLiquid + scheduleTick(tickDelay) and
        // the neighbour updates of setBlockAndUpdate.
        world.notify_block_change(pos);
    }
}

/// `FlowingFluid#canBeReplacedWith` dispatch for the fluid state in the target
/// cell (`EmptyFluid` always returns true).
fn can_be_replaced_with(
    world: &BlockWorld,
    pos: Pos,
    state: Option<FluidState>,
    incoming: FluidKind,
    dir: Dir,
) -> bool {
    let Some(state) = state else { return true };
    match state.kind {
        FluidKind::Water => dir == Dir::Down && incoming != FluidKind::Water,
        FluidKind::Lava => {
            // LavaFluid: getHeight(level, pos) >= 0.44444445 && incoming water.
            fluid_height_at(world, pos, state) >= 0.444_444_45 && incoming == FluidKind::Water
        }
        FluidKind::Empty => true,
    }
}

// Pinned 26.3 WASHED_AWAY_BY_FLUIDS membership, flattened through nested
// built-in block tags (including #air, #saplings, #buttons, #candles, etc.).
// `tags::TagInventory` contains only TagKey identities, not their JSON values,
// so this compact checked-in table is the available content source. Names that
// are not in this server's block registry are ignored during initialization.
const WASHED_AWAY_BY_FLUIDS_26_3: &str = "\
acacia_button acacia_sapling activator_rail air allium attached_melon_stem attached_pumpkin_stem azalea azure_bluet bamboo_button bamboo_sapling beetroots big_dripleaf big_dripleaf_stem birch_button birch_sapling black_candle black_carpet blue_candle blue_carpet blue_orchid brain_coral brain_coral_fan brain_coral_wall_fan brown_candle brown_carpet brown_mushroom bubble_coral bubble_coral_fan bubble_coral_wall_fan bush cactus_flower candle carrots cave_air cave_vines cave_vines_plant cherry_button cherry_sapling chorus_flower chorus_plant closed_eyeblossom cobweb cocoa comparator copper_golem_statue copper_torch copper_wall_torch cornflower creeper_head creeper_wall_head crimson_button crimson_fungus crimson_roots cyan_candle cyan_carpet dandelion dark_oak_button dark_oak_sapling dead_bush detector_rail dragon_head dragon_wall_head end_rod exposed_copper_golem_statue fern fire fire_coral fire_coral_fan fire_coral_wall_fan firefly_bush flower_pot flowering_azalea frogspawn glow_lichen golden_dandelion gray_candle gray_carpet green_candle green_carpet hanging_roots heavy_core horn_coral horn_coral_fan horn_coral_wall_fan jungle_button jungle_sapling kelp kelp_plant large_fern lava leaf_litter lever light light_blue_candle light_blue_carpet light_gray_candle light_gray_carpet lilac lily_of_the_valley lily_pad lime_candle lime_carpet magenta_candle magenta_carpet mangrove_button mangrove_propagule melon_stem moss_carpet nether_sprouts nether_wart oak_button oak_sapling open_eyeblossom orange_candle orange_carpet orange_tulip oxeye_daisy oxidized_copper_golem_statue pale_hanging_moss pale_moss_carpet pale_oak_button pale_oak_sapling peony piglin_head piglin_wall_head pink_candle pink_carpet pink_petals pink_tulip pitcher_crop pitcher_plant player_head player_wall_head polished_blackstone_button poplar_button poplar_sapling poppy potatoes potted_acacia_sapling potted_allium potted_azalea_bush potted_azure_bluet potted_bamboo potted_birch_sapling potted_blue_orchid potted_brown_mushroom potted_cactus potted_cherry_sapling potted_closed_eyeblossom potted_cornflower potted_crimson_fungus potted_crimson_roots potted_dandelion potted_dark_oak_sapling potted_dead_bush potted_fern potted_flowering_azalea_bush potted_golden_dandelion potted_jungle_sapling potted_lily_of_the_valley potted_mangrove_propagule potted_oak_sapling potted_open_eyeblossom potted_orange_tulip potted_oxeye_daisy potted_pale_oak_sapling potted_pink_tulip potted_poplar_sapling potted_poppy potted_red_mushroom potted_red_tulip potted_spruce_sapling potted_torchflower potted_warped_fungus potted_warped_roots potted_white_tulip potted_wither_rose powder_snow powered_rail pumpkin_stem purple_candle purple_carpet rail red_candle red_carpet red_mushroom red_shrub red_tulip redstone_torch redstone_wall_torch redstone_wire repeater resin_clump rose_bush scaffolding sea_pickle seagrass shelf_mushroom short_dry_grass short_grass skeleton_skull skeleton_wall_skull small_dripleaf snow soul_fire soul_torch soul_wall_torch spore_blossom spruce_button spruce_sapling stone_button straw_bed sunflower sweet_berry_bush tall_dry_grass tall_grass tall_seagrass torch torchflower torchflower_crop tripwire tripwire_hook tube_coral tube_coral_fan tube_coral_wall_fan twisting_vines twisting_vines_plant vine void_air wall_torch warped_button warped_fungus warped_roots water waxed_copper_golem_statue waxed_exposed_copper_golem_statue waxed_oxidized_copper_golem_statue waxed_weathered_copper_golem_statue weathered_copper_golem_statue weeping_vines weeping_vines_plant wheat white_candle white_carpet white_tulip wildflowers wither_rose wither_skeleton_skull wither_skeleton_wall_skull yellow_candle yellow_carpet zombie_head zombie_wall_head";

fn washed_away_block_ids() -> &'static HashSet<u32> {
    static IDS: OnceLock<HashSet<u32>> = OnceLock::new();
    IDS.get_or_init(|| {
        WASHED_AWAY_BY_FLUIDS_26_3
            .split_ascii_whitespace()
            .filter_map(crate::worldgen::block_id)
            .collect()
    })
}

fn can_hold_any_fluid(world: &BlockWorld, pos: Pos) -> bool {
    world.block(pos).is_some_and(|id| washed_away_block_ids().contains(&id))
}

/// `FlowingFluid#getHeight` (L509-514): 1.0 when the same fluid sits directly
/// above, otherwise the own height.
fn fluid_height_at(world: &BlockWorld, pos: Pos, state: FluidState) -> f32 {
    let above = offset(pos, Dir::Up.step());
    match world.fluid_state(above) {
        Some(a) if a.kind == state.kind => 1.0,
        _ => state.own_height(),
    }
}

/// `FlowingFluid#canPassThroughWall` (L259-295). The server has the pinned
/// collision table; use its Native full-face flags for known state-local or
/// position-only shapes. A missing/contextual shape fails closed as a solid
/// face. This lets washed plants with narrow collision shapes pass without
/// treating a chest or unknown solid state as air.
fn collision_face_full(world: &BlockWorld, pos: Pos, id: u32, face: Dir) -> bool {
    if !is_solid(id) {
        return false;
    }
    // FlowingFluid calls BlockState.getCollisionShape(level, pos), which uses
    // CollisionContext.empty(). Native ScaffoldingBlock returns Shapes.empty
    // for that context; its broad, state-dependent entity collision shape must
    // not be mistaken for a fluid barrier. Keep this exception type-specific.
    static SCAFFOLDING: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    if SCAFFOLDING.get_or_init(|| crate::worldgen::block_id("scaffolding")) == &Some(id) {
        return false;
    }
    component_core::voxel::table().ok()
        .and_then(|table| table.shape_at(world.state_at(pos), [pos.0, pos.1, pos.2]))
        .map(|shape| shape.face_full(face as usize))
        .unwrap_or(true)
}

fn can_pass_through_wall(world: &BlockWorld, from: Pos, target: Pos, dir: Dir) -> bool {
    let from_id = world.block(from).unwrap_or(AIR);
    let target_id = world.block(target).unwrap_or(AIR);
    !collision_face_full(world, from, from_id, dir)
        && !collision_face_full(world, target, target_id, dir.opposite())
}

/// `FlowingFluid#canMaybePassThrough` (L355-357): not a SOURCE of the same
/// fluid, can hold any fluid, and the wall is passable.
fn can_maybe_pass_through(world: &BlockWorld, from: Pos, target: Pos, kind: FluidKind, dir: Dir) -> bool {
    if let Some(tstate) = world.fluid_state(target) {
        if tstate.kind == kind && tstate.source {
            return false;
        }
    }
    can_hold_any_fluid(world, target) && can_pass_through_wall(world, from, target, dir)
}

/// `FlowingFluid#canPassThrough` (L351-353): both the wall test and "the
/// target can hold this specific fluid" (always true without
/// LiquidBlockContainer blocks).
fn can_pass_through(world: &BlockWorld, from: Pos, target: Pos, kind: FluidKind, dir: Dir) -> bool {
    // LiquidBlockContainer-specific `canHoldSpecificFluid` hooks are not
    // represented in BlockWorld; the built-in washed-tag subset is exact.
    can_maybe_pass_through(world, from, target, kind, dir)
}

/// `FlowingFluid#isWaterHole` (L341-349).
fn is_water_hole(world: &BlockWorld, pos: Pos) -> bool {
    let below = offset(pos, Dir::Down.step());
    if !can_pass_through_wall(world, pos, below, Dir::Down) {
        return false;
    }
    if let Some(state) = world.fluid_state(pos) {
        if let Some(bs) = world.fluid_state(below) {
            if bs.kind == state.kind {
                return true;
            }
        }
    }
    can_hold_any_fluid(world, below)
}

/// `FlowingFluid#getNewLiquid` (L177-210). `None` == the EMPTY fluid.
fn get_new_liquid(world: &BlockWorld, pos: Pos, kind: FluidKind, rt: &mut FluidRuntime) -> Option<FluidState> {
    let mut highest = 0u8;
    let mut sources = 0u32;
    for dir in Dir::HORIZONTAL {
        let test = offset(pos, dir.step());
        let Some(state) = world.fluid_state(test) else { continue };
        if state.kind != kind {
            continue;
        }
        if !can_pass_through_wall(world, pos, test, dir) {
            continue;
        }
        if state.source {
            sources += 1;
        }
        highest = highest.max(state.get_amount());
    }
    if sources >= 2 && rt.can_convert_to_source(kind) {
        let below = offset(pos, Dir::Down.step());
        let below_solid = is_solid(world.block(below).unwrap_or(AIR));
        let below_source = world
            .fluid_state(below)
            .map(|s| s.kind == kind && s.source)
            .unwrap_or(false);
        if below_solid || below_source {
            return Some(FluidState::source(kind));
        }
    }
    let above = offset(pos, Dir::Up.step());
    if let Some(a) = world.fluid_state(above) {
        if a.kind == kind && can_pass_through_wall(world, pos, above, Dir::Up) {
            return Some(FluidState::flowing(kind, SOURCE_AMOUNT, true));
        }
    }
    let amount = highest as i32 - rt.drop_off(kind) as i32;
    if amount <= 0 {
        None
    } else {
        Some(FluidState::flowing(kind, amount as u8, false))
    }
}

// ---------------------------------------------------------------------------
// Tests: pinned vanilla spread geometry
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{DIRT, GRASS_BLOCK, HEIGHT, MIN_Y, SAND};

    const FLOOR_Y: i32 = 90;
    const FLOOD_Y: i32 = FLOOR_Y + 1;

    /// A loaded chunk 0,0 with a stone floor at y = 90 spanning the whole
    /// 16x16 chunk; everything above stays air (the seeded terrain tops out at
    /// the sea surface, far below).
    fn flat_world() -> BlockWorld {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                w.set_block_raw((x, FLOOR_Y, z), STONE);
            }
        }
        w.fluid.clear();
        w.fluid.ticks = 0;
        w
    }

    fn run(w: &mut BlockWorld, ticks: u32) -> Vec<(Pos, u32)> {
        let mut all = Vec::new();
        for _ in 0..ticks {
            all.extend(w.tick_fluids());
        }
        all
    }

    fn count_fluid(w: &BlockWorld, kind: FluidKind) -> usize {
        let mut n = 0;
        for x in 0..16 {
            for z in 0..16 {
                for y in FLOOD_Y..FLOOD_Y + 10 {
                    if let Some(s) = w.fluid_state((x, y, z)) {
                        if s.kind == kind {
                            n += 1;
                        }
                    }
                }
            }
        }
        n
    }

    #[test]
    fn water_spreads_exactly_seven_blocks_on_flat_ground() {
        // Water: slope 4 / dropOff 1 / delay 5. Source at (8,91,8): ring d has
        // amount 8-d, the last ring (d=7) has amount 1 -> 113 water cells.
        let mut w = flat_world();
        w.set_block((8, FLOOD_Y, 8), WATER);
        let updates = run(&mut w, 80);
        assert_eq!(count_fluid(&w, FluidKind::Water), 113, "diamond radius 7");
        // Levels per manhattan ring.
        for d in 1..=7u8 {
            let x = 8 + d as i32;
            let s = w.fluid_state((x, FLOOD_Y, 8)).expect("ring filled");
            assert_eq!(s.kind, FluidKind::Water);
            assert_eq!(s.get_amount(), 8 - d, "ring {d} amount");
            assert!(!s.falling);
            assert_eq!(s.legacy_level(), d, "legacy LEVEL == distance");
        }
        // One cell further than the drop-off allows stays air.
        assert_eq!(w.block((0, FLOOD_Y, 8)), Some(AIR), "distance 8 is dry");
        // The wire only sees id changes: every update is water or air.
        assert!(updates.iter().all(|(_, id)| *id == WATER || *id == AIR));
        assert!(updates.iter().any(|(p, id)| *p == (9, FLOOD_Y, 8) && *id == WATER));
    }

    #[test]
    fn lava_spreads_three_blocks_in_the_overworld() {
        // Lava (slow): slope 2 / dropOff 2 / delay 30 -> rings 6, 4, 2 (25 cells).
        let mut w = flat_world();
        w.set_block((8, FLOOD_Y, 8), LAVA);
        run(&mut w, 260);
        assert_eq!(count_fluid(&w, FluidKind::Lava), 25, "diamond radius 3");
        for (d, amount) in [(1u8, 6u8), (2, 4), (3, 2)] {
            let s = w.fluid_state((8 + d as i32, FLOOD_Y, 8)).expect("ring filled");
            assert_eq!(s.get_amount(), amount, "lava ring {d}");
        }
        assert_eq!(w.block((12, FLOOD_Y, 8)), Some(AIR), "distance 4 is dry");
        // Vanilla delay: 30 ticks per ring, no fast lava in the overworld.
        assert_eq!(w.fluid.tick_delay(FluidKind::Lava), 30);
        assert_eq!(w.fluid.drop_off(FluidKind::Lava), 2);
    }

    #[test]
    fn falling_water_column_then_seven_wide_ring() {
        // A 1x1 shaft (stone walls at y 92..=95) over the floor: the source at
        // y=95 can only pour down, so the column is FALLING (amount 8) and the
        // landing cell spreads with the neighbour amount forced to 7.
        let mut w = flat_world();
        for y in (FLOOD_Y + 1)..=(FLOOD_Y + 4) {
            for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                w.set_block_raw((8 + dx, y, 8 + dz), STONE);
            }
        }
        w.fluid.clear();
        w.fluid.ticks = 0;
        w.set_block((8, FLOOD_Y + 4, 8), WATER);
        run(&mut w, 120);
        for dy in 0..4 {
            let s = w.fluid_state((8, FLOOD_Y + dy, 8)).expect("column filled");
            assert!(s.falling, "column cell +{dy} is FALLING");
            assert_eq!(s.get_amount(), 8);
            assert_eq!(s.legacy_level(), 8, "LEVEL 8 = falling");
        }
        let side = w.fluid_state((9, FLOOD_Y, 8)).expect("side spread");
        assert!(!side.falling);
        assert_eq!(side.get_amount(), 7, "spreadToSides forces 7 when falling");
        assert_eq!(count_fluid(&w, FluidKind::Water), 4 + 113);
        // The source itself has no LEVEL property.
        assert!(w.fluid_state((8, FLOOD_Y + 4, 8)).unwrap().source);
    }

    #[test]
    fn two_adjacent_water_sources_make_a_new_source() {
        // water_source_conversion default true: 2 source neighbours + solid
        // below -> a new source in between.
        let mut w = flat_world();
        w.set_block((8, FLOOD_Y, 8), WATER);
        w.set_block((10, FLOOD_Y, 8), WATER);
        run(&mut w, 40);
        let mid = w.fluid_state((9, FLOOD_Y, 8)).expect("middle filled");
        assert!(mid.source, "2 sources + solid below -> source");
        assert_eq!(mid.legacy_level(), 0);
    }

    #[test]
    fn two_adjacent_lava_sources_do_not_make_a_source() {
        // lava_source_conversion default false -> the middle cell stays flowing.
        let mut w = flat_world();
        w.set_block((8, FLOOD_Y, 8), LAVA);
        w.set_block((10, FLOOD_Y, 8), LAVA);
        run(&mut w, 120);
        let mid = w.fluid_state((9, FLOOD_Y, 8)).expect("middle filled");
        assert!(!mid.source, "lava does not convert sources by default");
        assert_eq!(mid.get_amount(), 6, "8 - dropOff 2");
    }

    #[test]
    fn removing_the_source_drains_the_whole_puddle() {
        let mut w = flat_world();
        w.set_block((8, FLOOD_Y, 8), WATER);
        run(&mut w, 80);
        assert_eq!(count_fluid(&w, FluidKind::Water), 113);
        // Digging the source away (S1 set_block) notifies the neighbours.
        w.set_block((8, FLOOD_Y, 8), AIR);
        run(&mut w, 700);
        assert_eq!(count_fluid(&w, FluidKind::Water), 0, "flowing water fully drains");
        assert_eq!(w.block((9, FLOOD_Y, 8)), Some(AIR));
    }

    #[test]
    fn water_above_lava_turns_the_lava_into_obsidian() {
        // LiquidBlock.shouldSpreadLiquid: a lava SOURCE touching water becomes
        // obsidian (flowing lava would become cobblestone).
        let mut w = flat_world();
        w.set_block((8, FLOOD_Y, 8), LAVA);
        w.set_block((8, FLOOD_Y + 1, 8), WATER);
        assert_eq!(w.block((8, FLOOD_Y, 8)), Some(obsidian_block()), "source -> obsidian");
        assert_eq!(obsidian_block(), 237, "obsidian registry id");
    }

    #[test]
    fn flowing_lava_touching_water_turns_into_cobblestone() {
        let mut w = flat_world();
        // Build a flowing lava cell (not a source) next to water.
        w.set_block((8, FLOOD_Y, 8), LAVA);
        w.set_fluid_raw((8, FLOOD_Y, 8), FluidState::flowing(FluidKind::Lava, 6, false));
        w.set_block((8, FLOOD_Y + 1, 8), WATER);
        assert_eq!(w.block((8, FLOOD_Y, 8)), Some(cobblestone_block()), "flowing -> cobblestone");
        assert_eq!(cobblestone_block(), 12);
    }

    #[test]
    fn lava_poured_onto_water_makes_stone() {
        // LavaFluid.spreadTo(DOWN) onto water -> stone.
        let mut w = flat_world();
        w.set_block((8, FLOOD_Y, 8), WATER);
        w.set_block((8, FLOOD_Y + 1, 8), LAVA);
        run(&mut w, 40);
        assert_eq!(w.block((8, FLOOD_Y, 8)), Some(STONE), "lava onto water -> stone");
    }

    #[test]
    fn lava_beside_water_converts_but_below_is_only_checked_on_the_flow() {
        // LiquidBlock.shouldSpreadLiquid inspects UP + the four horizontal
        // neighbours only, so:
        //  - water horizontally adjacent -> immediate obsidian (lava source);
        //  - water directly BELOW is not seen by the neighbour check, the lava
        //    survives until it actually flows down (-> stone, pinned above).
        let mut w = flat_world();
        w.set_block((9, FLOOD_Y, 8), LAVA);
        w.set_block((8, FLOOD_Y, 8), WATER);
        assert_eq!(w.block((9, FLOOD_Y, 8)), Some(obsidian_block()), "horizontal water -> obsidian");

        let mut w = flat_world();
        w.set_block((8, FLOOD_Y + 1, 8), LAVA);
        w.set_block((8, FLOOD_Y, 8), WATER);
        assert_eq!(w.block((8, FLOOD_Y + 1, 8)), Some(LAVA), "water below is not in the check set");
        run(&mut w, 40);
        assert_eq!(w.block((8, FLOOD_Y, 8)), Some(STONE), "then the down flow makes stone");
    }

    #[test]
    fn lava_spread_delay_quadruples_on_three_of_four_rolls() {
        // The pinned helper now matches LavaFluid.getSpreadDelay (nextInt(4) != 0).
        let r = fluid_registry();
        assert_eq!(r.lava_spread_delay(false, true, 0), 30);
        assert_eq!(r.lava_spread_delay(false, true, 1), 120);
        assert_eq!(r.lava_spread_delay(false, true, 3), 120);
        assert_eq!(r.lava_spread_delay(false, false, 1), 30);
        assert_eq!(r.lava_spread_delay(true, true, 1), 40);
    }

    #[test]
    fn fluid_state_heights_and_levels() {
        let src = FluidState::source(FluidKind::Water);
        assert_eq!(src.get_amount(), 8);
        assert_eq!(src.legacy_level(), 0);
        assert!((src.own_height() - 8.0 / 9.0).abs() < 1e-6);
        let fl = FluidState::flowing(FluidKind::Water, 3, false);
        assert_eq!(fl.legacy_level(), 5);
        let fall = FluidState::flowing(FluidKind::Water, 8, true);
        assert_eq!(fall.legacy_level(), 8);
        assert_eq!(fall.block_id(), WATER);
        assert_eq!(FluidState::source(FluidKind::Lava).block_id(), LAVA);
    }

    #[test]
    fn solid_floor_never_becomes_fluid_and_air_above_stays_air() {
        let mut w = flat_world();
        // A stone cell is never passable.
        w.set_block((3, FLOOD_Y, 3), DIRT);
        w.set_block((4, FLOOD_Y, 3), GRASS_BLOCK);
        w.set_block((5, FLOOD_Y, 3), SAND);
        w.set_block((8, FLOOD_Y, 8), WATER);
        run(&mut w, 80);
        for p in [(3, FLOOD_Y, 3), (4, FLOOD_Y, 3), (5, FLOOD_Y, 3)] {
            assert!(is_solid(w.block(p).unwrap()), "solid block keeps its id at {p:?}");
        }
        // Water never leaks through the floor.
        assert_eq!(w.block((8, FLOOR_Y, 8)), Some(STONE));
        assert!(w.fluid_state((8, FLOOR_Y, 8)).is_none());
    }

    #[test]
    fn native_washed_tag_allows_crop_flow_but_keeps_solid_and_waterlogged_blocks() {
        let mut w = flat_world();
        let wheat = crate::worldgen::block_id("wheat").expect("registered wheat");
        let chest = crate::worldgen::block_id("chest").expect("registered chest");
        let stairs = crate::worldgen::block_id("oak_stairs").expect("registered stairs");
        let source = (8, FLOOD_Y, 8);
        let crop = (9, FLOOD_Y, 8);
        let chest_pos = (7, FLOOD_Y, 8);
        let waterlogged_stairs = (8, FLOOD_Y, 7);

        assert!(washed_away_block_ids().contains(&wheat),
            "the pinned washed_away_by_fluids tag includes wheat");
        assert!(!washed_away_block_ids().contains(&crate::worldgen::STONE));
        assert!(!washed_away_block_ids().contains(&chest));
        assert!(!washed_away_block_ids().contains(&stairs));

        assert!(w.set_block(crop, wheat));
        assert!(w.set_block(chest_pos, chest));
        assert!(w.set_block_with_props(waterlogged_stairs, stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));
        let stairs_state = w.state_at(waterlogged_stairs);

        assert!(!collision_face_full(&w, crop, wheat, Dir::East),
            "the crop collision shape does not occlude the fluid face");
        assert!(can_hold_any_fluid(&w, crop));
        assert!(!can_hold_any_fluid(&w, chest_pos), "solid containers are not washed away");
        assert!(!can_hold_any_fluid(&w, waterlogged_stairs),
            "waterlogged solid blocks are not replaced by a second fluid block");

        // `set_block` notifies neighboring blocks and already queues the
        // source fluid tick. Use the raw fixture setter here so this test
        // exercises the explicit imported/native scheduler insertion below.
        assert!(w.set_block_raw(source, WATER));
        assert!(w.fluid.schedule_ordered_at(source, FluidKind::Water, 0, 0, 0));
        let updates = w.tick_fluids();
        assert!(updates.contains(&(crop, WATER)),
            "the scheduled runtime washes the tagged crop away: {updates:?}");
        assert_eq!(w.block(crop), Some(WATER));
        assert_eq!(w.block(chest_pos), Some(chest));
        assert_eq!(w.block(waterlogged_stairs), Some(stairs));
        assert_eq!(w.state_at(waterlogged_stairs), stairs_state,
            "waterlogged state remains unchanged");
    }

    #[test]
    fn scaffolding_uses_native_empty_fluid_collision_but_is_not_falsely_replaced() {
        let mut world = flat_world();
        let scaffold = crate::worldgen::block_id("scaffolding").expect("scaffolding");
        let source = (8, FLOOD_Y, 8);
        let scaffold_pos = (9, FLOOD_Y, 8);
        assert!(world.set_block_raw(scaffold_pos, scaffold));
        assert!(world.set_block_raw(source, WATER));
        assert!(!collision_face_full(&world, scaffold_pos, scaffold, Dir::West),
            "Native ScaffoldingBlock#getCollisionShape(empty context) is Shapes.empty");
        assert!(can_pass_through_wall(&world, source, scaffold_pos, Dir::East));

        assert!(world.fluid.schedule_ordered_at(source, FluidKind::Water, 0, 0, 0));
        let updates = world.tick_fluids();
        assert!(updates.iter().any(|(pos, id)| *id == WATER && *pos != scaffold_pos),
            "the real scheduler still advances water through its open surrounding faces: {updates:?}");
        assert_eq!(world.block(scaffold_pos), Some(scaffold),
            "scaffolding is a LiquidBlockContainer; until waterlogging is modeled it must remain intact");
    }

    #[test]
    fn scheduled_water_wash_emits_complete_crop_loot_once_and_cold_reopens() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_water_crop_loot_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let source = (8, FLOOD_Y, 8);
        let crop = (9, FLOOD_Y, 8);
        let wheat = crate::worldgen::block_id("wheat").expect("wheat");
        let mature = crate::state_props::state_id(wheat, &[("age", "7")])
            .expect("Native mature wheat state");
        let expected_stacks;
        let expected_fluid_ticks;
        {
            let mut world = BlockWorld::with_storage(42, &dir);
            world.get_or_generate(0, 0);
            for x in 7..=10 {
                for z in 7..=9 {
                    assert!(world.set_block_raw((x, FLOOR_Y, z), STONE));
                }
            }
            assert!(world.set_block_with_props(crop, wheat, &[("age", "7")]));
            world.states.insert(crop, mature);
            assert!(world.set_block_raw(source, WATER));
            assert!(world.fluid.schedule_ordered_at(source, FluidKind::Water, 0, 0, 0));

            let updates = world.tick_fluids();
            assert!(updates.contains(&(crop, WATER)), "scheduled water replaces mature crop: {updates:?}");
            assert_eq!(world.block(crop), Some(WATER));
            assert!(!world.dropped_items.is_empty(),
                "fully evaluated Native wheat loot is emitted after the replacement");
            expected_stacks = world.dropped_items.values()
                .map(|item| item.stack.clone())
                .collect::<Vec<_>>();
            assert!(expected_stacks.iter().all(|stack| stack.item.is_some() && stack.count > 0),
                "every wash result has a concrete item ID and positive count: {expected_stacks:?}");
            assert_eq!(world.pending_item_spawns.len(), expected_stacks.len(),
                "each generated drop is queued for the normal spawn packet path");
            expected_fluid_ticks = world.fluid.saved_ticks();
            assert!(!expected_fluid_ticks.is_empty(),
                "the scheduled spread leaves pending fluid work to cold-reopen");
            // This isolated test advances the fluid runtime directly, so align
            // the saved world tick base with its absolute trigger times.
            world.clock.game_time = world.fluid.ticks as i64;
            world.save_world().expect("persist replaced chunk and dropped entities");
        }
        let mut reopened = BlockWorld::with_storage(42, &dir);
        reopened.get_or_generate(0, 0);
        assert_eq!(reopened.block(crop), Some(WATER), "cold reopen keeps the fluid replacement");
        let reopened_stacks = reopened.dropped_items.values()
            .map(|item| item.stack.clone())
            .collect::<Vec<_>>();
        assert_eq!(reopened_stacks, expected_stacks,
            "cold reopen preserves every dropped item ID, count, and component patch exactly once");
        assert_eq!(reopened.fluid.saved_ticks(), expected_fluid_ticks,
            "cold reopen retains the real pending fluid schedule");
        // Process the saved schedule. The crop cell is already fluid, so this
        // catches replay that would duplicate its loot after a restart.
        for _ in 0..16 {
            reopened.tick_fluids();
        }
        let after_replay = reopened.dropped_items.values()
            .map(|item| item.stack.clone())
            .collect::<Vec<_>>();
        assert_eq!(after_replay, expected_stacks,
            "processing restored fluid ticks does not duplicate or alter wash loot");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lava_replacement_of_a_supported_crop_never_awards_water_wash_loot() {
        let mut world = flat_world();
        let source = (8, FLOOD_Y, 8);
        let crop = (9, FLOOD_Y, 8);
        let wheat = crate::worldgen::block_id("wheat").expect("wheat");
        for x in 7..=10 {
            for z in 7..=9 {
                assert!(world.set_block_raw((x, FLOOR_Y, z), STONE));
            }
        }
        assert!(world.set_block(crop, wheat));
        assert!(world.set_block_raw(source, LAVA));
        assert!(world.fluid.schedule_ordered_at(source, FluidKind::Lava, 0, 0, 0));
        let updates = world.tick_fluids();
        assert!(updates.contains(&(crop, LAVA)), "scheduled lava replaces supported crop: {updates:?}");
        assert_eq!(world.block(crop), Some(LAVA));
        assert!(world.dropped_items.is_empty(), "LavaFluid does not call block drop resources");
        assert!(world.pending_item_spawns.is_empty());
    }

    #[test]
    fn water_fluid_setter_fails_closed_for_containers_and_waterlogged_blocks() {
        let mut world = flat_world();
        let chest = crate::worldgen::block_id("chest").expect("chest");
        let scaffold = crate::worldgen::block_id("scaffolding").expect("scaffolding");
        let chest_pos = (5, FLOOD_Y, 8);
        let scaffold_pos = (6, FLOOD_Y, 8);
        assert!(world.set_block_raw(chest_pos, chest));
        assert!(world.set_block_with_props(scaffold_pos, scaffold, &[
            ("bottom", "false"), ("distance", "1"), ("waterlogged", "false"),
        ]));
        assert!(!world.set_fluid_raw(chest_pos, FluidState::source(FluidKind::Water)));
        assert!(!world.set_fluid_raw(scaffold_pos, FluidState::source(FluidKind::Water)));
        assert_eq!(world.block(chest_pos), Some(chest));
        assert_eq!(world.block(scaffold_pos), Some(scaffold));
        assert!(world.dropped_items.is_empty());
    }

    #[test]
    fn fluid_replacement_of_existing_liquids_keeps_native_direction_rules() {
        let w = flat_world();
        let pos = (4, FLOOD_Y, 4);
        let water = FluidState::source(FluidKind::Water);
        let shallow_lava = FluidState::flowing(FluidKind::Lava, 3, false);
        let enough_lava = FluidState::flowing(FluidKind::Lava, 4, false);
        assert!(can_be_replaced_with(&w, pos, None, FluidKind::Water, Dir::East),
            "empty fluid accepts incoming flow in every direction");
        assert!(!can_be_replaced_with(&w, pos, Some(water), FluidKind::Water, Dir::Down),
            "water does not replace water even downward");
        assert!(can_be_replaced_with(&w, pos, Some(water), FluidKind::Lava, Dir::Down),
            "non-water fluid can replace water from above");
        assert!(!can_be_replaced_with(&w, pos, Some(water), FluidKind::Lava, Dir::East),
            "water is not replaced horizontally");
        assert!(!can_be_replaced_with(&w, pos, Some(shallow_lava), FluidKind::Water, Dir::East),
            "water cannot replace low lava");
        assert!(can_be_replaced_with(&w, pos, Some(enough_lava), FluidKind::Water, Dir::East),
            "water replaces lava at the Native 4/9 height boundary");
    }


    #[test]
    fn ocean_hole_refills_and_settles() {
        // Mirrors the S2 end-to-end probe: the seeded chunk(0,0) is an ocean, so
        // digging a floor block leaves a hole that the surrounding water fills.
        // Vanilla allows two legal outcomes: poured down from the source above
        // (FALLING, amount 8) or, when 2+ source neighbours sit next to the hole
        // with a solid floor below, a brand-new SOURCE (the infinite-water rule
        // in `getNewLiquid`). Both must then be stable.
        let mut w = BlockWorld::new(42);
        let chunk = w.get_or_generate(0, 0).clone();
        let mut pos = None;
        for y in (MIN_Y..MIN_Y + HEIGHT).rev() {
            for z in 0..16 {
                for x in 0..16 {
                    let id = chunk.block_at(x, y, z);
                    if matches!(id, DIRT | GRASS_BLOCK | SAND)
                        && chunk.block_at(x, y + 1, z) == WATER
                    {
                        pos = Some((x as i32, y, z as i32));
                        break;
                    }
                }
                if pos.is_some() {
                    break;
                }
            }
            if pos.is_some() {
                break;
            }
        }
        let pos = pos.expect("ocean floor block under water");
        w.set_block(pos, AIR);
        run(&mut w, 30);
        let st = w.fluid_state(pos).expect("hole refilled by the water");
        assert_eq!(st.kind, FluidKind::Water);
        assert_eq!(w.block(pos), Some(WATER));
        assert!(st.source || st.falling, "legal fill: new source or falling pour ({st:?})");
        // Stable: 60 more ticks must not drain it again.
        run(&mut w, 60);
        assert_eq!(w.block(pos), Some(WATER), "the refilled hole stays filled");
    }

    #[test]
    fn schedule_dedupes_to_the_earliest_tick() {
        let mut w = flat_world();
        assert!(w.fluid.schedule((1, 1, 1), FluidKind::Water, 5));
        assert!(!w.fluid.schedule((1, 1, 1), FluidKind::Water, 30), "already scheduled");
        assert_eq!(w.fluid.pending(), 1);
        w.fluid.ticks = 5;
        assert_eq!(w.tick_fluids().len(), 0, "no fluid there -> nothing to update");
        assert_eq!(w.fluid.pending(), 0);
    }

    #[test]
    fn fluid_tick_priority_orders_drain_and_persists() {
        use crate::block_ticks::TickPriority;
        let mut rt = FluidRuntime::new();
        rt.ticks = 10;
        // Same trigger tick, different priorities: ExtremelyHigh(-3) drains
        // before Normal(0) before Low(1), matching ScheduledTick.DRAIN_ORDER.
        assert!(rt.schedule_with_priority((1, 1, 1), FluidKind::Water, 5, TickPriority::Low));
        assert!(rt.schedule_with_priority((2, 2, 2), FluidKind::Water, 5, TickPriority::Normal));
        assert!(rt.schedule_with_priority((3, 3, 3), FluidKind::Water, 5, TickPriority::ExtremelyHigh));

        let saved = rt.saved_ticks();
        assert_eq!(saved.len(), 3);
        assert_eq!(
            saved.iter().map(|t| t.pos).collect::<Vec<_>>(),
            vec![(3, 3, 3), (2, 2, 2), (1, 1, 1)],
            "saved ticks drain in (trigger, priority, subTickOrder) order"
        );
        assert_eq!(saved[0].priority, TickPriority::ExtremelyHigh as i8);
        assert_eq!(saved[2].priority, TickPriority::Low as i8);

        // A cold reopen restores the same priority-ordered queue.
        let mut restored = FluidRuntime::new();
        restored.restore_saved(10, &saved);
        let restored_saved = restored.saved_ticks();
        assert_eq!(restored_saved, saved, "priority survives save/reopen");
        assert_eq!(restored.pending(), 3);
    }

    #[test]
    fn fluid_tick_same_priority_fifo_survives_sidecar_and_controls_drain_order() {
        let mut world = flat_world();
        let left = (2, FLOOD_Y, 2);
        let right = (10, FLOOD_Y, 10);
        world.set_block_raw(left, WATER);
        world.set_block_raw(right, WATER);
        world.fluid.clear();
        world.fluid.ticks = 0;
        // Reverse position ordering intentionally: right is enqueued first.
        assert!(world.fluid.schedule(right, FluidKind::Water, 5));
        assert!(world.fluid.schedule(left, FluidKind::Water, 5));

        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_fluid_tick_fifo_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let data = crate::block_ticks_saved_data::ScheduledTicksSavedData {
            game_ticks: 0,
            block_ticks: Vec::new(),
            fluid_ticks: world.fluid.saved_ticks(),
            native_chunk_receipts: Vec::new(),
        };
        let path = crate::block_ticks_saved_data::ScheduledTicksSavedData::sidecar_path(&dir);
        data.save(&path).unwrap();
        let cold = crate::block_ticks_saved_data::ScheduledTicksSavedData::read(&path).unwrap().unwrap();
        assert_eq!(cold.fluid_ticks.iter().map(|tick| tick.pos).collect::<Vec<_>>(), vec![right, left]);
        let mut restored = FluidRuntime::new();
        restored.restore_saved(cold.game_ticks, &cold.fluid_ticks);
        assert_eq!(restored.saved_ticks(), data.fluid_ticks, "cold sidecar preserves FIFO keys");
        world.fluid = restored;
        world.fluid.advance(5);

        let updates = world.tick_fluids();
        let first_right_update = updates.iter().position(|(pos, id)| *id == WATER && pos.0 >= 8)
            .expect("right source tick should produce a flow update");
        let first_left_update = updates.iter().position(|(pos, id)| *id == WATER && pos.0 < 8)
            .expect("left source tick should produce a flow update");
        assert!(first_right_update < first_left_update,
            "same-tick fluid mutations must execute in persisted FIFO order: {updates:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn different_fluid_types_at_one_position_keep_separate_ticks_and_mismatch_is_consumed() {
        let mut world = flat_world();
        let pos = (4, FLOOD_Y, 4);
        world.set_block_raw(pos, WATER);
        world.fluid.clear();
        world.fluid.ticks = 0;
        assert!(world.fluid.schedule_ordered_at(pos, FluidKind::Lava, 0, 0, -2));
        assert!(world.fluid.schedule_ordered_at(pos, FluidKind::Water, 0, 0, -1));
        assert_eq!(world.fluid.pending(), 2);
        assert_eq!(world.fluid.saved_ticks().iter().map(|tick| tick.fluid_id).collect::<Vec<_>>(), vec![4, 2]);

        // The Native lava tick at a water state is consumed without running a
        // lava transition; the water tick still belongs to its own identity.
        world.fluid.clear();
        assert!(world.fluid.schedule_ordered_at(pos, FluidKind::Lava, 0, 0, -1));
        let updates = world.tick_fluids();
        assert!(updates.is_empty());
        assert_eq!(world.fluid.pending(), 0);
    }
}
