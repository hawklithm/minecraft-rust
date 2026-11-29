//! E76 — 世界时间与天气（M1-4）：`ServerClockManager` + `ServerLevel` 天气循环的镜像。
//!
//! 在此之前服务端没有时间：没有 `dayTime` 推进，也没有 `set_time`(CB 103) 与
//! `game_event`(CB 37)。客户端永远停在"第 0 天正午"，夜晚、日落、下雨、打雷
//! 都不存在——而昼夜是原版世界节奏的骨架（怪物夜里刷、床/重生点、睡眠跳过夜晚
//! 都要靠它）。
//!
//! Vanilla reference points（`work/jadx-out/sources`，26.3）：
//!  - 26.3 把时间换成了 **world clock**：注册表 `Registries.WORLD_CLOCK` 里
//!    `overworld`(0) / `the_end`(1) 两条（`WorldClocks.java:10-15`）。
//!  - `ClientboundSetTimePacket` = `[long gameTime][map<Holder<WorldClock>,
//!    ClockNetworkState>]`，`ClockNetworkState` = `[varint totalTicks]
//!    [f32 partialTick][f32 rate]`（`ClientboundSetTimePacket.java:19-27`，
//!    `ClockNetworkState.java:16-20`）。
//!  - `MinecraftServer#tickServer` 里 **`tickCount % 20 == 0`** 调
//!    `forceGameTimeSynchronization()`，发的是**空 map**的 set_time
//!    （`:1121-1125`、`:1178-1182`）；只有 `modifyClock`（`/time set` 等）
//!    才发带一条 `overworld` 记录的包（`ServerClockManager.java:138-144`）。
//!  - `ClientboundGameEventPacket` = `[ubyte event][f32 param]`；天气四个：
//!    `START_RAINING=1`、`STOP_RAINING=2`、`RAIN_LEVEL_CHANGE=7`、
//!    `THUNDER_LEVEL_CHANGE=8`（`ClientboundGameEventPacket.java:16-23`）。
//!  - 天气循环在 `ServerLevel#advanceWeatherCycle`：`rainTime`/`thunderTime`
//!    倒计时，到点翻转并重掷（vanilla 用 `random.nextInt(168000) + 12000`）。
//!
//! **有界声明**：
//! 1. 时钟只建模 `overworld` 一条（`the_end` 是固定时间维度，本仓还没有末地）。
//! 2. `rate` 只用 1.0 / 0.0 两档（`doDaylightCycle`），没有任意倍速。
//! 3. 天气只有「晴 ↔ 雨」与「雷」三态，雨/雷强度按 1.0/0.0 直接切换，
//!    没有原版 0.01/tick 的渐变；`rain_time` 用的是简化区间（见
//!    `RAIN_MIN_TICKS`），不是原版的 `168000+12000`。
//! 4. `sky_darken()` 提供经典昼夜曲线（0=白天 … 11=深夜），**暂未接进**
//!    `lighting`/`raw_brightness`（区块光在生成时烘焙，改动会影响已钉住的
//!    SHA 与 s3 生成阈值）——接线属 M4 的方块光/区块重光照。
//! 5. `level.dat` 的持久化键是**本仓自定**的（`DayTime`/`GameTime`/`raining`/
//!    `thundering`/`RainTime`/`ThunderTime`），原版 26.3 用 `WorldClocks`
//!    复合标签，字段名/编码不同（`DayTimeToClockFix` 就是这段迁移的 datafix）。

use crate::protocol as p;

/// 一天多少 tick（`Level.TICKS_PER_DAY`）。
pub const TICKS_PER_DAY: i64 = 24000;
/// 相位锚点（相位 = `day_time mod 24000`，0 = 日出）。
pub const TIME_SUNRISE: i64 = 0;
pub const TIME_NOON: i64 = 6000;
pub const TIME_SUNSET: i64 = 12000;
pub const TIME_NIGHT: i64 = 13000;
pub const TIME_MIDNIGHT: i64 = 18000;

/// 雨/雷持续时间区间（简化版；原版 `168000 + nextInt(12000)`）。
pub const RAIN_MIN_TICKS: i32 = 12_000;
pub const RAIN_SPAN_TICKS: i32 = 24_000;

/// `Registries.WORLD_CLOCK` 里 `minecraft:overworld` 的 holder id
/// （`WorldClocks.java:14` 先注册，故为 0）。
pub const OVERWORLD_CLOCK_ID: u32 = 0;

/// 世界时钟（`ServerClockInstance` 的可线化子集）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldClock {
    /// `ServerLevel#getGameTime()` —— 单调递增，与时区无关。
    pub game_time: i64,
    /// 时钟的 `totalTicks` —— 也单调递增，客户端取 `mod 24000` 当相位。
    pub day_time: i64,
    /// `true` = `doDaylightCycle` 打开（每 tick +1）。
    pub ticking: bool,
}

impl Default for WorldClock {
    fn default() -> Self {
        // 原版新世界从白天开始（相位 0 = 日出后）。
        WorldClock { game_time: 0, day_time: 0, ticking: true }
    }
}

impl WorldClock {
    pub fn tick(&mut self) {
        // A crafted or extremely old saved clock must not panic the 20 Hz loop.
        self.game_time = self.game_time.saturating_add(1);
        if self.ticking {
            self.day_time = self.day_time.saturating_add(1);
        }
    }

    /// 相位（0..23999）。
    pub fn phase(&self) -> i64 {
        self.day_time.rem_euclid(TICKS_PER_DAY)
    }

    /// 网络状态的 `rate`：`doDaylightCycle` 关闭时原版发 0.0。
    pub fn rate(&self) -> f32 {
        if self.ticking {
            1.0
        } else {
            0.0
        }
    }

    /// `/time set <value>`：只换相位，保留已经走过的整圈数（`day_time` 单调）。
    pub fn set_phase(&mut self, target: i64) {
        let target = target.rem_euclid(TICKS_PER_DAY);
        self.day_time = (self.day_time / TICKS_PER_DAY) * TICKS_PER_DAY + target;
    }

    /// `/time add <ticks>`。
    pub fn add_ticks(&mut self, ticks: i64) {
        self.day_time = self.day_time.saturating_add(ticks).max(0);
    }

    /// 夜晚（原版 `Level.isNight()`：相位 >= 13000 且 < 23000）。
    pub fn is_night(&self) -> bool {
        let phase = self.phase();
        (TIME_NIGHT..23000).contains(&phase)
    }

    /// 经典昼夜曲线：0 = 白天最亮，11 = 深夜最暗。
    ///
    /// 原版 26.3 用 `EnvironmentAttributes.SKY_LIGHT_LEVEL` 的 timeline 数据
    /// （datapack），这里退化成四段折线（白天平顶 → 黄昏 → 夜 → 黎明），
    /// 仅供后续 `lighting` 接线使用（见模块头边界 4）。
    pub fn sky_darken(&self) -> u8 {
        let phase = self.phase();
        let value = if phase < 11_000 {
            0.0
        } else if phase < TIME_NIGHT {
            11.0 * (phase - 11_000) as f32 / 2_000.0
        } else if phase < 22_000 {
            11.0
        } else if phase < 23_000 {
            11.0 - 11.0 * (phase - 22_000) as f32 / 1_000.0
        } else {
            0.0
        };
        value.clamp(0.0, 11.0).round() as u8
    }
}

/// 天气状态（`ServerLevel` 的 `WeatherData` 子集）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weather {
    pub raining: bool,
    pub thundering: bool,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub rain_level: f32,
    pub thunder_level: f32,
}

impl Default for Weather {
    fn default() -> Self {
        Weather {
            raining: false,
            thundering: false,
            rain_time: RAIN_MIN_TICKS,
            thunder_time: RAIN_MIN_TICKS,
            rain_level: 0.0,
            thunder_level: 0.0,
        }
    }
}

/// 天气 tick 的产出：要广播的 `game_event` (id, param) 列表。
pub type WeatherEvents = Vec<(u8, f32)>;

impl Weather {
    /// `ServerLevel#advanceWeatherCycle` 的简化版：倒计时到 0 就翻转并重掷。
    pub fn tick(&mut self, mut roll: impl FnMut(i32) -> i32) -> WeatherEvents {
        let mut events = Vec::new();
        self.rain_time = self.rain_time.saturating_sub(1);
        if self.rain_time <= 0 {
            if self.raining {
                self.raining = false;
                self.rain_time = RAIN_MIN_TICKS + roll(RAIN_SPAN_TICKS);
                self.rain_level = 0.0;
                events.push((2, 0.0)); // STOP_RAINING
                events.push((7, 0.0)); // RAIN_LEVEL_CHANGE
            } else {
                self.raining = true;
                self.rain_time = RAIN_MIN_TICKS + roll(RAIN_SPAN_TICKS);
                self.rain_level = 1.0;
                events.push((1, 0.0)); // START_RAINING
                events.push((7, 1.0));
            }
        }
        self.thunder_time = self.thunder_time.saturating_sub(1);
        if self.thunder_time <= 0 {
            if self.thundering {
                self.thundering = false;
                self.thunder_time = RAIN_MIN_TICKS + roll(RAIN_SPAN_TICKS);
                self.thunder_level = 0.0;
                events.push((8, 0.0));
            } else {
                self.thundering = true;
                self.thunder_time = RAIN_MIN_TICKS + roll(RAIN_SPAN_TICKS);
                self.thunder_level = 1.0;
                events.push((8, 1.0));
            }
        }
        events
    }

    /// `/weather clear|rain|thunder [duration]` 的状态部分。
    pub fn set(&mut self, raining: bool, thundering: bool, ticks: i32) -> WeatherEvents {
        let mut events = Vec::new();
        if raining != self.raining {
            events.push((if raining { 1 } else { 2 }, 0.0));
        }
        self.raining = raining;
        self.rain_level = if raining { 1.0 } else { 0.0 };
        events.push((7, self.rain_level));
        self.thundering = thundering && raining;
        self.thunder_level = if self.thundering { 1.0 } else { 0.0 };
        events.push((8, self.thunder_level));
        self.rain_time = ticks.max(1);
        self.thunder_time = ticks.max(1);
        events
    }
}

/// CB 103 `set_time`：`[long gameTime][varint n][(varint clockId)(varint totalTicks)
/// (f32 partialTick)(f32 rate)]…`。
///
/// `updates = None` → 空 map（原版每 20 tick 的例行同步）；
/// `Some(...)` → 一条 `overworld` 记录（`/time set` 之后）。
pub fn encode_set_time(game_time: i64, update: Option<(i64, f32, f32)>) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + 16);
    out.extend_from_slice(&game_time.to_be_bytes());
    match update {
        None => p::write_varint(&mut out, 0),
        Some((total_ticks, partial_tick, rate)) => {
            p::write_varint(&mut out, 1);
            p::write_varint(&mut out, OVERWORLD_CLOCK_ID);
            p::write_varint64(&mut out, total_ticks.max(0) as u64);
            out.extend_from_slice(&partial_tick.to_be_bytes());
            out.extend_from_slice(&rate.to_be_bytes());
        }
    }
    out
}

/// CB 37 `game_event`：`[ubyte event][f32 param]`。
/// `PlayerList#sendLevelInfo`: a player joining a raining level learns the
/// current weather. Vanilla sends these three packets only while raining, and
/// sends the already-smoothed levels, not 1.0.
pub fn join_weather_events(raining: bool, rain_level: f32, thunder_level: f32) -> Vec<(u8, f32)> {
    if !raining {
        return Vec::new();
    }
    vec![(1, 0.0), (7, rain_level), (8, thunder_level)]
}

pub fn encode_game_event(event: u8, param: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.push(event);
    out.extend_from_slice(&param.to_be_bytes());
    out
}

/// `/time set` 的命名锚点（原版 `TimeCommand` 的 `day/noon/night/midnight`）。
pub fn named_time(name: &str) -> Option<i64> {
    match name {
        "day" => Some(1000),
        "noon" => Some(TIME_NOON),
        "night" => Some(TIME_NIGHT),
        "midnight" => Some(TIME_MIDNIGHT),
        "sunrise" => Some(TIME_SUNRISE),
        "sunset" => Some(TIME_SUNSET),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_advances_one_tick_at_a_time() {
        let mut clock = WorldClock::default();
        for _ in 0..20 {
            clock.tick();
        }
        assert_eq!(clock.game_time, 20);
        assert_eq!(clock.day_time, 20);
        assert_eq!(clock.phase(), 20);
        assert_eq!(clock.rate(), 1.0);
    }

    #[test]
    fn a_frozen_clock_keeps_game_time_moving() {
        let mut clock = WorldClock { ticking: false, ..WorldClock::default() };
        clock.tick();
        assert_eq!(clock.game_time, 1, "gameTime always advances");
        assert_eq!(clock.day_time, 0, "dayTime is frozen by doDaylightCycle=false");
        assert_eq!(clock.rate(), 0.0);
    }

    #[test]
    fn phase_wraps_at_24000() {
        let clock = WorldClock { game_time: 0, day_time: 24000 + 6000, ticking: true };
        assert_eq!(clock.phase(), 6000);
    }

    #[test]
    fn setting_the_phase_keeps_day_time_monotonic_within_the_cycle() {
        let mut clock = WorldClock { game_time: 0, day_time: 500, ticking: true };
        clock.set_phase(TIME_NIGHT);
        assert_eq!(clock.phase(), TIME_NIGHT);
        assert_eq!(clock.day_time / TICKS_PER_DAY, 0, "still the same cycle");
        // 再设到过去的相位：留在同一圈，不回退到负数
        clock.set_phase(1000);
        assert_eq!(clock.phase(), 1000);
        assert!(clock.day_time >= 0);
        // 给足一圈之后换圈
        let mut clock = WorldClock { game_time: 0, day_time: 24000 + 100, ticking: true };
        clock.set_phase(TIME_MIDNIGHT);
        assert_eq!(clock.day_time, 24000 + TIME_MIDNIGHT);
    }

    #[test]
    fn adding_ticks_never_goes_negative() {
        let mut clock = WorldClock::default();
        clock.add_ticks(500);
        assert_eq!(clock.phase(), 500);
        clock.add_ticks(-10_000);
        assert!(clock.day_time >= 0);
    }

    #[test]
    fn night_window_matches_vanilla() {
        let night = |phase: i64| WorldClock { game_time: 0, day_time: phase, ticking: true }.is_night();
        assert!(!night(0), "sunrise is day");
        assert!(!night(6000), "noon is day");
        assert!(!night(12000), "sunset is still day");
        assert!(night(13000), "night starts at 13000");
        assert!(night(18000), "midnight is night");
        assert!(!night(23000), "sunrise ends the night");
    }

    #[test]
    fn sky_darken_is_bright_at_noon_and_dark_at_midnight() {
        let dark = |phase: i64| WorldClock { game_time: 0, day_time: phase, ticking: true }.sky_darken();
        assert_eq!(dark(6000), 0, "noon is fully lit");
        assert_eq!(dark(18000), 11, "midnight is darkest");
        assert_eq!(dark(0), 0, "sunrise is bright");
        assert_eq!(dark(12000), 6, "half-way through dusk");
        assert_eq!(dark(23000), 0, "back to daylight at sunrise");
    }

    #[test]
    fn set_time_packet_periodic_form_has_an_empty_map() {
        let bytes = encode_set_time(1234, None);
        assert_eq!(bytes.len(), 8 + 1);
        assert_eq!(i64::from_be_bytes(bytes[..8].try_into().unwrap()), 1234);
        assert_eq!(bytes[8], 0, "empty clock map");
    }

    #[test]
    fn set_time_packet_update_carries_the_overworld_clock() {
        let bytes = encode_set_time(99, Some((24000 + 13000, 0.0, 1.0)));
        assert_eq!(i64::from_be_bytes(bytes[..8].try_into().unwrap()), 99);
        assert_eq!(bytes[8], 1, "one clock entry");
        assert_eq!(bytes[9], OVERWORLD_CLOCK_ID as u8);
        let mut off = 10;
        let total = crate::protocol::read_varint64(&bytes, &mut off) as i64;
        assert_eq!(total, 24000 + 13000);
        // varint(37000) = 0xA8 0xA1 0x02 → 3 bytes
        assert_eq!(off, 13);
        assert_eq!(f32::from_be_bytes(bytes[13..17].try_into().unwrap()), 0.0);
        assert_eq!(f32::from_be_bytes(bytes[17..21].try_into().unwrap()), 1.0);
        assert_eq!(bytes.len(), 21);
    }

    #[test]
    fn game_event_is_event_byte_plus_float() {
        assert_eq!(encode_game_event(1, 0.0), vec![1, 0, 0, 0, 0]);
        let rain = encode_game_event(7, 1.0);
        assert_eq!(rain[0], 7);
        assert_eq!(f32::from_be_bytes(rain[1..5].try_into().unwrap()), 1.0);
    }

    #[test]
    fn weather_toggles_and_reports_the_vanilla_events() {
        let mut weather = Weather { rain_time: 1, ..Weather::default() };
        let events = weather.tick(|_| RAIN_MIN_TICKS);
        assert!(weather.raining);
        assert_eq!(events, vec![(1, 0.0), (7, 1.0)]);

        // 下一次翻转：雨停
        let mut weather = Weather { raining: true, rain_level: 1.0, rain_time: 1, ..Weather::default() };
        let events = weather.tick(|_| RAIN_MIN_TICKS);
        assert!(!weather.raining);
        assert_eq!(events, vec![(2, 0.0), (7, 0.0)]);
    }

    #[test]
    fn weather_set_is_idempotent_and_thunder_needs_rain() {
        let mut weather = Weather::default();
        let events = weather.set(true, true, 500);
        assert!(weather.raining && weather.thundering);
        assert_eq!(events, vec![(1, 0.0), (7, 1.0), (8, 1.0)]);
        assert_eq!(weather.rain_time, 500);

        // 已经在下雨再设 rain：不重复发 START_RAINING
        let events = weather.set(true, false, 100);
        assert_eq!(events, vec![(7, 1.0), (8, 0.0)]);

        // 雷必须伴随雨
        let mut dry = Weather::default();
        dry.set(false, true, 100);
        assert!(!dry.thundering, "thunder without rain is dropped");
    }

    #[test]
    fn named_time_matches_the_vanilla_command() {
        assert_eq!(named_time("day"), Some(1000));
        assert_eq!(named_time("noon"), Some(6000));
        assert_eq!(named_time("night"), Some(13000));
        assert_eq!(named_time("midnight"), Some(18000));
        assert_eq!(named_time("nope"), None);
    }

    #[test]
    fn join_weather_packets_match_native_send_level_info() {
        // Clear weather sends nothing at all.
        assert!(join_weather_events(false, 0.0, 0.0).is_empty());
        // Raining sends START_RAINING, then the smoothed rain and thunder levels.
        assert_eq!(
            join_weather_events(true, 0.7, 0.2),
            vec![(1, 0.0), (7, 0.7), (8, 0.2)]
        );
        for (event, param) in join_weather_events(true, 1.0, 1.0) {
            assert_eq!(encode_game_event(event, param).len(), 5);
        }
    }
}
