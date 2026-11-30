//! `LevelTicks<BlockPos>` — the generic scheduled-block-tick queue (E95).
//!
//! Vanilla keeps three of these per level (`BlockTicks`, `FluidTicks`, and the
//! per-chunk `LevelChunkTicks`); this module is the block-tick one.
//!
//! Semantics mirrored from `net.minecraft.world.ticks.LevelTicks`:
//! * one entry per position — a later schedule never delays an earlier one
//!   ("if there is already a tick with an earlier trigger tick, keep it");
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
/// per-position dedupe, exactly like vanilla's `LevelTicks`.
#[derive(Debug, Clone, Default)]
pub struct BlockTicks {
    queue: BTreeMap<(u64, i8, i64, Pos), Pos>,
    by_pos: HashMap<Pos, (u64, i8, i64, Pos)>,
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
        self.by_pos.contains_key(&pos)
    }

    /// Trigger tick of the queued tick at `pos`, if any.
    pub fn scheduled_tick(&self, pos: Pos) -> Option<u64> {
        self.by_pos.get(&pos).map(|key| key.0)
    }

    /// `LevelTicks.schedule(pos, type, delay, priority)`.
    pub fn schedule(&mut self, pos: Pos, delay: u32, priority: TickPriority) {
        self.schedule_at(pos, self.ticks.saturating_add(delay as u64), priority);
    }

    /// `LevelTicks.schedule` with an absolute trigger tick.
    pub fn schedule_at(&mut self, pos: Pos, trigger_tick: u64, priority: TickPriority) {
        if let Some(&(queued_trigger, _, _, _)) = self.by_pos.get(&pos) {
            // Vanilla keeps the earliest trigger: a later schedule is a no-op.
            if queued_trigger <= trigger_tick {
                return;
            }
            self.remove(pos);
        }
        let order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        // ScheduledTick.DRAIN_ORDER is (triggerTick, priority, subTickOrder);
        // the position breaks exact ties in our simplified single-type queue so
        // two ticks scheduled through independent APIs still have a total order.
        let key = (trigger_tick, priority.as_i8(), order, pos);
        self.queue.insert(key, pos);
        self.by_pos.insert(pos, key);
    }

    /// Replace any queued tick at `pos` with this absolute trigger, even if
    /// the queued one is earlier (used when a block's own tick cadence must
    /// supersede the generic 1-tick canSurvive probe, e.g. fire).
    pub fn reschedule_at(&mut self, pos: Pos, trigger_tick: u64, priority: TickPriority) {
        self.remove(pos);
        let order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        let key = (trigger_tick, priority.as_i8(), order, pos);
        self.queue.insert(key, pos);
        self.by_pos.insert(pos, key);
    }

    fn remove(&mut self, pos: Pos) {
        if let Some(key) = self.by_pos.remove(&pos) {
            self.queue.remove(&key);
        }
    }

    /// `LevelTicks.collectTicks` — everything due at or before `now`, in
    /// `(trigger, priority, sub_tick_order)` order, capped per tick.
    pub fn collect_due(&mut self, now: u64) -> Vec<Pos> {
        let mut out = Vec::new();
        while out.len() < MAX_SCHEDULED_PER_TICK {
            let Some((&key, &pos)) = self.queue.iter().next() else {
                break;
            };
            if key.0 > now {
                break;
            }
            self.queue.remove(&key);
            self.by_pos.remove(&pos);
            out.push(pos);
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
        self.by_pos.clear();
    }

    /// Persistent view using absolute trigger ticks and native SavedTick fields.
    pub fn saved_ticks(&self) -> Vec<crate::block_ticks_saved_data::SavedBlockTick> {
        self.queue.iter().map(|(&(trigger, priority, order, pos), _)| {
            crate::block_ticks_saved_data::SavedBlockTick {
                block_id: 0,
                pos,
                trigger_tick: trigger,
                priority,
                sub_tick_order: order,
            }
        }).collect()
    }

    /// Restore from persistence. Sub-tick order is rebuilt from the saved list
    /// order so equal-due ticks keep their saved drain order.
    pub fn restore_saved(
        &mut self,
        game_ticks: u64,
        ticks: &[crate::block_ticks_saved_data::SavedBlockTick],
    ) {
        self.clear();
        self.ticks = game_ticks;
        let mut next_order = 0i64;
        for tick in ticks {
            let key = (tick.trigger_tick, tick.priority, next_order, tick.pos);
            self.queue.insert(key, tick.pos);
            self.by_pos.insert(tick.pos, key);
            next_order = next_order.wrapping_add(1);
        }
        self.next_order = next_order;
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
    fn earlier_schedule_wins_over_a_later_one() {
        let mut q = BlockTicks::new();
        q.schedule(pos(1), 5, TickPriority::Normal);
        q.schedule(pos(1), 2, TickPriority::Normal); // earlier -> replaces
        assert_eq!(q.scheduled_tick(pos(1)), Some(2));
        q.schedule(pos(1), 9, TickPriority::Normal); // later -> ignored
        assert_eq!(q.scheduled_tick(pos(1)), Some(2));
        assert_eq!(q.pending(), 1);
        assert_eq!(q.collect_due(2), vec![pos(1)]);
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
    fn e353_exact_ties_are_deterministically_ordered_by_position() {
        let mut q = BlockTicks::new();
        // All three fields used by ScheduledTick.DRAIN_ORDER are equal here;
        // the queue must still give a stable total order for different positions.
        let first = (3, 64, -2);
        let second = (-1, 64, 5);
        let third = (0, 64, 0);
        q.schedule_at(first, 7, TickPriority::Normal);
        q.schedule_at(second, 7, TickPriority::Normal);
        q.schedule_at(third, 7, TickPriority::Normal);
        let mut seen = q.collect_due(7);
        assert_eq!(seen, vec![first, second, third],
            "equal DRAIN_ORDER fields keep vanilla subTickOrder FIFO");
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
