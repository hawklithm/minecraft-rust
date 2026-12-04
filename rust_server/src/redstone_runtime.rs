//! S5 redstone runtime (E59): turns the verified L4 signal rules
//! (`redstone.rs` / `redstone_devices.rs`) into a 20 TPS scheduled-tick
//! simulation wired to the shared `BlockWorld`.
//!
//! ## Evidence (work/FINDINGS_LEDGER.md E59)
//! - `BlockStateProperties.POWER = 0..15` (BlockStateProperties.java:120).
//! - `DefaultRedstoneWireEvaluator` (:18-40): target =
//!   `blockSignal == 15 ? 15 : max(blockSignal, getIncomingWireSignal)`;
//!   POWER changes trigger `level.updateNeighborsAt` for all 6 directions
//!   (`Direction.values()`, NeighborUpdater.UPDATE_ORDER =
//!   WEST,EAST,DOWN,UP,NORTH,SOUTH — NeighborUpdater.java:18).
//! - `RedstoneWireEvaluator.getIncomingWireSignal` (:30-45): 4 horizontal
//!   neighbours + vertical corner samples, `max(0, max - 1)` decay.
//! - `RepeaterBlock.getDelay = DELAY*2` (:42-43), `DELAY = 1..4`
//!   (BlockStateProperties.java:107); `DiodeBlock.tick` (:52-66) and
//!   `checkTickOnNeighbor` (:85-99) schedule a state flip after that delay
//!   with `TickPriority.VERY_HIGH`.
//! - `ComparatorBlock.getDelay = 2` (:40-42) and re-schedules 2 ticks after
//!   `outputValue != oldValue` (:147-149); `calculateOutputSignal` (:62-71).
//! - `PistonStructureResolver.MAX_PUSH_DEPTH = 12` (:14,81-126).
//! - `ServerLevel` block ticks run `blockTicks.tick(tick, 65536, ...)` every
//!   tick (:366); block events are broadcast within 64 blocks (:1190).
//!
//! ## Documented boundaries
//! - Runtime wire POWER is synchronized into Native chunk block states for
//!   world-placed wire. The signal solver is still an approximation and does
//!   not cover every source, conductor, ordering or update path.
//! - Comparator container readback does not materialize pending loot or model
//!   cats blocking chests. No quasi-connectivity, redstone block events (CB 10), or piston
//!   moving-block entities (CB 36): piston movement is an instantaneous
//!   block-id migration with the vanilla 12-block limit.
//! - World placements and loaded chunks register wire, redstone blocks,
//!   levers, buttons, pressure plates, lamps and comparators. Other production devices are not yet registered here.

use std::collections::{BTreeMap, HashMap};

use crate::block_interaction::{BlockWorld, Pos};
use crate::core::Direction;
use crate::redstone::{best_neighbor_signal, calculate_target_strength, incoming_wire_signal, SignalSource};
use crate::redstone_devices::{
    comparator_output, comparator_powered, piston_push_allowed, repeater_signal, repeater_ticks,
    ComparatorMode, PISTON_MAX_PUSH_DEPTH, REPEATER_DELAY_MAX, REPEATER_DELAY_MIN,
};
use crate::worldgen::{is_solid, AIR};

pub const MAX_SIGNAL: i32 = crate::redstone::MAX_SIGNAL;
/// `ServerLevel` processes at most 65536 block ticks per tick (:366).
pub const MAX_BLOCK_TICKS_PER_TICK: usize = 65536;
/// `ClientboundBlockEventPacket` broadcast radius (:1190).
pub const BLOCK_EVENT_BROADCAST_DISTANCE: f64 = 64.0;
/// `NeighborUpdater.UPDATE_ORDER` (:18).
pub const UPDATE_ORDER: [Direction; 6] = [
    Direction::West, Direction::East, Direction::Down,
    Direction::Up, Direction::North, Direction::South,
];
pub const HORIZONTAL: [Direction; 4] = [
    Direction::North, Direction::South, Direction::West, Direction::East,
];

pub fn offset(pos: Pos, d: Direction) -> Pos {
    let v = d.as_vec();
    (pos.0 + v.0, pos.1 + v.1, pos.2 + v.2)
}

fn inventory_analog_output<'a>(slots: impl Iterator<Item = &'a crate::inventory::Stack>) -> i32 {
    let mut total = 0.0f32;
    let mut size = 0usize;
    for stack in slots {
        size += 1;
        if !stack.is_empty() {
            total += stack.count as f32 / stack.max_stack_size().min(99).max(1) as f32;
        }
    }
    if size == 0 { return 0; }
    let fraction = total / size as f32;
    (fraction * 14.0).floor() as i32 + i32::from(fraction > 0.0)
}

/// Analog output is distinct from weak redstone power: a comparator reads the
/// actual live inventory, including per-item stack limits and empty slots.
fn comparator_analog_output(world: &BlockWorld, pos: Pos) -> Option<i32> {
    let id = world.block(pos)?;
    let name = crate::block_interaction::block_registry().name_of(id as usize)?;
    match name {
        "end_portal_frame" => Some(if crate::state_props::state_value(world.state_at(pos), "eye") == Some("true") { 15 } else { 0 }),
        "chest" | "trapped_chest" | "barrel" | "hopper" => {
            if matches!(name, "chest" | "trapped_chest") && world.block(offset(pos, Direction::Up))
                .is_some_and(crate::block_interaction::is_redstone_conductor) { return Some(0); }
            let Some(slots) = world.block_entities.contents(pos) else { return Some(0) };
            // A single chest is the currently supported live menu shape.
            // Paired halves are combined when their stored states match.
            if matches!(name, "chest" | "trapped_chest") {
                let state = world.state_at(pos);
                let kind = crate::state_props::state_value(state, "type");
                let facing = crate::state_props::state_value(state, "facing");
                let connected = match (kind, facing) {
                    (Some("left"), Some("north")) | (Some("right"), Some("south")) => Some(Direction::East),
                    (Some("left"), Some("east")) | (Some("right"), Some("west")) => Some(Direction::South),
                    (Some("left"), Some("south")) | (Some("right"), Some("north")) => Some(Direction::West),
                    (Some("left"), Some("west")) | (Some("right"), Some("east")) => Some(Direction::North),
                    _ => None,
                };
                if let Some(direction) = connected {
                    let other = offset(pos, direction);
                    if world.block(other) == Some(id) {
                        let other_state = world.state_at(other);
                        let expected = if kind == Some("left") { "right" } else { "left" };
                        if crate::state_props::state_value(other_state, "type") == Some(expected)
                            && crate::state_props::state_value(other_state, "facing") == facing {
                            if world.block(offset(other, Direction::Up))
                                .is_some_and(crate::block_interaction::is_redstone_conductor) { return Some(0); }
                            if let Some(other_slots) = world.block_entities.contents(other) {
                                return Some(inventory_analog_output(slots.iter().chain(other_slots.iter())));
                            }
                        }
                    }
                }
            }
            Some(inventory_analog_output(slots.iter()))
        }
        "furnace" | "blast_furnace" | "smoker" => {
            let Some(furnace) = world.furnaces.get(&crate::furnace::FurnaceKey::new(pos)) else { return Some(0) };
            Some(inventory_analog_output([&furnace.input, &furnace.fuel, &furnace.output].into_iter()))
        }
        "brewing_stand" => {
            let Some(brewing) = world.brewing_stands.get(&crate::brewing::BrewingStandKey::new(pos)) else { return Some(0) };
            Some(inventory_analog_output(brewing.slots.iter()))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Wire,
    Source,
    StaticSource,
    Lamp,
    Repeater,
    Comparator,
    Piston,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub kind: DeviceKind,
    /// Source output (0..15) / wire POWER / repeater-comparator output.
    pub power: i32,
    pub facing: Direction,
    /// Repeater DELAY property (1..4).
    pub delay: i32,
    /// Comparator mode.
    pub mode: ComparatorMode,
    /// POWERED state (repeater/comparator), extended state (piston).
    pub powered: bool,
    /// Piston: positions currently pushed (for retraction).
    pub pushed: Vec<Pos>,
    /// A scheduled re-evaluation is already queued.
    pub scheduled: bool,
}

impl Device {
    fn wire() -> Self { Device::new(DeviceKind::Wire) }
    fn new(kind: DeviceKind) -> Self {
        Device {
            kind,
            power: 0,
            facing: Direction::North,
            delay: 1,
            mode: ComparatorMode::Compare,
            powered: false,
            pushed: Vec::new(),
            scheduled: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct RedstoneOutcome {
    /// CB 9 `block_update` for POWER / device-state changes.
    pub block_updates: Vec<(Pos, u32)>,
    /// Diagnostics: `(pos, new power)`.
    pub signal_changes: Vec<(Pos, i32)>,
    /// Diagnostics: `(pos, event name)`.
    pub device_events: Vec<(Pos, &'static str)>,
}

#[derive(Debug, Clone)]
pub struct RedstoneRuntime {
    _seed: u64,
    pub devices: HashMap<Pos, Device>,
    /// `LevelTicks<Block>`: due game tick -> positions to re-evaluate.
    pub scheduled: BTreeMap<u64, Vec<Pos>>,
    pub game_time: u64,
    pub total_signal_changes: u64,
    pub total_device_events: u64,
}

impl Default for RedstoneRuntime {
    fn default() -> Self {
        RedstoneRuntime::new(0)
    }
}

impl RedstoneRuntime {
    pub fn new(seed: u64) -> Self {
        RedstoneRuntime {
            _seed: seed,
            devices: HashMap::new(),
            scheduled: BTreeMap::new(),
            game_time: 0,
            total_signal_changes: 0,
            total_device_events: 0,
        }
    }

    // ---- circuit construction (tests / debug demo) -----------------------

    pub fn place_wire(&mut self, pos: Pos) {
        self.devices.insert(pos, Device::wire());
    }

    pub fn place_source(&mut self, pos: Pos, power: i32) {
        let mut d = Device::new(DeviceKind::Source);
        d.power = power.clamp(0, MAX_SIGNAL);
        self.devices.insert(pos, d);
    }

    pub fn set_static_source(&mut self, pos: Pos, power: i32) {
        if !self.devices.get(&pos).is_some_and(|d| d.kind == DeviceKind::StaticSource) {
            self.devices.insert(pos, Device::new(DeviceKind::StaticSource));
        }
        if let Some(device) = self.devices.get_mut(&pos) { device.power = power.clamp(0, MAX_SIGNAL); }
    }

    pub fn set_lamp(&mut self, pos: Pos, lit: bool) {
        if !self.devices.get(&pos).is_some_and(|d| d.kind == DeviceKind::Lamp) {
            self.devices.insert(pos, Device::new(DeviceKind::Lamp));
        }
        if let Some(device) = self.devices.get_mut(&pos) { device.powered = lit; }
    }

    /// 方块被替换/破坏时移除对应的 daylight_detector Source，
    /// 避免陈旧设备继续参与红线计算。
    pub fn remove_source(&mut self, pos: Pos) {
        if self.devices.get(&pos).map_or(false, |d| d.kind == DeviceKind::Source) {
            self.devices.remove(&pos);
            self.cancel_scheduled(pos);
        }
    }

    pub fn cancel_scheduled(&mut self, pos: Pos) {
        self.scheduled.retain(|_, positions| {
            positions.retain(|p| *p != pos);
            !positions.is_empty()
        });
    }

    pub fn place_repeater(&mut self, pos: Pos, facing: Direction, delay: i32) {
        let mut d = Device::new(DeviceKind::Repeater);
        d.facing = facing;
        d.delay = delay.clamp(REPEATER_DELAY_MIN, REPEATER_DELAY_MAX);
        self.devices.insert(pos, d);
    }

    pub fn place_comparator(&mut self, pos: Pos, facing: Direction, mode: ComparatorMode) {
        let mut d = Device::new(DeviceKind::Comparator);
        d.facing = facing;
        d.mode = mode;
        self.devices.insert(pos, d);
    }

    pub fn place_piston(&mut self, pos: Pos, facing: Direction) {
        let mut d = Device::new(DeviceKind::Piston);
        d.facing = facing;
        self.devices.insert(pos, d);
    }

    /// `Level#scheduleTick(pos, this, delay)`.
    pub fn schedule(&mut self, pos: Pos, delay: u64) {
        if self.devices.get(&pos).is_some_and(|device| device.kind == DeviceKind::Lamp) { return; }
        self.schedule_internal(pos, delay);
    }

    fn schedule_internal(&mut self, pos: Pos, delay: u64) {
        let due = self.game_time + delay.max(1);
        let list = self.scheduled.entry(due).or_default();
        if !list.contains(&pos) {
            list.push(pos);
        }
    }

    pub fn set_source_power(&mut self, pos: Pos, power: i32) {
        if let Some(d) = self.devices.get_mut(&pos) {
            if d.kind == DeviceKind::Source {
                d.power = power.clamp(0, MAX_SIGNAL);
            }
        }
        // A source change wakes the 6 neighbours in vanilla update order.
        for dir in UPDATE_ORDER {
            self.schedule(offset(pos, dir), 1);
        }
    }

    pub fn wire_power(&self, pos: Pos) -> i32 {
        self.devices.get(&pos).filter(|d| d.kind == DeviceKind::Wire)
            .map_or(0, |d| d.power)
    }

    /// `BlockBehaviour.getSignal(state, level, pos, direction)` for a device
    /// in this world model, seen from an adjacent receiver.
    pub fn signal_from(&self, pos: Pos, toward: Direction) -> i32 {
        let Some(d) = self.devices.get(&pos) else { return 0 };
        match d.kind {
            DeviceKind::Source => SignalSource::Daylight { power: d.power }.get_signal(toward),
            DeviceKind::StaticSource => d.power,
            DeviceKind::Wire => SignalSource::Wire {
                power: d.power, north: true, south: true, west: true, east: true,
            }
            .get_signal(toward),
            DeviceKind::Repeater => {
                repeater_signal(if d.powered { MAX_SIGNAL } else { 0 }, d.facing, toward)
            }
            DeviceKind::Comparator => {
                if toward == d.facing && d.powered { d.power.clamp(0, MAX_SIGNAL) } else { 0 }
            }
            DeviceKind::Piston => 0,
            DeviceKind::Lamp => 0,
        }
    }

    /// `DefaultRedstoneWireEvaluator.calculateTargetStrength`'s `blockSignal` =
    /// `SignalGetter.getBestNeighborSignal`: the max over the 6 neighbours of
    /// their weak/strong signal toward us (early-out at 15). Neighbouring
    /// *wires* are deliberately excluded here: wire-to-wire propagation is
    /// `getIncomingWireSignal`'s `-1` decay, not weak powering.
    pub fn block_signal_at(&self, pos: Pos) -> i32 {
        let mut sig = [0i32; 6];
        for (i, dir) in UPDATE_ORDER.iter().enumerate() {
            let n = offset(pos, *dir);
            if self.devices.get(&n).map_or(false, |d| d.kind == DeviceKind::Wire) {
                continue;
            }
            sig[i] = self.signal_from(n, dir.opposite());
        }
        best_neighbor_signal(sig)
    }

    /// `DiodeBlock.getInputSignal` / `PistonBaseBlock.hasNeighborSignal`:
    /// the powered signal at the device, including a wire directly behind it.
    pub fn input_at(&self, pos: Pos, facing: Direction) -> i32 {
        let behind = offset(pos, facing.opposite());
        let direct = self.signal_from(behind, facing);
        direct.max(self.block_signal_at(pos))
    }

    fn comparator_input_at(&self, world: &BlockWorld, pos: Pos, facing: Direction) -> i32 {
        let behind = offset(pos, facing.opposite());
        let direct = self.signal_from(behind, facing);
        if let Some(analog) = comparator_analog_output(world, behind) { return analog; }
        if direct < 15 && world.block(behind).is_some_and(crate::block_interaction::is_redstone_conductor) {
            if let Some(analog) = comparator_analog_output(world, offset(behind, facing.opposite())) {
                return analog;
            }
        }
        direct
    }

    fn receiver_power(&self, world: &BlockWorld, pos: Pos) -> i32 {
        UPDATE_ORDER.into_iter().map(|direction| {
            let source = offset(pos, direction);
            if self.devices.get(&source).is_some_and(|d| d.kind == DeviceKind::Wire) {
                let state = world.state_at(source);
                let connected = |side| crate::state_props::state_value(state, side).is_some_and(|value| value != "none");
                SignalSource::Wire { power: self.wire_power(source), north: connected("north"),
                    south: connected("south"), west: connected("west"), east: connected("east") }
                    .get_signal(direction.opposite())
            } else { self.signal_from(source, direction.opposite()) }
        }).max().unwrap_or(0)
    }

    /// `RedstoneWireEvaluator.getIncomingWireSignal` with vertical corner
    /// sampling (neighbour not a conductor -> sample the wire one below).
    pub fn incoming_at(&self, world: &BlockWorld, pos: Pos) -> i32 {
        let mut neighbour_wire = [0i32; 4];
        let mut is_conductor = [false; 4];
        let blocked_above = world.block(offset(pos, Direction::Up))
            .is_some_and(crate::block_interaction::is_redstone_conductor);
        let above_conductor = [blocked_above; 4];
        let mut above_wire = [0i32; 4];
        let mut below_wire = [0i32; 4];
        for (i, dir) in HORIZONTAL.iter().enumerate() {
            let n = offset(pos, *dir);
            neighbour_wire[i] = self.wire_power(n);
            is_conductor[i] = world.block(n).is_some_and(crate::block_interaction::is_redstone_conductor);
            above_wire[i] = self.wire_power(offset(n, Direction::Up));
            below_wire[i] = self.wire_power(offset(n, Direction::Down));
        }
        incoming_wire_signal(neighbour_wire, is_conductor, above_conductor, above_wire, below_wire)
    }

    /// One server tick: settle the modeled wire network, execute due device
    /// ticks against that state, then schedule or apply device transitions.
    pub fn tick(&mut self, world: &mut BlockWorld) -> RedstoneOutcome {
        let mut outcome = RedstoneOutcome::default();
        self.game_time += 1;
        let now = self.game_time;

        // ---- DaylightDetectorBlockEntity#tick ------------------------------
        // 原生每 20 tick 刷新一次探测器信号（`DaylightDetectorBlock.java:100-104`），
        // 按 `updateSignalStrength`（`:47-61`）：非反转时
        // `round(effectiveSky * cos(sunAngle adjusted))`，反转时为 `15 - sky`。
        // 之前 `DeviceKind::Source` 只用于调试，时钟不会改变探测器电力。
        if self.game_time % 20 == 0 {
            let clock = &world.clock;
            let sky = clock.effective_sky_light().clamp(0, 15);
            let angle = clock.sun_angle_degrees() * std::f32::consts::PI / 180.0;
            // Source 设备由 set_block / set_block_with_props 在放置
            // daylight_detector 时注册、被替换时移除（见 BlockWorld）。
            let detectors: Vec<Pos> = self.devices.iter()
                .filter(|(_, d)| d.kind == DeviceKind::Source)
                .map(|(pos, _)| *pos)
                .collect();
            for pos in detectors {
                let inverted = crate::state_props::state_value(world.state_at(pos), "inverted")
                    == Some("true");
                let target = if inverted {
                    15 - sky
                } else if sky > 0 {
                    let offset = if angle < std::f32::consts::PI {
                        0.0
                    } else {
                        std::f32::consts::TAU
                    };
                    (sky as f32 * (angle + (offset - angle) * 0.2).cos()).round() as i32
                } else {
                    0
                };
                let target = target.clamp(0, 15);
                let d = self.devices.get_mut(&pos).unwrap();
                if d.power != target {
                    d.power = target;
                    outcome.device_events.push((pos, "daylight_detector_refresh"));
                    self.record_change(pos, &mut outcome, world);
                    for dir in UPDATE_ORDER {
                        self.schedule(offset(pos, dir), 1);
                    }
                }
            }
        }

        // ---- Wire relaxation ----------------------------------------------
        // A signal can travel at most 15 blocks, so 16 passes reach a fixed
        // point even for a long chain (each pass propagates one hop).
        for _ in 0..=MAX_SIGNAL {
            let mut changed = false;
            let mut wires: Vec<Pos> = self
                .devices
                .iter()
                .filter(|(_, d)| d.kind == DeviceKind::Wire)
                .map(|(p, _)| *p)
                .collect();
            wires.sort_unstable();
            for pos in wires {
                let block_signal = self.block_signal_at(pos);
                let incoming = self.incoming_at(world, pos);
                let target = calculate_target_strength(block_signal, incoming);
                let old = self.wire_power(pos);
                if old != target {
                    if let Some(d) = self.devices.get_mut(&pos) {
                        d.power = target;
                    }
                    outcome.signal_changes.push((pos, target));
                    self.total_signal_changes += 1;
                    self.record_change(pos, &mut outcome, world);
                    // DefaultRedstoneWireEvaluator: update the 6 neighbours.
                    for dir in UPDATE_ORDER {
                        let n = offset(pos, dir);
                        if self.devices.contains_key(&n) {
                            self.schedule(n, 1);
                        }
                    }
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        // ---- LevelTicks<Block> --------------------------------------------
        let due: Vec<Pos> = self.scheduled.remove(&now).unwrap_or_default();
        for pos in due.into_iter().take(MAX_BLOCK_TICKS_PER_TICK) {
            let Some(mut d) = self.devices.get(&pos).cloned() else { continue };
            d.scheduled = false;
            // Source devices (daylight detectors) are refreshed above; the
            // generic scheduled-tick path has no state transition for them and
            // must not overwrite the power computed there.
            if matches!(d.kind, DeviceKind::Source | DeviceKind::StaticSource) {
                continue;
            }
            match d.kind {
                DeviceKind::Repeater => {
                    let input = self.input_at(pos, d.facing);
                    let should = input > 0;
                    if d.powered != should {
                        d.powered = should;
                        d.power = if should { MAX_SIGNAL } else { 0 };
                        outcome.device_events.push((pos, "repeater_flip"));
                        self.record_change(pos, &mut outcome, world);
                        for dir in UPDATE_ORDER {
                            self.schedule(offset(pos, dir), 1);
                        }
                    }
                }
                DeviceKind::Comparator => {
                    let input = self.comparator_input_at(world, pos, d.facing);
                    let side = self.side_input(pos, d.facing);
                    let output = comparator_output(input, side, d.mode);
                    let powered = comparator_powered(input, side, d.mode);
                    if d.power != output || d.powered != powered {
                        d.power = output;
                        d.powered = powered;
                        outcome.device_events.push((pos, "comparator_refresh"));
                        self.record_change(pos, &mut outcome, world);
                        for dir in UPDATE_ORDER {
                            self.schedule(offset(pos, dir), 1);
                        }
                    }
                }
                DeviceKind::Piston => {
                    let input = self.input_at(pos, d.facing);
                    if input > 0 && !d.powered {
                        d.powered = true;
                        if self.push_piston(world, pos, d.facing, &mut d.pushed, &mut outcome) {
                            outcome.device_events.push((pos, "piston_extend"));
                        }
                    } else if input == 0 && d.powered {
                        d.powered = false;
                        self.retract_piston(world, d.facing, &d.pushed, &mut outcome);
                        d.pushed.clear();
                        outcome.device_events.push((pos, "piston_retract"));
                    }
                }
                DeviceKind::Lamp => {
                    if d.powered && self.receiver_power(world, pos) == 0 {
                        d.powered = false;
                        outcome.device_events.push((pos, "lamp_off"));
                        self.record_change(pos, &mut outcome, world);
                    }
                }
                _ => {}
            }
            self.devices.insert(pos, d);
        }

        // ---- Device transitions -------------------------------------------
        let mut lamps: Vec<_> = self.devices.iter().filter(|(_, d)| d.kind == DeviceKind::Lamp)
            .map(|(pos, _)| *pos).collect();
        lamps.sort_unstable();
        for pos in lamps {
            let powered = self.receiver_power(world, pos) > 0;
            let lamp = &self.devices[&pos];
            if powered && !lamp.powered {
                self.devices.get_mut(&pos).unwrap().powered = true;
                outcome.device_events.push((pos, "lamp_on"));
                self.record_change(pos, &mut outcome, world);
            } else if !powered && lamp.powered && !lamp.scheduled {
                self.schedule_internal(pos, 4);
                self.devices.get_mut(&pos).unwrap().scheduled = true;
            }
        }
        let mut transitions: Vec<(Pos, u64, &'static str)> = Vec::new();
        for (pos, d) in &self.devices {
            match d.kind {
                DeviceKind::Repeater => {
                    let input = self.input_at(*pos, d.facing);
                    if (input > 0) != d.powered && !d.scheduled {
                        transitions.push((*pos, repeater_ticks(d.delay) as u64, "repeater"));
                    }
                }
                DeviceKind::Comparator => {
                    let input = self.comparator_input_at(world, *pos, d.facing);
                    let side = self.side_input(*pos, d.facing);
                    let output = comparator_output(input, side, d.mode);
                    let powered = comparator_powered(input, side, d.mode);
                    if (output != d.power || powered != d.powered) && !d.scheduled {
                        transitions.push((*pos, 2, "comparator"));
                    }
                }
                DeviceKind::Piston => {
                    let input = self.input_at(*pos, d.facing);
                    if (input > 0) != d.powered && !d.scheduled {
                        transitions.push((*pos, 1, "piston"));
                    }
                }
                _ => {}
            }
        }
        transitions.sort_unstable();
        for (pos, delay, _) in transitions {
            self.schedule(pos, delay);
            if let Some(d) = self.devices.get_mut(&pos) {
                d.scheduled = true;
            }
        }

        self.total_device_events += outcome.device_events.len() as u64;
        outcome
    }

    fn record_change(&self, pos: Pos, outcome: &mut RedstoneOutcome, world: &BlockWorld) {
        // A POWER-only change still needs a client notification (S2 lesson).
        let id = world.block(pos).unwrap_or(0);
        outcome.block_updates.push((pos, id));
    }

    fn side_input(&self, pos: Pos, facing: Direction) -> i32 {
        let sides = match facing {
            Direction::North | Direction::South => [Direction::West, Direction::East],
            _ => [Direction::North, Direction::South],
        };
        sides.iter().map(|d| self.signal_from(offset(pos, *d), d.opposite())).max().unwrap_or(0)
    }

    /// `PistonStructureResolver`: collect the chain, abort when the head plus
    /// the pushed blocks exceed 12, then migrate block ids in far-to-near
    /// order. `AIR` fills the vacated cells.
    fn push_piston(
        &self,
        world: &mut BlockWorld,
        pos: Pos,
        facing: Direction,
        pushed: &mut Vec<Pos>,
        outcome: &mut RedstoneOutcome,
    ) -> bool {
        let mut chain = Vec::new();
        let mut p = offset(pos, facing);
        for _ in 0..PISTON_MAX_PUSH_DEPTH {
            match world.block(p) {
                Some(b) if is_solid(b) => {
                    chain.push(p);
                    p = offset(p, facing);
                }
                _ => break,
            }
        }
        if chain.is_empty() || !piston_push_allowed(chain.len() as i32) {
            return false;
        }
        for b in chain.iter().rev() {
            let id = world.block(*b).unwrap_or(AIR);
            let dst = offset(*b, facing);
            world.set_block_raw(dst, id);
            world.set_block_raw(*b, AIR);
            outcome.block_updates.push((dst, id));
            outcome.block_updates.push((*b, AIR));
            pushed.push(*b);
        }
        true
    }

    fn retract_piston(
        &self,
        world: &mut BlockWorld,
        facing: Direction,
        pushed: &[Pos],
        outcome: &mut RedstoneOutcome,
    ) {
        // Move the blocks back one cell in near-to-far order.
        for b in pushed {
            let src = offset(*b, facing);
            let id = world.block(src).unwrap_or(AIR);
            world.set_block_raw(*b, id);
            world.set_block_raw(src, AIR);
            outcome.block_updates.push((*b, id));
            outcome.block_updates.push((src, AIR));
        }
    }

    /// The optional end-to-end demo circuit (`MC_DEBUG_SIM=1`), placed in
    /// chunk (2,2) so the pinned chunk(0,0) SHA-256 is untouched.
    pub fn install_debug_circuit(&mut self, world: &mut BlockWorld) {
        let y = 64;
        let z = 32;
        let reg = crate::block_interaction::block_registry();
        let wire_id = reg.id_of("redstone_wire").unwrap_or(0) as u32;
        let repeater_id = reg.id_of("repeater").unwrap_or(0) as u32;
        let piston_id = reg.id_of("piston").unwrap_or(0) as u32;
        let lever_id = reg.id_of("lever").unwrap_or(0) as u32;
        // Clear a workspace (air) and place the source + wire chain + devices.
        for x in 32..=44 {
            world.set_block_raw((x, y, z), wire_id);
            self.place_wire((x, y, z));
        }
        world.set_block_raw((32, y, z), lever_id);
        self.place_source((32, y, z), 15);
        world.set_block_raw((40, y, z), repeater_id);
        self.place_repeater((40, y, z), Direction::East, 1);
        world.set_block_raw((44, y, z), piston_id);
        self.place_piston((44, y, z), Direction::East);
        for x in 45..=48 {
            world.set_block_raw((x, y, z), AIR);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::STONE;

    fn sim() -> (BlockWorld, RedstoneRuntime) {
        (BlockWorld::new(42), RedstoneRuntime::new(1))
    }

    #[test]
    fn vanilla_constants() {
        assert_eq!(MAX_SIGNAL, 15);
        assert_eq!(UPDATE_ORDER.len(), 6);
        assert_eq!(MAX_BLOCK_TICKS_PER_TICK, 65536);
        assert_eq!(BLOCK_EVENT_BROADCAST_DISTANCE, 64.0);
        assert_eq!(PISTON_MAX_PUSH_DEPTH, 12);
        assert_eq!(repeater_ticks(4), 8);
    }

    #[test]
    fn wire_chain_decays_one_per_hop() {
        let (mut w, mut rt) = sim();
        let y = 64;
        let z = 0;
        rt.place_source((0, y, z), 15);
        for x in 1..=5 {
            rt.place_wire((x, y, z));
        }
        let out = rt.tick(&mut w);
        assert!(!out.signal_changes.is_empty());
        assert_eq!(rt.wire_power((1, y, z)), 15);
        assert_eq!(rt.wire_power((2, y, z)), 14);
        assert_eq!(rt.wire_power((3, y, z)), 13);
        assert_eq!(rt.wire_power((4, y, z)), 12);
        assert_eq!(rt.wire_power((5, y, z)), 11);
    }

    #[test]
    fn power_only_change_still_notifies_clients() {
        let (mut w, mut rt) = sim();
        rt.place_source((0, 64, 0), 0);
        rt.place_wire((1, 64, 0));
        rt.tick(&mut w);
        rt.set_source_power((0, 64, 0), 15);
        let out = rt.tick(&mut w);
        assert!(out.block_updates.iter().any(|(p, _)| *p == (1, 64, 0)));
        assert_eq!(rt.wire_power((1, 64, 0)), 15);
        rt.set_source_power((0, 64, 0), 0);
        let out = rt.tick(&mut w);
        assert_eq!(rt.wire_power((1, 64, 0)), 0);
        assert!(!out.signal_changes.is_empty());
    }

    #[test]
    fn placing_a_daylight_detector_registers_a_live_source() {
        let (mut w, _rt) = sim();
        w.get_or_generate(1, 1);
        let pos = (20, 64, 20);
        let detector = crate::worldgen::block_id("daylight_detector").unwrap();
        assert!(!w.redstone.devices.contains_key(&pos));
        assert!(w.set_block_with_props(pos, detector, &[("power", "0"), ("inverted", "false")]));
        // set_block_raw registers the device in the world's own runtime.
        assert!(w.redstone.devices.get(&pos).map_or(false, |d| d.kind == DeviceKind::Source));
        w.clock.set_total_ticks(6_000);
        for _ in 0..20 { w.tick_redstone(); }
        assert_eq!(w.redstone.devices[&pos].power, 15, "placed detector reads noon power");

        // Replacing the block unregisters the source.
        w.set_block_raw(pos, crate::worldgen::STONE);
        assert!(!w.redstone.devices.contains_key(&pos));
    }

    #[test]
    fn daylight_detector_power_follows_the_clock() {
        let (mut w, mut rt) = sim();
        let pos = (32, 64, 32);
        let detector = crate::worldgen::block_id("daylight_detector").unwrap();
        let inverted = crate::state_props::state_id(
            detector, &[("power", "0"), ("inverted", "true")],
        ).unwrap();
        w.set_block_raw(pos, detector);
        w.states.insert(pos, inverted);
        rt.place_source(pos, 0);

        // Inverted detector: power = 15 - effective sky (no sun-angle factor).
        // Noon -> 15 - 15 = 0; midnight -> 15 - 4 = 11.
        w.clock.set_total_ticks(6_000);
        for _ in 0..20 { rt.tick(&mut w); }
        assert_eq!(rt.devices[&pos].power, 0, "inverted noon is off");

        w.clock.set_total_ticks(18_000);
        for _ in 0..20 { rt.tick(&mut w); }
        assert_eq!(rt.devices[&pos].power, 11, "inverted detector uses 15 - effectiveSky");

        // A non-inverted detector at noon uses cos(0)=1 -> 15; at midnight
        // cos(180)=-1 -> negative, clamped to 0.
        let normal = crate::state_props::state_id(detector, &[("power", "0"), ("inverted", "false")]).unwrap();
        w.states.insert(pos, normal);
        rt.devices.get_mut(&pos).unwrap().power = 0;
        w.clock.set_total_ticks(6_000);
        for _ in 0..20 { rt.tick(&mut w); }
        assert_eq!(rt.devices[&pos].power, 15, "normal noon detector is fully powered");
        w.clock.set_total_ticks(18_000);
        for _ in 0..20 { rt.tick(&mut w); }
        assert_eq!(rt.devices[&pos].power, 0, "normal midnight detector is off");
    }

    #[test]
    fn repeater_delays_by_two_ticks_per_setting() {
        for (delay, expected) in [(1, 2u64), (2, 4), (3, 6), (4, 8)] {
            let (mut w, mut rt) = sim();
            rt.place_source((0, 64, 0), 15);
            rt.place_repeater((1, 64, 0), Direction::East, delay);
            let first = rt.tick(&mut w);
            assert!(first.device_events.is_empty());
            let due = rt.game_time + expected;
            assert!(rt.scheduled.contains_key(&due), "repeater delay {delay}");
            for _ in 0..expected {
                rt.tick(&mut w);
            }
            assert!(rt.devices[&(1, 64, 0)].powered, "repeater delay {delay}");
            assert_eq!(rt.signal_from((1, 64, 0), Direction::East), 15);
        }
    }

    #[test]
    fn comparator_reads_live_container_inventory_and_through_solid_block() {
        let mut world = BlockWorld::new(42);
        let pos = (8,200,8);
        let comparator = (9,200,8);
        let chest = crate::worldgen::block_id("chest").unwrap();
        world.set_block(pos, chest);
        world.set_block_with_props(comparator, crate::worldgen::block_id("comparator").unwrap(),
            &[("facing","west"),("mode","compare"),("powered","false")]);
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let half = vec![crate::inventory::Stack::of(stone, 32); 27];
        assert!(world.block_entities.set_slots(pos, &half));
        for _ in 0..4 { world.tick_redstone(); }
        assert_eq!(world.redstone.devices[&comparator].power, 8);
        let full = vec![crate::inventory::Stack::of(stone, 64); 27];
        assert!(world.block_entities.set_slots(pos, &full));
        for _ in 0..4 { world.tick_redstone(); }
        assert_eq!(world.redstone.devices[&comparator].power, 15);
        let empty = vec![crate::inventory::Stack::EMPTY; 27];
        assert!(world.block_entities.set_slots(pos, &empty));
        for _ in 0..4 { world.tick_redstone(); }
        assert_eq!(world.redstone.devices[&comparator].power, 0);
        world.set_block(pos, crate::worldgen::STONE);
        let distant = (7,200,8);
        world.set_block(distant, chest);
        assert!(world.block_entities.set_slots(distant, &full));
        for _ in 0..4 { world.tick_redstone(); }
        assert_eq!(world.redstone.devices[&comparator].power, 15);
    }

    #[test]
    fn analog_output_uses_furnace_brewing_hopper_and_paired_chest_slots() {
        let mut world = BlockWorld::new(42);
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let stack = crate::inventory::Stack::of(stone, 64);
        let pos = (8,200,8);
        world.set_block(pos, crate::worldgen::block_id("hopper").unwrap());
        world.block_entities.set_slots(pos, &vec![stack.clone(); 5]);
        assert_eq!(comparator_analog_output(&world, pos), Some(15));
        world.set_block(pos, crate::worldgen::block_id("furnace").unwrap());
        let mut furnace = crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);
        furnace.input = stack.clone();
        world.furnaces.insert(crate::furnace::FurnaceKey::new(pos), furnace);
        assert_eq!(comparator_analog_output(&world, pos), Some(5));
        world.set_block(pos, crate::worldgen::block_id("brewing_stand").unwrap());
        let mut brewing = crate::brewing::BrewingStandRuntime::new();
        brewing.set_slot(crate::brewing::SLOT_INGREDIENT, stack.clone());
        world.brewing_stands.insert(crate::brewing::BrewingStandKey::new(pos), brewing);
        assert_eq!(comparator_analog_output(&world, pos), Some(3));
        let chest = crate::worldgen::block_id("chest").unwrap();
        let chest_pos = (12,200,8);
        let neighbor = (13,200,8);
        world.set_block_with_props(chest_pos, chest, &[("type","left"),("facing","north")]);
        world.set_block_with_props(neighbor, chest, &[("type","right"),("facing","north")]);
        world.block_entities.set_slots(chest_pos, &vec![stack; 27]);
        assert_eq!(comparator_analog_output(&world, chest_pos), Some(8));
        assert_eq!(comparator_analog_output(&world, neighbor), Some(8));
        world.set_block((13,201,8), crate::worldgen::STONE);
        assert_eq!(comparator_analog_output(&world, chest_pos), Some(0));
    }

    #[test]
    fn placed_comparator_reads_end_frame_after_player_inserts_eye() {
        let mut world = BlockWorld::new(42);
        let frame_pos = (8,100,8);
        let comparator_pos = (9,100,8);
        let frame = crate::worldgen::block_id("end_portal_frame").unwrap();
        let comparator = crate::worldgen::block_id("comparator").unwrap();
        assert!(world.set_block_with_props(frame_pos, frame, &[("eye","false"),("facing","north")]));
        let key = 81;
        world.set_player_pos(key, (8.5,100.0,7.0));
        world.set_player_rot(key, 270.0, 0.0);
        world.join_vitals(key);
        let item = crate::items::item_registry().id_of("comparator").unwrap() as u32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(item, 1));
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(key);
        interaction.handle_use_item_on(&mut world, crate::block_interaction::BlockHit {
            hand: 0, pos: frame_pos, direction: crate::block_interaction::DIR_EAST,
            click: (1.0,0.5,0.5), inside: false, world_border_hit: false, sequence: 0,
        });
        assert_eq!(world.block(comparator_pos), Some(comparator));
        assert_eq!(crate::state_props::state_value(world.state_at(comparator_pos), "facing"), Some("west"));
        for _ in 0..4 { world.tick_redstone(); }
        assert_eq!(world.redstone.devices[&comparator_pos].power, 0);
        let eye = crate::items::item_registry().id_of("ender_eye").unwrap() as u32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(eye, 1));
        interaction.handle_use_item_on(&mut world, crate::block_interaction::BlockHit {
            hand: 0, pos: frame_pos, direction: 1, click: (0.5,1.0,0.5),
            inside: false, world_border_hit: false, sequence: 1,
        });
        for _ in 0..4 { world.tick_redstone(); }
        assert_eq!(world.redstone.devices[&comparator_pos].power, 15);
        assert_eq!(world.redstone.signal_from(comparator_pos, Direction::East), 15);
        assert_eq!(crate::state_props::state_value(world.state_at(comparator_pos), "powered"), Some("true"));
        interaction.handle_use_item_on(&mut world, crate::block_interaction::BlockHit {
            hand: 0, pos: comparator_pos, direction: 1, click: (0.5,1.0,0.5),
            inside: false, world_border_hit: false, sequence: 2,
        });
        assert_eq!(crate::state_props::state_value(world.state_at(comparator_pos), "mode"), Some("subtract"));
        assert!(world.set_block_with_props(frame_pos, frame, &[("eye","false"),("facing","north")]));
        for _ in 0..4 { world.tick_redstone(); }
        assert_eq!(world.redstone.devices[&comparator_pos].power, 0);
        assert_eq!(crate::state_props::state_value(world.state_at(comparator_pos), "powered"), Some("false"));
        world.set_block(comparator_pos, crate::worldgen::AIR);
        assert!(!world.redstone.devices.contains_key(&comparator_pos));
    }

    #[test]
    fn comparator_is_restored_and_rechecks_frame_after_cold_reopen() {
        let root = std::env::temp_dir().join(format!("re_minecraft_comparator_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let frame = crate::worldgen::block_id("end_portal_frame").unwrap();
        let comparator = crate::worldgen::block_id("comparator").unwrap();
        let mut world = BlockWorld::with_storage(42, &root);
        world.set_block_with_props((8,100,8), frame, &[("eye","true"),("facing","north")]);
        world.set_block_with_props((9,100,8), comparator, &[("facing","west"),("mode","compare"),("powered","false")]);
        for _ in 0..4 { world.tick_redstone(); }
        world.save_world().unwrap();
        drop(world);
        let mut cold = BlockWorld::with_storage(42, &root);
        cold.get_or_generate(0,0);
        for _ in 0..4 { cold.tick_redstone(); }
        assert_eq!(cold.redstone.devices[&(9,100,8)].power, 15);
        assert_eq!(crate::state_props::state_value(cold.state_at((9,100,8)), "powered"), Some("true"));
        drop(cold);
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = std::fs::canonicalize(&root).unwrap();
        assert_ne!(resolved, temp); assert!(resolved.starts_with(temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn comparator_subtracts_after_two_ticks() {
        let (mut w, mut rt) = sim();
        // Input 10 from behind (west), side input 4 from the north.
        rt.place_source((0, 64, 0), 10);
        rt.place_source((1, 64, -1), 4);
        rt.place_comparator((1, 64, 0), Direction::East, ComparatorMode::Subtract);
        rt.tick(&mut w);
        assert_eq!(rt.scheduled.get(&(rt.game_time + 2)).map(|v| v.contains(&(1, 64, 0))), Some(true));
        rt.tick(&mut w);
        rt.tick(&mut w);
        assert_eq!(rt.devices[&(1, 64, 0)].power, 6);
        assert!(rt.devices[&(1, 64, 0)].powered);
    }

    #[test]
    fn piston_push_limit_is_twelve() {
        let (mut w, mut rt) = sim();
        rt.place_source((0, 64, 0), 15);
        rt.place_piston((1, 64, 0), Direction::East);
        for x in 2..=13 {
            w.set_block_raw((x, 64, 0), STONE);
        }
        // 12 solid blocks: allowed (head + 11), 12 chain = head + 12 -> abort.
        let mut pushed = Vec::new();
        let mut out = RedstoneOutcome::default();
        assert!(!rt.push_piston(&mut w, (1, 64, 0), Direction::East, &mut pushed, &mut out));
        assert!(pushed.is_empty());
        for x in 3..=13 {
            w.set_block_raw((x, 64, 0), AIR);
        }
        let mut out2 = RedstoneOutcome::default();
        assert!(rt.push_piston(&mut w, (1, 64, 0), Direction::East, &mut pushed, &mut out2));
        assert_eq!(pushed.len(), 1);
        assert_eq!(w.block((3, 64, 0)), Some(STONE));
        assert_eq!(w.block((2, 64, 0)), Some(AIR));
        rt.retract_piston(&mut w, Direction::East, &pushed, &mut out2);
        assert_eq!(w.block((2, 64, 0)), Some(STONE));
    }

    #[test]
    fn neighbor_update_order_and_source_get_signal() {
        assert_eq!(UPDATE_ORDER[0], Direction::West);
        assert_eq!(UPDATE_ORDER[5], Direction::South);
        let (mut w, mut rt) = sim();
        rt.place_source((0, 64, 0), 15);
        assert_eq!(rt.signal_from((0, 64, 0), Direction::Down), 15);
        assert_eq!(rt.signal_from((0, 64, 0), Direction::Up), 15);
        let _ = rt.tick(&mut w);
    }

    #[test]
    fn scheduled_ticks_are_bounded_and_deterministic() {
        let (mut w, mut rt) = sim();
        rt.place_source((0, 64, 0), 15);
        for x in 1..=4 {
            rt.place_wire((x, 64, 0));
        }
        for _ in 0..30 {
            let out = rt.tick(&mut w);
            assert!(out.block_updates.len() <= 256);
        }
        assert!(rt.total_signal_changes >= 4);
        assert_eq!(rt.game_time, 30);
    }

    #[test]
    fn debug_circuit_builds_outside_the_pinned_chunk() {
        let (mut w, mut rt) = sim();
        rt.install_debug_circuit(&mut w);
        assert!(rt.devices.keys().all(|p| p.0 >> 4 != 0 || p.2 >> 4 != 0));
        assert!(rt.devices.contains_key(&(32, 64, 32)));
        assert_eq!(w.block((33, 64, 32)), Some(crate::block_interaction::block_registry().id_of("redstone_wire").unwrap() as u32));
    }
}
