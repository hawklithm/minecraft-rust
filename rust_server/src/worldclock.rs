//! E76 世界时间与天气（M1-4）：`ServerClockManager` + `ServerLevel` 的时钟与天气。
//!
//! 服务端主时钟由 Native **world clock** 承载：持久化在
//! `data/minecraft/world_clocks.dat`（`ServerClockManager`，两个记录
//! `overworld` / `the_end`），运行时模型是 `ServerClockInstance`：
//! `total_ticks` / `partial_tick` / `rate` / `paused`。`level.dat` 的
//! `DayTime` / `GameTime` 是旧字段，26.3 已用 DataFix 迁入 world clock，
//! 两者不再互相推导。
//!
//! Vanilla reference points（`work/jadx-out/sources`，26.3）：
//!  - `ServerClockManager#ServerClockInstance#tick`：`paused` 时什么都不做；
//!    否则 `partialTick += rate; fullTicks = floor(partialTick);
//!    partialTick -= fullTicks; totalTicks += fullTicks`。
//!  - `packNetworkState`：`paused = instance.paused || !ADVANCE_TIME`，
//!    发出的 `rate` 为 `paused ? 0.0f : rate`。
//!  - `ServerClockManager#setTotalTicks` / `addTicks` / `setPaused` /
//!    `setRate`：分别写 `totalTicks`（同时清零 partial）、`max(totalTicks+t,0)`、
//!    `paused`、`rate`。
//!  - `ClientboundSetTimePacket` = `[long gameTime][map<Holder<WorldClock>,
//!    ClockNetworkState>]`，`ClockNetworkState` = `[varint totalTicks]
//!    [f32 partialTick][f32 rate]`；每 20 tick 发空 map（`forceGameTimeSynchronization`），
//!    `modifyClock`（`/time set` 等）只发一条 `overworld` 记录。
//!  - `ClientboundGameEventPacket` = `[ubyte event][f32 param]`；天气四事件：
//!    `START_RAINING=1`、`STOP_RAINING=2`、`RAIN_LEVEL_CHANGE=7`、
//!    `THUNDER_LEVEL_CHANGE=8`。
//!  - `ServerLevel#advanceWeatherCycle`：`clear_weather_time > 0` 时倒计时并强制
//!    无雨；否则 `thunder_time`/`rain_time` 递减，到 0 时**翻转**状态；为 0 时按
//!    `THUNDER_DURATION/THUNDER_DELAY`、`RAIN_DURATION/RAIN_DELAY` 重采样。
//!    之后 rain/thunder level 每 tick 向 0.0/1.0 走 0.01（`Mth.clamp`）。
//!    事件顺序：先 level 变化（7、8），若雨状态翻转再发 START/STOP(1/2)+7+8。
//!  - `MinecraftServer#setWeatherParameters(clearTime, rainTime, raining,
//!    thundering)`：写 `clear_weather_time`、`rain_time`，并且 **`thunder_time`
//!    也写同一个 `rainTime`**。
//!
//! 已知边界：
//! 1. 只有 overworld 有天气（`ServerLevel#canHaveWeather`）；本模块的
//!    `WorldClock` 同样只拥有 overworld 记录，`the_end` 保持只读保留。
//! 2. `rate` 由 Native 的 `ExtraCodecs.POSITIVE_FLOAT` 约束（>0、有限），
//!    `/time set|add` 按原生语义是**绝对** tick 值，不是"当前周期内的阶段"。
//! 3. 随机重采样用注入的 `roll(min, max)`，等价 `UniformInt.of(min, max).sample`。

use crate::protocol as p;

/// 一天的 tick 数（`Level.TICKS_PER_DAY`）。
pub const TICKS_PER_DAY: i64 = 24000;
/// 太阳位置 tick 点（相对值 = `day_time mod 24000`）：日出。
pub const TIME_SUNRISE: i64 = 0;
pub const TIME_NOON: i64 = 6000;
pub const TIME_SUNSET: i64 = 12000;
pub const TIME_NIGHT: i64 = 13000;
pub const TIME_MIDNIGHT: i64 = 18000;

// 原生 `ServerLevel` 的天气重采样区间（`UniformInt.of`，闭区间）。
pub const RAIN_DELAY_MIN: i32 = 12_000;
pub const RAIN_DELAY_MAX: i32 = 180_000;
pub const RAIN_DURATION_MIN: i32 = 12_000;
pub const RAIN_DURATION_MAX: i32 = 24_000;
pub const THUNDER_DELAY_MIN: i32 = 12_000;
pub const THUNDER_DELAY_MAX: i32 = 180_000;
pub const THUNDER_DURATION_MIN: i32 = 3_600;
pub const THUNDER_DURATION_MAX: i32 = 15_600;

/// 雨/雷 level 每 tick 的变化量（`Mth` 常数 0.01f）。
pub const LEVEL_STEP: f32 = 0.01;

/// 旧 `level.dat` 的默认天气计时（历史字段，非 Native 侧车默认值）。
pub const RAIN_MIN_TICKS: i32 = 12_000;
pub const RAIN_SPAN_TICKS: i32 = 24_000;

/// `Registries.WORLD_CLOCK` 中 `minecraft:overworld` 的 holder id
/// （`WorldClocks.java:14` 注明序号为 0）。
pub const OVERWORLD_CLOCK_ID: u32 = 0;

/// 世界时钟：`ServerClockInstance` 的可移植化类型。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldClock {
    /// `ServerLevel#getGameTime()`：单调递增，与天数无关。
    pub game_time: i64,
    /// 时钟的 `total_ticks`，也就是 `day_time`（独立于 `game_time`）。
    pub day_time: i64,
    /// `ClockState.partial_tick`：上一次尚未凑成整 tick 的余数。
    pub partial_tick: f32,
    /// `ClockState.rate`；`ExtraCodecs.POSITIVE_FLOAT`，必须是有限正数。
    pub rate: f32,
    /// `ClockState.paused`：暂停时 `tick()` 不推进 `total_ticks`。
    pub paused: bool,
}

impl Default for WorldClock {
    fn default() -> Self {
        // 原版新世界时钟从起点开始（`total_ticks` 0 = 日出后）。
        WorldClock {
            game_time: 0,
            day_time: 0,
            partial_tick: 0.0,
            rate: 1.0,
            paused: false,
        }
    }
}

impl WorldClock {
    /// 推进一个 tick。
    ///
    /// `advance_time` 对应全局 gamerule `ADVANCE_TIME`：`ServerClockManager#tick`
    /// 只在它为 true 时才推进任何时钟实例（见 `ServerClockManager.java:75-83`），
    /// 因此传 false 时连 `partial_tick` 和 `total_ticks` 都不动。
    /// `game_time` 属于 `ServerLevel#tickTime`，与时钟和天气都无关，始终推进
    /// （`ServerLevel.java:444-453`）。
    pub fn tick(&mut self, advance_time: bool) {
        if advance_time && !self.paused {
            self.partial_tick += self.rate;
            let full = self.partial_tick.floor();
            self.partial_tick -= full;
            self.day_time = self.day_time.saturating_add(full as i64);
        }
        self.game_time = self.game_time.saturating_add(1);
    }

    /// 绝对 `total_ticks`（原版 `/time set <ticks>`：写 `totalTicks` 并清零余数）。
    pub fn set_total_ticks(&mut self, total_ticks: i64) {
        self.day_time = total_ticks;
        self.partial_tick = 0.0;
    }

    /// 原版 `/time add <ticks>`：只累加 `total_ticks`，不动余数。
    pub fn add_ticks(&mut self, ticks: i64) {
        self.day_time = self.day_time.saturating_add(ticks).max(0);
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
    }

    /// 网络 `rate`：`packNetworkState` 的 `paused ? 0.0f : rate`。
    pub fn network_rate(&self) -> f32 {
        if self.paused {
            0.0
        } else {
            self.rate
        }
    }

    /// 当前周期内的阶段（`..23999`）。
    pub fn phase(&self) -> i64 {
        self.day_time.rem_euclid(TICKS_PER_DAY)
    }

    /// 黎明（原版 `Level.isNight()`）：>= 13000 且 < 23000。
    pub fn is_night(&self) -> bool {
        let phase = self.phase();
        (TIME_NIGHT..23000).contains(&phase)
    }

    /// 天光强度：0 = 最亮，11 = 最暗。
    ///
    /// 原版 26.3 用 `EnvironmentAttributes.SKY_LIGHT_LEVEL` 的 timeline 数据
    /// （datapack），这里退化为折线近似，只供 `lighting` 边缘使用（区块光照在
    /// 生成时计算，改时间不会触发光照重算）。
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

    /// `EnvironmentAttributes.SKY_LIGHT_LEVEL` 的反归一化：有效天光
    /// `15 - skyDarken`（`Level.java:559`、`SkyLightLevel` timeline）。
    pub fn effective_sky_light(&self) -> i32 {
        15i32.saturating_sub(self.sky_darken() as i32)
    }

    /// `EnvironmentAttributes.SUN_ANGLE`（度）。原生 timeline 在正午
    /// (`dayTime=6000`) 从 360° 回绕到 0°，午夜 (`18000`) 为 180°，
    /// 日出 (`0`) 为 270°（`Timelines.java:43-45`）。因此这里按
    /// `(phase - 6000) * 360 / 24000` 取模；用线性近似原生的对称三次贝塞尔
    /// easing，足够驱动 `DaylightDetectorBlock#updateSignalStrength`
    /// 的 `cos(sunAngle)` 判定。
    pub fn sun_angle_degrees(&self) -> f32 {
        let phase = self.phase();
        let angle = (phase - 6_000).rem_euclid(TICKS_PER_DAY) as f32 * 360.0
            / TICKS_PER_DAY as f32;
        angle
    }
}

/// 天气状态（`ServerLevel` 的 `WeatherData` 对象）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weather {
    pub clear_weather_time: i32,
    pub raining: bool,
    pub thundering: bool,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub rain_level: f32,
    pub thunder_level: f32,
}

impl Default for Weather {
    fn default() -> Self {
        // 原生 `WeatherData` 默认构造：计时器全 0、状态全 false，第一个 tick 才
        // 按区间重采样（不翻转）。
        Weather {
            clear_weather_time: 0,
            raining: false,
            thundering: false,
            rain_time: 0,
            thunder_time: 0,
            rain_level: 0.0,
            thunder_level: 0.0,
        }
    }
}

/// 天气 tick 的产物：要广播的 `game_event` (id, param) 顺序。
pub type WeatherEvents = Vec<(u8, f32)>;

/// `Level#isRaining()` 的判定阈值：`getRainLevel(1.0f) > 0.2`。
pub const RAIN_LEVEL_THRESHOLD: f32 = 0.2;
/// `Level#isThundering()` 的判定阈值：`getThunderLevel(1.0f) > 0.9`。
pub const THUNDER_LEVEL_THRESHOLD: f32 = 0.9;

impl Weather {
    /// `Level#isRaining()`：广播 START/STOP_RAINING 的依据是**平滑后的 level**
    /// 越过 0.2，而不是 `WeatherData.raining` 布尔值本身。
    pub fn is_raining(&self) -> bool {
        self.rain_level > RAIN_LEVEL_THRESHOLD
    }

    /// `Level#isThundering()`。
    pub fn is_thundering(&self) -> bool {
        self.thunder_level > THUNDER_LEVEL_THRESHOLD
    }

    /// `ServerLevel#advanceWeatherCycle` 的实现：先推进 `WeatherData`，再平滑
    /// rain/thunder level，最后按原版顺序产出事件。`roll(min, max)` 返回
    /// `UniformInt.of(min, max).sample(random)` 的**最终取值**，落在
    /// `[min, max]` 闭区间内。
    ///
    /// `advance_weather` 对应 gamerule `ADVANCE_WEATHER`：原版只把
    /// `WeatherData` 的推进包在这个条件下（`ServerLevel.java:673-708`），
    /// **level 平滑与事件广播仍然每 tick 执行**（`:709-738`），所以关掉它
    /// 只是冻结状态机，已经在下雨的雨会继续渐变到 1.0。
    pub fn tick(
        &mut self,
        advance_weather: bool,
        mut roll: impl FnMut(i32, i32) -> i32,
    ) -> WeatherEvents {
        let mut events = Vec::new();
        // 原版在推进 `WeatherData` **之前**就记录了 `isRaining()`（基于当前
        // level，见 `ServerLevel.java:670`）。
        let was_raining = self.is_raining();
        if advance_weather {
            if self.clear_weather_time > 0 {
                self.clear_weather_time -= 1;
                self.thunder_time = if self.thundering { 0 } else { 1 };
                self.rain_time = if self.raining { 0 } else { 1 };
                self.thundering = false;
                self.raining = false;
            } else {
                if self.thunder_time > 0 {
                    self.thunder_time -= 1;
                    if self.thunder_time == 0 {
                        self.thundering = !self.thundering;
                    }
                } else {
                    self.thunder_time = if self.thundering {
                        roll(THUNDER_DURATION_MIN, THUNDER_DURATION_MAX)
                    } else {
                        roll(THUNDER_DELAY_MIN, THUNDER_DELAY_MAX)
                    };
                }
                if self.rain_time > 0 {
                    self.rain_time -= 1;
                    if self.rain_time == 0 {
                        self.raining = !self.raining;
                    }
                } else {
                    self.rain_time = if self.raining {
                        roll(RAIN_DURATION_MIN, RAIN_DURATION_MAX)
                    } else {
                        roll(RAIN_DELAY_MIN, RAIN_DELAY_MAX)
                    };
                }
            }
        }

        // 原版先记录旧 level 再平滑，且每 tick 广播一次变化（可能重复 7/8）。
        let old_thunder = self.thunder_level;
        self.thunder_level = (self.thunder_level
            + if self.thundering { LEVEL_STEP } else { -LEVEL_STEP })
            .clamp(0.0, 1.0);
        let old_rain = self.rain_level;
        self.rain_level = (self.rain_level + if self.raining { LEVEL_STEP } else { -LEVEL_STEP })
            .clamp(0.0, 1.0);

        if old_rain != self.rain_level {
            events.push((7, self.rain_level));
        }
        if old_thunder != self.thunder_level {
            events.push((8, self.thunder_level));
        }
        if was_raining != self.is_raining() {
            events.push((if self.is_raining() { 1 } else { 2 }, 0.0));
            events.push((7, self.rain_level));
            events.push((8, self.thunder_level));
        }
        events
    }

    /// `MinecraftServer#setWeatherParameters`：只写 `WeatherData`，不动 level；
    /// 不立即广播（`thunder_time` 与 `rain_time` 取同一个值，与原版一致）。
    /// 返回空事件列表，事件由下一次 `tick` 产生。
    pub fn set(
        &mut self,
        clear_weather_time: i32,
        rain_time: i32,
        raining: bool,
        thundering: bool,
    ) -> WeatherEvents {
        self.clear_weather_time = clear_weather_time;
        self.rain_time = rain_time;
        self.thunder_time = rain_time;
        self.raining = raining;
        self.thundering = thundering;
        Vec::new()
    }
}

/// 推进世界随机种子（xorshift64*）。
pub fn next_seed(mut seed: u64) -> u64 {
    seed ^= seed << 13;
    seed ^= seed >> 17;
    seed ^= seed << 5;
    seed
}

/// `UniformInt.of(min, max)` 的一次采样；`seed` 必须已由 [`next_seed`] 推进。
pub fn uniform_draw(seed: u64, min: i32, max: i32) -> i32 {
    let span = (max - min).max(1) as u32;
    min + (((seed >> 33) as i32).unsigned_abs() % span) as i32
}

/// CB 103 `set_time`：`[long gameTime][varint n][(varint clockId)(varint totalTicks)
/// (f32 partialTick)(f32 rate)]`。
///
/// `updates = None` 时发空 map（原版每 20 tick 的例行同步）；
/// `Some(...)` 时发一条 `overworld` 记录（`/time set` 之后）。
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

/// `PlayerList#sendLevelInfo`：进服时下雨才发这三个包，参数是已平滑的 level。
pub fn join_weather_events(raining: bool, rain_level: f32, thunder_level: f32) -> Vec<(u8, f32)> {
    if !raining {
        return Vec::new();
    }
    vec![(1, 0.0), (7, rain_level), (8, thunder_level)]
}

/// CB 37 `game_event`：`[ubyte event][f32 param]`。
pub fn encode_game_event(event: u8, param: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.push(event);
    out.extend_from_slice(&param.to_be_bytes());
    out
}

/// `/time set` 的可读名称（`TimeArgument` 本身只接受数字+单位，这里作为
/// 与原版 `commands.time.set` 提示一致的便捷入口；`set_total_ticks` 仍是绝对值）。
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

/// 原生 `TimeArgument.time()`：`<float><unit>`。单位 `""` / `t` 为 1 tick，
/// `s` 为 20 tick；取整后必须是 >= 0 的整数。
pub fn parse_time_ticks(input: &str) -> Result<i64, String> {
    let trimmed = input.trim();
    let split = trimmed
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E'))
        .map_or(trimmed.len(), |idx| idx);
    let (number, unit) = (&trimmed[..split], trimmed[split..].trim());
    let value: f64 = number
        .parse()
        .map_err(|_| format!("invalid time {input:?} (expected a number with an optional t/s unit)"))?;
    let factor: f64 = match unit {
        "" | "t" => 1.0,
        "s" => 20.0,
        _ => return Err(format!("invalid time unit {unit:?} (expected t or s)")),
    };
    let ticks = (value * factor).round() as i64;
    if ticks < 0 {
        return Err(format!("time must not be negative: {input:?}"));
    }
    Ok(ticks)
}

/// 原生 `TimeCommand#wrapTime`：`totalTicks mod 24000`。
pub fn wrap_time(total_ticks: i64) -> i64 {
    total_ticks.rem_euclid(TICKS_PER_DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 固定随机源：`UniformInt.of(min, max)` 取中值（返回最终取值）。
    fn mid_roll(min: i32, max: i32) -> i32 {
        min + (max - min) / 2
    }

    #[test]
    fn advance_time_gamerule_freezes_the_clock_but_not_game_time() {
        // 原生 `ServerClockManager#tick` 只在 `ADVANCE_TIME` 为 true 时推进；
        // `gameTime` 属于 `ServerLevel#tickTime`，始终推进。
        let mut clock = WorldClock::default();
        for _ in 0..5 {
            clock.tick(false);
        }
        assert_eq!(clock.day_time, 0, "ADVANCE_TIME=false freezes the clock");
        assert_eq!(clock.partial_tick, 0.0);
        assert_eq!(clock.game_time, 5, "gameTime still advances");
        clock.tick(true);
        assert_eq!(clock.day_time, 1, "and it resumes immediately");
        assert_eq!(clock.game_time, 6);

        // 一个非零余数在冻结期间不能累积，也不能丢失。
        let mut clock = WorldClock { rate: 0.5, ..WorldClock::default() };
        clock.tick(true);
        assert_eq!(clock.partial_tick, 0.5);
        clock.tick(false);
        assert_eq!(clock.partial_tick, 0.5, "frozen ticks do not accumulate");
        clock.tick(true);
        assert_eq!(clock.day_time, 1, "the stored fraction still completes its tick");
    }

    #[test]
    fn advance_weather_gamerule_freezes_the_state_machine_but_not_the_ramp() {
        // 原版只把 `WeatherData` 的推进包在 `ADVANCE_WEATHER` 内
        // （`ServerLevel.java:673-708`），level 平滑与事件仍在
        // `:709-738` 每 tick 执行。
        let mut weather = Weather {
            rain_time: 1,
            thunder_time: 1,
            raining: true,
            thundering: true,
            rain_level: 0.5,
            thunder_level: 0.5,
            ..Weather::default()
        };
        let events = weather.tick(false, mid_roll);
        assert!(weather.raining, "the state machine is frozen");
        assert_eq!(weather.rain_time, 1, "timers do not count down");
        assert_eq!(weather.rain_level, 0.51, "but the level still ramps");
        assert_eq!(events, vec![(7, 0.51), (8, 0.51)]);

        // 计时器为 0 且被冻结时不会重采样。
        let mut weather = Weather { rain_time: 0, thunder_time: 0, ..Weather::default() };
        weather.tick(false, |_min, _max| RAIN_DELAY_MAX);
        assert_eq!(weather.rain_time, 0, "no resample while frozen");
        assert_eq!(weather.thunder_time, 0);
    }

    #[test]
    fn a_clock_advances_one_tick_at_a_time() {
        let mut clock = WorldClock::default();
        for _ in 0..20 {
            clock.tick(true);
        }
        assert_eq!(clock.game_time, 20);
        assert_eq!(clock.day_time, 20);
        assert_eq!(clock.partial_tick, 0.0);
        assert_eq!(clock.phase(), 20);
        assert_eq!(clock.network_rate(), 1.0);
    }

    #[test]
    fn a_paused_clock_keeps_game_time_moving() {
        let mut clock = WorldClock { paused: true, ..WorldClock::default() };
        clock.tick(true);
        assert_eq!(clock.game_time, 1, "gameTime always advances");
        assert_eq!(clock.day_time, 0, "paused dayTime is frozen");
        assert_eq!(clock.network_rate(), 0.0);
    }

    #[test]
    fn fractional_rates_accumulate_without_losing_ticks() {
        // rate = 0.25 是二进制精确值：10 tick 后 2 个整 tick + 0.5 余数。
        let mut clock = WorldClock { rate: 0.25, ..WorldClock::default() };
        for _ in 0..10 {
            clock.tick(true);
        }
        assert_eq!(clock.day_time, 2, "0.25 * 10 = 2.5 -> two whole ticks");
        assert_eq!(clock.partial_tick, 0.5);
        assert_eq!(clock.network_rate(), 0.25);

        // 非整除速率在多个 tick 内不丢余数、也不重复。
        let mut clock = WorldClock { rate: 0.3f32, ..WorldClock::default() };
        for _ in 0..10 {
            clock.tick(true);
        }
        assert_eq!(clock.day_time, 3, "three whole ticks, none lost or doubled");
        assert!(
            clock.partial_tick > 0.0 && clock.partial_tick < 1.0,
            "the fractional remainder stays in (0, 1): {}",
            clock.partial_tick
        );
    }

    #[test]
    fn an_extreme_rate_cannot_overflow_the_total() {
        let mut clock = WorldClock {
            day_time: i64::MAX - 1,
            rate: 1000.0,
            ..WorldClock::default()
        };
        clock.tick(true);
        assert!(clock.day_time <= i64::MAX, "饱和而不是 panic");
        assert_eq!(clock.game_time, 1);
    }

    #[test]
    fn phase_wraps_at_24000() {
        let clock = WorldClock { game_time: 0, day_time: 24000 + 6000, ..WorldClock::default() };
        assert_eq!(clock.phase(), 6000);
    }

    #[test]
    fn time_set_and_add_are_absolute_like_native() {
        let mut clock = WorldClock { game_time: 0, day_time: 24000 + 100, ..WorldClock::default() };
        // `/time set 1000`：原生写绝对 `totalTicks`，不是"当前周期内保留余数"。
        clock.set_total_ticks(1000);
        assert_eq!(clock.day_time, 1000);
        assert_eq!(clock.partial_tick, 0.0, "set 清零余数");
        // `/time add`：绝对累加。
        clock.add_ticks(500);
        assert_eq!(clock.day_time, 1500);
        clock.add_ticks(-10_000);
        assert_eq!(clock.day_time, 0, "累加不会变成负数");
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
        let night = |phase: i64| WorldClock { game_time: 0, day_time: phase, ..WorldClock::default() }.is_night();
        assert!(!night(0), "sunrise is day");
        assert!(!night(6000), "noon is day");
        assert!(!night(12000), "sunset is still day");
        assert!(night(13000), "night starts at 13000");
        assert!(night(18000), "midnight is night");
        assert!(!night(23000), "sunrise ends the night");
    }

    #[test]
    fn sky_darken_is_bright_at_noon_and_dark_at_midnight() {
        let dark = |phase: i64| WorldClock { game_time: 0, day_time: phase, ..WorldClock::default() }.sky_darken();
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
        let bytes = encode_set_time(99, Some((24000 + 13000, 0.25, 1.0)));
        assert_eq!(i64::from_be_bytes(bytes[..8].try_into().unwrap()), 99);
        assert_eq!(bytes[8], 1, "one clock entry");
        assert_eq!(bytes[9], OVERWORLD_CLOCK_ID as u8);
        let mut off = 10;
        let total = crate::protocol::read_varint64(&bytes, &mut off) as i64;
        assert_eq!(total, 24000 + 13000);
        // varint(37000) = 0xA8 0xA1 0x02 -> 3 bytes
        assert_eq!(off, 13);
        assert_eq!(f32::from_be_bytes(bytes[13..17].try_into().unwrap()), 0.25);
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
    fn weather_levels_ramp_without_a_redundant_toggle() {
        // 新世界第一次 tick：两个计时器都是 0，按区间重采样且不翻转，level 不变。
        let mut weather = Weather::default();
        let events = weather.tick(true, mid_roll);
        assert!(!weather.raining && !weather.thundering);
        assert!(weather.rain_time >= RAIN_DELAY_MIN && weather.rain_time <= RAIN_DELAY_MAX);
        assert!(events.is_empty(), "clear level changes nothing");

        // `/weather rain` 直接写 `WeatherData`；level 从 0 开始爬，所以先只发
        // RAIN_LEVEL_CHANGE，等越过 0.2 才发 START_RAINING。
        let mut weather = Weather::default();
        weather.set(0, RAIN_DURATION_MIN, true, true);
        let mut events = weather.tick(true, mid_roll);
        assert!(weather.raining && weather.thundering);
        assert_eq!(events, vec![(7, 0.01), (8, 0.01)], "ramping only, no START_RAINING yet");
        assert!(!weather.is_raining(), "level 0.01 is below the 0.2 threshold");

        let mut starts = 0;
        for _ in 0..140 {
            let events = weather.tick(true, mid_roll);
            let start = events.iter().any(|(id, _)| *id == 1);
            if start {
                starts += 1;
                // 翻转事件之后紧跟 level 事件，且 level 已越过阈值。
                assert!(weather.is_raining());
                assert!(events.len() >= 3, "toggle is followed by both level events");
            }
        }
        assert_eq!(starts, 1, "START_RAINING is sent exactly once for one transition");
        assert_eq!(weather.rain_level, 1.0, "the level clamps at 1.0");
        assert_eq!(weather.thunder_level, 1.0);
    }

    #[test]
    fn stop_raining_fires_once_after_the_level_drops_below_the_threshold() {
        let mut weather = Weather {
            raining: false,
            thundering: false,
            rain_level: 1.0,
            thunder_level: 1.0,
            rain_time: RAIN_DELAY_MAX,
            thunder_time: THUNDER_DELAY_MAX,
            ..Weather::default()
        };
        assert!(weather.is_raining(), "level 1.0 is raining");
        let mut stops = 0;
        for _ in 0..200 {
            let events = weather.tick(true, |_min, _max| RAIN_DELAY_MAX);
            if events.iter().any(|(id, _)| *id == 2) {
                stops += 1;
                assert!(!weather.is_raining(), "STOP_RAINING means the level is at/below 0.2");
                assert!(weather.rain_level <= RAIN_LEVEL_THRESHOLD + 1e-6);
                assert!(weather.rain_level > RAIN_LEVEL_THRESHOLD - 0.02, "and it just crossed");
            }
        }
        assert_eq!(stops, 1, "STOP_RAINING is sent exactly once");
        assert_eq!(weather.rain_level, 0.0, "the level bottoms out at 0.0");
    }

    #[test]
    fn clear_weather_time_counts_down_and_suppresses_rain() {
        let mut weather = Weather {
            clear_weather_time: 3,
            raining: true,
            thundering: true,
            rain_level: 1.0,
            thunder_level: 1.0,
            ..Weather::default()
        };
        let events = weather.tick(true, mid_roll);
        assert!(!weather.raining && !weather.thundering, "clear suppresses rain");
        assert!(
            events.iter().all(|(id, _)| *id != 2),
            "level is still above 0.2 after one step, so no STOP_RAINING yet: {events:?}"
        );
        assert_eq!(weather.clear_weather_time, 2, "the timer counts down one per tick");
        // While the timer is still positive the state stays suppressed and the
        // level keeps falling; no toggle events until it crosses the threshold.
        let events = weather.tick(true, mid_roll);
        assert_eq!(events, vec![(7, 0.98), (8, 0.98)]);
        assert_eq!(weather.clear_weather_time, 1);
        weather.tick(true, mid_roll);
        assert_eq!(weather.clear_weather_time, 0);
        // `advanceWeatherCycle` parks the timers at 0/1 while clearing, so the
        // first tick after expiry flips straight back to raining. The flipped
        // timer lands on 0, exactly like Java (`rainTime = rainTime2 - 1`), and
        // the duration is sampled on the following tick.
        let events = weather.tick(true, mid_roll);
        assert!(weather.raining && weather.thundering, "rain resumes after the clear window");
        assert_eq!(weather.rain_time, 0, "the flipped timer lands on zero, not a duration");
        assert_eq!(weather.thunder_time, 0);
        // The level never left the [0,1] range, so no START_RAINING is needed;
        // the ramp just turns around.
        assert!(events.iter().all(|(id, _)| *id != 1), "{events:?}");
        assert!(events.iter().all(|(id, _)| *id != 2), "{events:?}");
        weather.tick(true, mid_roll);
        assert!(weather.rain_time >= RAIN_DURATION_MIN && weather.rain_time <= RAIN_DURATION_MAX);
        assert!(weather.thunder_time >= THUNDER_DURATION_MIN
            && weather.thunder_time <= THUNDER_DURATION_MAX);
    }

    #[test]
    fn set_weather_writes_the_native_timer_pair_without_events() {
        let mut weather = Weather::default();
        let events = weather.set(900, 120, true, true);
        assert!(events.is_empty(), "the command only writes the saved data");
        assert_eq!(weather.clear_weather_time, 900);
        assert_eq!(weather.rain_time, 120);
        assert_eq!(weather.thunder_time, 120, "thunder_time mirrors rain_time");
        assert!(weather.raining && weather.thundering);
        // clear_weather_time is positive, so the next tick clears the state again
        // and only ramps the levels down (they are already at 0).
        let events = weather.tick(true, mid_roll);
        assert!(!weather.raining && !weather.thundering);
        assert!(events.is_empty(), "level 0 cannot change");
    }

    #[test]
    fn resample_ranges_are_closed_and_use_the_roll() {
        // `roll` 返回闭区间 `[min, max]` 内的最终取值，两个端点都可取到。
        let mut weather = Weather::default();
        weather.tick(true, |min, _max| min);
        assert_eq!(weather.rain_time, RAIN_DELAY_MIN);
        assert_eq!(weather.thunder_time, THUNDER_DELAY_MIN);

        let mut weather = Weather::default();
        weather.tick(true, |_min, max| max);
        assert_eq!(weather.rain_time, RAIN_DELAY_MAX);
        assert_eq!(weather.thunder_time, THUNDER_DELAY_MAX);

        // raining/thundering 时取 duration 区间。
        let mut weather = Weather { raining: true, thundering: true, ..Weather::default() };
        weather.tick(true, mid_roll);
        assert!(weather.rain_time >= RAIN_DURATION_MIN && weather.rain_time <= RAIN_DURATION_MAX);
        assert!(weather.thunder_time >= THUNDER_DURATION_MIN
            && weather.thunder_time <= THUNDER_DURATION_MAX);
    }

    #[test]
    fn seeded_weather_sampling_is_bounded_and_varies() {
        let mut seed = 0x5DEE_CE66_D000_0000u64;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..64 {
            seed = next_seed(seed);
            let value = uniform_draw(seed, RAIN_DELAY_MIN, RAIN_DELAY_MAX);
            assert!((RAIN_DELAY_MIN..=RAIN_DELAY_MAX).contains(&value), "in range");
            seen.insert(value);
        }
        assert!(seen.len() > 1, "the seed must actually advance");
        // The closed interval endpoints are reachable.
        assert_eq!(uniform_draw(0, 5, 5), 5, "a single-value range stays that value");
    }

    #[test]
    fn join_weather_packets_match_native_send_level_info() {
        // 晴天不发任何包。
        assert!(join_weather_events(false, 0.0, 0.0).is_empty());
        // 下雨发 START_RAINING，再发平滑后的 rain 与 thunder level。
        assert_eq!(
            join_weather_events(true, 0.7, 0.2),
            vec![(1, 0.0), (7, 0.7), (8, 0.2)]
        );
        for (event, param) in join_weather_events(true, 1.0, 1.0) {
            assert_eq!(encode_game_event(event, param).len(), 5);
        }
    }

    #[test]
    fn named_time_matches_the_vanilla_command() {
        assert_eq!(named_time("day"), Some(1000));
        assert_eq!(named_time("noon"), Some(TIME_NOON));
        assert_eq!(named_time("night"), Some(TIME_NIGHT));
        assert_eq!(named_time("midnight"), Some(TIME_MIDNIGHT));
        assert_eq!(named_time("nope"), None);
    }

    #[test]
    fn time_argument_parses_ticks_and_seconds_like_vanilla() {
        assert_eq!(parse_time_ticks("1000").unwrap(), 1000);
        assert_eq!(parse_time_ticks("1000t").unwrap(), 1000);
        assert_eq!(parse_time_ticks("50s").unwrap(), 1000, "one second is 20 ticks");
        assert_eq!(parse_time_ticks(" 12s ").unwrap(), 240);
        assert_eq!(parse_time_ticks("2.5t").unwrap(), 3, "rounded half away from zero");
        assert!(parse_time_ticks("-5").is_err());
        assert!(parse_time_ticks("100m").is_err(), "minutes are not a vanilla unit");
        assert!(parse_time_ticks("abc").is_err());
        assert_eq!(wrap_time(24000 + 13000), 13000);
        assert_eq!(wrap_time(-1), TICKS_PER_DAY - 1);
    }
}
