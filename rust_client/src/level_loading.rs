//! Native 26.3 client level-load lifecycle for serverbound PLAYER_LOADED.
//!
//! `LEVEL_CHUNKS_LOAD_START` arms the client-side wait. From that point the
//! client waits for its camera section to finish a successful render mesh
//! build, unless Native's 30 second fallback or an eligibility shortcut wins.

pub const NATIVE_CLIENT_WAIT_TIMEOUT_MS: u64 = 30_000;

pub fn monotonic_millis() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;

    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnDimension {
    pub holder_id: u32,
    pub dimension_key: String,
    pub min_y: Option<i32>,
    pub height: Option<i32>,
}

impl SpawnDimension {
    pub fn valid_bounds(&self) -> Option<(i32, i32)> {
        let min_y = self.min_y?;
        let height = self.height?;
        (height > 0 && min_y.checked_add(height).is_some()).then_some((min_y, height))
    }

    pub fn camera_y_outside_bounds(&self, camera_block_y: i32) -> bool {
        self.valid_bounds().is_some_and(|(min_y, height)| {
            camera_block_y < min_y || camera_block_y >= min_y + height
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl SectionPos {
    pub fn from_camera_block(x: f64, y: f64, z: f64) -> Option<Self> {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return None;
        }
        let block = [x.floor(), y.floor(), z.floor()];
        if block.iter().any(|v| *v < i32::MIN as f64 || *v > i32::MAX as f64) {
            return None;
        }
        Some(Self {
            x: (block[0] as i32).div_euclid(16),
            y: (block[1] as i32).div_euclid(16),
            z: (block[2] as i32).div_euclid(16),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderTarget {
    pub connection_generation: u64,
    pub epoch: u64,
    pub camera_section: SectionPos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Idle,
    WaitingForLoadStart,
    WaitingForPlayerSection { ready_section: Option<SectionPos> },
    Ready,
    Acknowledged,
}

/// Pure state machine; callers supply monotonic milliseconds and only report a
/// section after the production renderer has successfully uploaded its mesh.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LevelLoadTracker {
    connection_generation: Option<u64>,
    epoch: u64,
    dimension: Option<SpawnDimension>,
    deadline_ms: u64,
    state: State,
    camera_section: Option<SectionPos>,
}

impl LevelLoadTracker {
    pub fn reset(&mut self, connection_generation: u64) {
        self.connection_generation = Some(connection_generation);
        self.epoch = self.epoch.wrapping_add(1).max(1);
        self.dimension = None;
        self.deadline_ms = 0;
        self.camera_section = None;
        self.state = State::Idle;
    }

    pub fn disconnect(&mut self, connection_generation: u64) {
        if self.connection_generation == Some(connection_generation) {
            self.connection_generation = None;
            self.epoch = self.epoch.wrapping_add(1).max(1);
            self.dimension = None;
            self.deadline_ms = 0;
            self.camera_section = None;
            self.state = State::Idle;
        }
    }

    pub fn begin_epoch(
        &mut self,
        connection_generation: u64,
        dimension: SpawnDimension,
        now_ms: u64,
    ) -> u64 {
        if self.connection_generation != Some(connection_generation) {
            self.connection_generation = Some(connection_generation);
            self.epoch = 0;
        }
        self.epoch = self.epoch.wrapping_add(1).max(1);
        self.dimension = Some(dimension);
        self.deadline_ms = now_ms.saturating_add(NATIVE_CLIENT_WAIT_TIMEOUT_MS);
        self.camera_section = None;
        self.state = State::WaitingForLoadStart;
        self.epoch
    }

    pub fn loading_packets_received(&mut self, connection_generation: u64, epoch: u64) -> bool {
        if self.connection_generation != Some(connection_generation)
            || self.epoch != epoch
            || self.state != State::WaitingForLoadStart
        {
            return false;
        }
        self.state = State::WaitingForPlayerSection { ready_section: None };
        true
    }

    pub fn render_target(
        &mut self,
        connection_generation: u64,
        camera_section: SectionPos,
    ) -> Option<RenderTarget> {
        if self.connection_generation != Some(connection_generation)
            || !matches!(self.state, State::WaitingForPlayerSection { .. })
        {
            return None;
        }
        if self.camera_section != Some(camera_section) {
            self.camera_section = Some(camera_section);
            self.state = State::WaitingForPlayerSection { ready_section: None };
        }
        Some(RenderTarget {
            connection_generation,
            epoch: self.epoch,
            camera_section,
        })
    }

    pub fn compiled_camera_section(&mut self, target: RenderTarget) -> bool {
        if self.connection_generation != Some(target.connection_generation)
            || self.epoch != target.epoch
            || self.camera_section != Some(target.camera_section)
        {
            return false;
        }
        match self.state {
            State::WaitingForPlayerSection { .. } => {
                self.state = State::WaitingForPlayerSection {
                    ready_section: Some(target.camera_section),
                };
                true
            }
            _ => false,
        }
    }

    /// Returns true only on the transition to ready. The timeout and native
    /// eligibility shortcuts are considered only after LOAD_START.
    pub fn tick(
        &mut self,
        connection_generation: u64,
        now_ms: u64,
        camera_block_y: i32,
        camera_section: Option<SectionPos>,
        spectator: bool,
        alive: bool,
    ) -> bool {
        if self.connection_generation != Some(connection_generation) {
            return false;
        }
        if self.camera_section != camera_section {
            self.camera_section = camera_section;
            if matches!(self.state, State::WaitingForPlayerSection { .. }) {
                self.state = State::WaitingForPlayerSection { ready_section: None };
            }
        }
        let State::WaitingForPlayerSection { ready_section } = self.state else {
            return false;
        };
        let timed_out = now_ms > self.deadline_ms;
        let outside_build_height = self
            .dimension
            .as_ref()
            .is_some_and(|dimension| dimension.camera_y_outside_bounds(camera_block_y));
        let ready = timed_out || outside_build_height || spectator || !alive
            || camera_section.is_some_and(|section| ready_section == Some(section));
        if ready {
            self.state = State::Ready;
            true
        } else {
            false
        }
    }

    pub fn acknowledge(&mut self, connection_generation: u64, epoch: u64) -> bool {
        if self.connection_generation != Some(connection_generation)
            || self.epoch != epoch
            || self.state != State::Ready
        {
            return false;
        }
        self.state = State::Acknowledged;
        true
    }

    pub fn ready_epoch(&self, connection_generation: u64) -> Option<u64> {
        (self.connection_generation == Some(connection_generation) && self.state == State::Ready)
            .then_some(self.epoch)
    }

    pub fn current_epoch(&self, connection_generation: u64) -> Option<u64> {
        (self.connection_generation == Some(connection_generation)
            && self.state == State::WaitingForLoadStart)
            .then_some(self.epoch)
    }

    pub fn state_waiting_for_load_start(&self) -> bool {
        self.state == State::WaitingForLoadStart
    }

    pub fn dimension(&self) -> Option<&SpawnDimension> {
        self.dimension.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dimension() -> SpawnDimension {
        SpawnDimension {
            holder_id: 0,
            dimension_key: "minecraft:overworld".into(),
            min_y: Some(-64),
            height: Some(384),
        }
    }

    #[test]
    fn requires_load_start_and_current_epoch_render_or_native_shortcut() {
        let mut tracker = LevelLoadTracker::default();
        let epoch = tracker.begin_epoch(7, dimension(), 100);
        let camera = SectionPos::from_camera_block(-0.2, 64.9, 0.1).unwrap();
        let target = tracker.render_target(7, camera);
        assert!(target.is_none(), "renderer callback before LOAD_START is unavailable");
        assert!(!tracker.tick(7, 200, 64, Some(camera), false, true));
        assert!(tracker.loading_packets_received(7, epoch));
        let target = tracker.render_target(7, camera).unwrap();
        assert!(!tracker.tick(7, 200, 64, Some(camera), false, true));
        assert!(tracker.compiled_camera_section(target));
        assert!(tracker.tick(7, 201, 64, Some(camera), false, true));
        assert_eq!(tracker.ready_epoch(7), Some(epoch));
        assert!(tracker.acknowledge(7, epoch));
        assert_eq!(tracker.ready_epoch(7), None);
    }

    #[test]
    fn stale_generation_epoch_and_section_callbacks_are_rejected() {
        let mut tracker = LevelLoadTracker::default();
        let old_epoch = tracker.begin_epoch(1, dimension(), 0);
        assert!(tracker.loading_packets_received(1, old_epoch));
        let old_section = SectionPos { x: 0, y: 4, z: 0 };
        let old_target = tracker.render_target(1, old_section).unwrap();
        let new_epoch = tracker.begin_epoch(1, dimension(), 10);
        assert!(!tracker.compiled_camera_section(old_target));
        assert!(!tracker.loading_packets_received(2, new_epoch));
        assert!(tracker.loading_packets_received(1, new_epoch));
        let current = SectionPos { x: 1, y: 4, z: 0 };
        let current_target = tracker.render_target(1, current).unwrap();
        assert!(!tracker.compiled_camera_section(old_target));
        assert!(!tracker.tick(2, 40_000, 64, Some(current), false, true));
        assert!(tracker.tick(1, 30_011, 64, Some(current), false, true));
        assert!(tracker.acknowledge(1, new_epoch));
        assert!(!tracker.compiled_camera_section(current_target));
    }

    #[test]
    fn native_timeout_and_eligibility_only_apply_after_load_start() {
        let mut tracker = LevelLoadTracker::default();
        let epoch = tracker.begin_epoch(3, dimension(), 100);
        assert!(!tracker.tick(3, 50_000, 500, None, true, false));
        assert!(tracker.loading_packets_received(3, epoch));
        assert!(tracker.tick(3, 101, 500, None, false, true));

        let epoch = tracker.begin_epoch(3, dimension(), 1_000);
        assert!(tracker.loading_packets_received(3, epoch));
        assert!(tracker.tick(3, 1_001, 64, None, true, true));
    }

    #[test]
    fn disconnect_invalidates_a_renderer_callback_for_the_old_connection() {
        let mut tracker = LevelLoadTracker::default();
        let epoch = tracker.begin_epoch(4, dimension(), 0);
        assert!(tracker.loading_packets_received(4, epoch));
        let target = tracker.render_target(4, SectionPos { x: 0, y: 4, z: 0 }).unwrap();
        tracker.disconnect(4);
        assert!(!tracker.compiled_camera_section(target));
        assert!(!tracker.loading_packets_received(4, epoch));
    }
}
