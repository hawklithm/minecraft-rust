//! `LevelTicks<BlockPos>` — the generic scheduled-block-tick queue (E95).
//!
//! Vanilla keeps three of these per level (`BlockTicks`, `FluidTicks`, and the
//! per-chunk `LevelChunkTicks`); this module is the block-tick one.
//!
//! Semantics mirrored from `net.minecraft.world.ticks.LevelChunkTicks`:
//! * one entry per `(block type, position)`; duplicate schedules are ignored;
//! * ticks that come due in the same game tick run ordered by
//!   `(priority, subTickOrder)`, where `subTickOrder` is the scheduling order;
//! * at most `MAX_SCHEDULED_PER_TICK` ticks are drained per game tick.
//!
//! Fluids (`fluid_dynamics`) and redstone (`redstone_runtime`) keep their own
//! dedicated queues — their payloads and dedupe rules differ, and both are
//! already covered by the S2/S5 probes. This queue is for block updates
//! (`canSurvive`, neighbour propagation, RandomTick callers).

use std::collections::{BTreeMap, HashMap};

use crate::block_interaction::Pos;

/// `LevelTicks.MAX_SCHEDULED_TICKS_PER_TICK` (vanilla drains at most this many
/// due ticks in one game tick so a runaway loop cannot stall the server).
pub const MAX_SCHEDULED_PER_TICK: usize = 65_536;

/// `net.minecraft.world.ticks.TickPriority` — lower runs first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i8)]
pub enum TickPriority {
    ExtremelyHigh = -3,
    VeryHigh = -2,
    High = -1,
    Normal = 0,
    Low = 1,
    VeryLow = 2,
    ExtremelyLow = 3,
}

impl TickPriority {
    pub fn as_i8(self) -> i8 {
        self as i8
    }
}

/// A deterministic `(trigger_tick, priority, sub_tick_order)` ordered queue with
/// per `(block type, position)` identity, exactly like vanilla's tick container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledBlockTick {
    /// None is reserved for legacy project sidecar records.
    pub block_id: Option<u32>,
    pub pos: Pos,
    pub trigger_tick: u64,
    pub priority: i8,
    pub sub_tick_order: i64,
}

#[derive(Debug, Clone, Default)]
pub struct BlockTicks {
    queue: BTreeMap<(u64, i8, i64, Pos, Option<u32>), ScheduledBlockTick>,
    by_identity: HashMap<(Option<u32>, Pos), (u64, i8, i64, Pos, Option<u32>)>,
    next_order: i64,
    /// Mirrors `ServerLevel`'s `gameTime` for this queue.
    pub ticks: u64,
}

impl BlockTicks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of queued ticks (tests + diagnostics).
    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    pub fn is_scheduled(&self, pos: Pos) -> bool {
        self.by_identity.keys().any(|(_, p)| *p == pos)
    }

    pub fn has_typed_tick(&self, block_id: u32, pos: Pos) -> bool {
        self.by_identity.contains_key(&(Some(block_id), pos))
    }

    /// Trigger tick of the queued tick at `pos`, if any.
    pub fn scheduled_tick(&self, pos: Pos) -> Option<u64> {
        self.by_identity.iter().filter_map(|((_, p), key)| (*p == pos).then_some(key.0)).min()
    }

    /// `LevelTicks.schedule(pos, type, delay, priority)`.
    pub fn schedule(&mut self, pos: Pos, delay: u32, priority: TickPriority) {
        self.schedule_at(pos, self.ticks.saturating_add(delay as u64), priority);
    }

    pub fn schedule_block(&mut self, block_id: u32, pos: Pos, delay: u32, priority: TickPriority) {
        self.schedule_block_at(block_id, pos, self.ticks.saturating_add(delay as u64), priority);
    }

    /// Native dedupe identity is `(block type, position)`; duplicate scheduling is a no-op.
    pub fn schedule_block_at(&mut self, block_id: u32, pos: Pos, trigger_tick: u64, priority: TickPriority) {
        self.insert(ScheduledBlockTick { block_id: Some(block_id), pos, trigger_tick,
            priority: priority.as_i8(), sub_tick_order: 0 }, false);
    }

    /// Insert a restored/imported typed tick retaining its exact Native order.
    /// Returns false when Native `(type, position)` uniqueness rejects it.
    pub fn schedule_block_ordered(&mut self, block_id: u32, pos: Pos, trigger_tick: u64,
        priority: i8, sub_tick_order: i64) -> bool {
        if self.by_identity.contains_key(&(Some(block_id), pos)) { return false; }
        self.insert_exact(ScheduledBlockTick { block_id: Some(block_id), pos, trigger_tick,
            priority, sub_tick_order });
        true
    }

    /// `LevelTicks.schedule` with an absolute trigger tick.
    pub fn schedule_at(&mut self, pos: Pos, trigger_tick: u64, priority: TickPriority) {
        self.insert(ScheduledBlockTick { block_id: None, pos, trigger_tick,
            priority: priority.as_i8(), sub_tick_order: 0 }, false);
    }

    /// Replace the legacy untyped record at `pos`. This is a project-only
    /// compatibility operation, not Native scheduling semantics.
    pub fn reschedule_at(&mut self, pos: Pos, trigger_tick: u64, priority: TickPriority) {
        self.insert(ScheduledBlockTick { block_id: None, pos, trigger_tick,
            priority: priority.as_i8(), sub_tick_order: 0 }, true);
    }

    pub fn reschedule_block_at(&mut self, block_id: u32, pos: Pos, trigger_tick: u64, priority: TickPriority) {
        self.insert(ScheduledBlockTick { block_id: Some(block_id), pos, trigger_tick,
            priority: priority.as_i8(), sub_tick_order: 0 }, true);
    }

    fn insert(&mut self, mut tick: ScheduledBlockTick, replace: bool) {
        let identity = (tick.block_id, tick.pos);
        if let Some(old_key) = self.by_identity.get(&identity).copied() {
            if !replace { return; }
            self.queue.remove(&old_key);
            self.by_identity.remove(&identity);
        }
        tick.sub_tick_order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        self.insert_exact(tick);
    }

    fn insert_exact(&mut self, tick: ScheduledBlockTick) {
        let identity = (tick.block_id, tick.pos);
        let key = (tick.trigger_tick, tick.priority, tick.sub_tick_order, tick.pos, tick.block_id);
        self.queue.insert(key, tick);
        self.by_identity.insert(identity, key);
        self.next_order = self.next_order.max(tick.sub_tick_order.saturating_add(1));
    }

    /// `LevelTicks.collectTicks` — everything due at or before `now`, in
    /// `(trigger, priority, sub_tick_order)` order, capped per tick.
    pub fn collect_due(&mut self, now: u64) -> Vec<Pos> {
        self.collect_due_ticks(now).into_iter().map(|tick| tick.pos).collect()
    }

    pub fn collect_due_ticks(&mut self, now: u64) -> Vec<ScheduledBlockTick> {
        let mut out = Vec::new();
        while out.len() < MAX_SCHEDULED_PER_TICK {
            let Some((&key, &tick)) = self.queue.iter().next() else {
                break;
            };
            if key.0 > now {
                break;
            }
            self.queue.remove(&key);
            self.by_identity.remove(&(tick.block_id, tick.pos));
            out.push(tick);
        }
        out
    }

    /// Advance the queue's clock (called once per game tick, before draining).
    pub fn advance(&mut self, now: u64) {
        self.ticks = now;
    }

    /// Drop everything (dimension unload / world reset).
    pub fn clear(&mut self) {
        self.queue.clear();
        self.by_identity.clear();
    }

    /// Persistent view using absolute trigger ticks and native SavedTick fields.
    pub fn saved_ticks(&self) -> Vec<crate::block_ticks_saved_data::SavedBlockTick> {
        self.queue.values().map(|tick| {
            crate::block_ticks_saved_data::SavedBlockTick {
                block_id: tick.block_id.unwrap_or(0),
                typed: tick.block_id.is_some(),
                pos: tick.pos,
                trigger_tick: tick.trigger_tick,
                priority: tick.priority,
                sub_tick_order: tick.sub_tick_order,
            }
        }).collect()
    }

    /// Restore from persistence, retaining exact saved order and type identity.
    pub fn restore_saved(
        &mut self,
        game_ticks: u64,
        ticks: &[crate::block_ticks_saved_data::SavedBlockTick],
    ) {
        self.clear();
        self.ticks = game_ticks;
        for tick in ticks {
            let block_id = tick.typed.then_some(tick.block_id);
            let identity = (block_id, tick.pos);
            if self.by_identity.contains_key(&identity) { continue; }
            let record = ScheduledBlockTick { block_id, pos: tick.pos,
                trigger_tick: tick.trigger_tick, priority: tick.priority,
                sub_tick_order: tick.sub_tick_order };
            self.insert_exact(record);
        }
        self.next_order = self.queue.values().map(|tick| tick.sub_tick_order)
            .max().unwrap_or(-1).wrapping_add(1).max(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(x: i32) -> Pos {
        (x, 64, 0)
    }

    #[test]
    fn scheduled_tick_runs_after_the_delay() {
        let mut q = BlockTicks::new();
        q.schedule(pos(1), 2, TickPriority::Normal);
        assert_eq!(q.pending(), 1);
        assert!(q.collect_due(0).is_empty());
        assert!(q.collect_due(1).is_empty());
        assert_eq!(q.collect_due(2), vec![pos(1)]);
        assert_eq!(q.pending(), 0);
    }

    #[test]
    fn duplicate_typed_schedule_keeps_original_even_when_candidate_is_earlier() {
        let mut q = BlockTicks::new();
        q.schedule_block_at(42, pos(1), 5, TickPriority::Normal);
        q.schedule_block_at(42, pos(1), 2, TickPriority::High);
        assert_eq!(q.scheduled_tick(pos(1)), Some(5));
        assert_eq!(q.pending(), 1);
        assert!(q.collect_due(4).is_empty());
        assert_eq!(q.collect_due_ticks(5)[0].block_id, Some(42));
    }

    #[test]
    fn different_block_types_at_same_position_are_distinct_and_ordered() {
        let mut q = BlockTicks::new();
        q.schedule_block_at(12, pos(1), 7, TickPriority::Normal);
        q.schedule_block_at(9, pos(1), 7, TickPriority::Normal);
        assert_eq!(q.pending(), 2);
        let due = q.collect_due_ticks(7);
        assert_eq!(due.iter().map(|tick| tick.block_id).collect::<Vec<_>>(), vec![Some(12), Some(9)]);
    }

    #[test]
    fn imported_sub_tick_order_survives_queue_and_restore() {
        let mut q = BlockTicks::new();
        assert!(q.schedule_block_ordered(12, pos(9), 7, 0, 22));
        assert!(q.schedule_block_ordered(9, pos(2), 7, 0, 11));
        let saved = q.saved_ticks();
        assert_eq!(saved.iter().map(|tick| tick.sub_tick_order).collect::<Vec<_>>(), vec![11, 22]);
        let mut restored = BlockTicks::new();
        restored.restore_saved(7, &saved);
        assert_eq!(restored.saved_ticks(), saved);
        assert_eq!(restored.collect_due_ticks(7).iter().map(|tick| tick.pos.0).collect::<Vec<_>>(), vec![2, 9]);
    }

    #[test]
    fn same_tick_drains_by_priority_then_scheduling_order() {
        let mut q = BlockTicks::new();
        q.schedule_at(pos(1), 3, TickPriority::Low);
        q.schedule_at(pos(2), 3, TickPriority::ExtremelyHigh);
        q.schedule_at(pos(3), 3, TickPriority::Low);
        q.schedule_at(pos(4), 3, TickPriority::Normal);
        // ExtremelyHigh(-3) < Normal(0) < Low(1); within Low, FIFO by order.
        assert_eq!(q.collect_due(3), vec![pos(2), pos(4), pos(1), pos(3)]);
    }

    #[test]
    fn due_ticks_are_drained_in_trigger_order_across_ticks() {
        let mut q = BlockTicks::new();
        q.schedule_at(pos(1), 5, TickPriority::Normal);
        q.schedule_at(pos(2), 4, TickPriority::Normal);
        assert_eq!(q.collect_due(4), vec![pos(2)]);
        assert_eq!(q.collect_due(5), vec![pos(1)]);
    }

    #[test]
    fn collect_is_capped_per_tick() {
        let mut q = BlockTicks::new();
        for i in 0..(MAX_SCHEDULED_PER_TICK + 10) {
            q.schedule(pos(i as i32), 0, TickPriority::Normal);
        }
        let first = q.collect_due(0);
        assert_eq!(first.len(), MAX_SCHEDULED_PER_TICK);
        let second = q.collect_due(0);
        assert_eq!(second.len(), 10);
        assert_eq!(q.pending(), 0);
    }

    #[test]
    fn equal_priority_ticks_keep_sub_tick_insertion_order() {
        let mut q = BlockTicks::new();
        // The queue uses increasing subTickOrder for equal due time and priority.
        let first = (3, 64, -2);
        let second = (-1, 64, 5);
        let third = (0, 64, 0);
        q.schedule_at(first, 7, TickPriority::Normal);
        q.schedule_at(second, 7, TickPriority::Normal);
        q.schedule_at(third, 7, TickPriority::Normal);
        let mut seen = q.collect_due(7);
        assert_eq!(seen, vec![first, second, third],
            "equal trigger and priority keep subTickOrder FIFO");
        assert_eq!(q.pending(), 0);

        // A higher-priority tick still wins even if scheduled last.
        q.schedule_at((9, 64, 9), 8, TickPriority::Low);
        q.schedule_at((-9, 64, -9), 8, TickPriority::ExtremelyHigh);
        seen = q.collect_due(8);
        assert_eq!(seen, vec![(-9, 64, -9), (9, 64, 9)]);
    }

    #[test]
    fn advance_moves_the_clock_for_relative_schedules() {
        let mut q = BlockTicks::new();
        q.advance(100);
        q.schedule(pos(1), 3, TickPriority::Normal);
        assert_eq!(q.scheduled_tick(pos(1)), Some(103));
        assert!(q.collect_due(102).is_empty());
        assert_eq!(q.collect_due(103), vec![pos(1)]);
    }
}
