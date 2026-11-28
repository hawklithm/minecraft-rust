//! E73 — player vitals: health / food / experience / game mode (+ abilities).
//!
//! 这是 M1-1（玩家状态基座）。此前服务端没有任何玩家状态：`CB set_health`
//! (95)、`set_experience` (94)、`player_abilities` (59) 都没有编码器，玩家
//! 永远停在"客户端默认值"上。本模块把状态与三个包补齐，并把状态写进
//! `playerdata/<name>.dat`（E72 只存了物品栏）。
//!
//! Vanilla reference points（`work/jadx-out/sources`，26.3）：
//!  - `ClientboundSetHealthPacket#write` = `float health` + `varint food` +
//!    `float saturation`（`ClientboundSetHealthPacket.java:36-40`）。
//!  - `ClientboundSetExperiencePacket#write` = `float experienceProgress` +
//!    `varint experienceLevel` + `varint totalExperience`。**注意写序与构造参数
//!    序不同**：构造是 `(progress, total, level)`，线序是
//!    `(progress, level, total)`（`ClientboundSetExperiencePacket.java:31-36`）。
//!  - `ClientboundPlayerAbilitiesPacket#write` = `byte` 位域（1 invulnerable |
//!    2 flying | 4 canFly | 8 instabuild）+ `float flyingSpeed` +
//!    `float walkingSpeed`（`ClientboundPlayerAbilitiesPacket.java:46-63`）。
//!  - `Abilities` 默认值：四个 flag 全 false、`mayBuild = true`、
//!    `flyingSpeed = 0.05f`、`walkingSpeed = 0.1f`（`Abilities.java:12-25`）。
//!  - `FoodData` 默认：`foodLevel = 20`、`saturationLevel = 5.0f`、
//!    `exhaustionLevel = 0`、`tickTimer = 0`（`FoodData.java:13-18`）。
//!  - 存档键（`Player#addAdditionalSaveData` + `LivingEntity` + `FoodData`）：
//!    `Health`(float)、`AbsorptionAmount`(float)、`HurtTime`(short)、
//!    `DeathTime`(short)、`foodLevel`(int)、`foodTickTimer`(int)、
//!    `foodSaturationLevel`(float)、`foodExhaustionLevel`(float)、
//!    `XpP`(float)、`XpLevel`(int)、`XpTotal`(int)、`XpSeed`(int)、
//!    `Score`(int)、`playerGameType`(int)。
//!  - 升级曲线 `Player#getXpNeededForNextLevel`：`>=30 → 112+(lv-30)*9`、
//!    `>=15 → 37+(lv-15)*5`、否则 `7+lv*2`（`Player.java`）。
//!  - `Player#giveExperiencePoints` 的进位/借位循环（`Player.java`）。
//!
//! **有界声明**：本模块只做状态与同步；伤害管线（无敌帧、护甲、击退、死亡屏）
//! 属 M1-2；饥饿的自然消耗（`FoodData#tick`）需要 `difficulty` 与回血规则，
//! 属 M1-2/M1-3。当前 `exhaustion` 只存不用，`food` 只由命令改写。

use crate::protocol as p;

/// `Player.MAX_HEALTH` / `Attributes.MAX_HEALTH` 默认值。
pub const MAX_HEALTH: f32 = 20.0;
/// `FoodData` 的 `foodLevel` 上限（`FoodConstants.MAX_FOOD`）。
pub const MAX_FOOD: i32 = 20;
/// `FoodData` 的初始饱和度（`FoodData.java:16`）。
pub const DEFAULT_SATURATION: f32 = 5.0;
/// `Abilities.DEFAULT_*_SPEED`（`Abilities.java:17-18`）。
pub const DEFAULT_FLYING_SPEED: f32 = 0.05;
pub const DEFAULT_WALKING_SPEED: f32 = 0.1;

/// `GameType`（`world/level/GameType.java`）：`id` 就是登录包与
/// `playerGameType` 用的序数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GameMode {
    #[default]
    Survival,
    Creative,
    Adventure,
    Spectator,
}

impl GameMode {
    pub fn id(self) -> u8 {
        match self {
            GameMode::Survival => 0,
            GameMode::Creative => 1,
            GameMode::Adventure => 2,
            GameMode::Spectator => 3,
        }
    }

    /// `GameType.byId`：越界返回 `None`（原版 `byId` 越界抛异常前先 `byNullableId`）。
    pub fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(GameMode::Survival),
            1 => Some(GameMode::Creative),
            2 => Some(GameMode::Adventure),
            3 => Some(GameMode::Spectator),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            GameMode::Survival => "survival",
            GameMode::Creative => "creative",
            GameMode::Adventure => "adventure",
            GameMode::Spectator => "spectator",
        }
    }

    /// `server.properties` `gamemode` accepts the lower-case name or the numeric
    /// id (`GameType.byName` / `byId`).  Unknown values return `None` so the
    /// caller can fall back rather than silently choosing a mode.
    pub fn from_property(value: &str) -> Option<Self> {
        let text = value.trim();
        if let Ok(id) = text.parse::<u8>() {
            return Self::from_id(id);
        }
        match text.to_ascii_lowercase().as_str() {
            "survival" => Some(GameMode::Survival),
            "creative" => Some(GameMode::Creative),
            "adventure" => Some(GameMode::Adventure),
            "spectator" => Some(GameMode::Spectator),
            _ => None,
        }
    }

    /// `GameType#updatePlayerAbilities`：创造开放建造/飞行，旁观强制飞行，
    /// 冒险与旁观都因 `isBlockPlacingRestricted` 关闭 `mayBuild`。
    /// 来源：`GameType.java` 的 `updatePlayerAbilities(Abilities)`。
    pub fn abilities(self) -> Abilities {
        match self {
            GameMode::Survival => Abilities::default(),
            GameMode::Creative => Abilities {
                invulnerable: true,
                may_fly: true,
                instabuild: true,
                ..Abilities::default()
            },
            GameMode::Adventure => Abilities {
                may_build: false,
                ..Abilities::default()
            },
            GameMode::Spectator => Abilities {
                invulnerable: true,
                flying: true,
                may_fly: true,
                may_build: false,
                ..Abilities::default()
            },
        }
    }
}

/// `Abilities`（`Abilities.java`）。`may_build` 不上线（`player_abilities`
/// 只带 4 个 flag），但存档与 `blockActionRestricted` 要用。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Abilities {
    pub invulnerable: bool,
    pub flying: bool,
    pub may_fly: bool,
    pub instabuild: bool,
    pub may_build: bool,
    pub flying_speed: f32,
    pub walking_speed: f32,
}

impl Default for Abilities {
    fn default() -> Self {
        Abilities {
            invulnerable: false,
            flying: false,
            may_fly: false,
            instabuild: false,
            may_build: true,
            flying_speed: DEFAULT_FLYING_SPEED,
            walking_speed: DEFAULT_WALKING_SPEED,
        }
    }
}

impl Abilities {
    /// 包里的位域（`ClientboundPlayerAbilitiesPacket.java:46-63`）。
    pub fn flags(&self) -> u8 {
        let mut bits = 0u8;
        if self.invulnerable {
            bits |= 1;
        }
        if self.flying {
            bits |= 2;
        }
        if self.may_fly {
            bits |= 4;
        }
        if self.instabuild {
            bits |= 8;
        }
        bits
    }
}

/// 一个玩家的生命/饥饿/经验/游戏模式 + E74 的伤害计时器。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vitals {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    pub exhaustion: f32,
    pub xp_progress: f32,
    pub xp_level: i32,
    pub xp_total: i32,
    pub game_mode: GameMode,
    /// Runtime `Abilities.Packed` state. GameType transitions update these flags;
    /// ordinary ability requests (for example SB40) can update `flying` directly.
    pub abilities: Abilities,
    /// `Attributes.MOVEMENT_SPEED` base. Packed `walkSpeed` initializes this on
    /// load; `ServerPlayer.restoreFrom` copies the old attribute base on respawn.
    pub movement_speed_base: f64,
    /// `AbsorptionAmount`（E74）：吸收伤害扣完才扣血。
    pub absorption: f32,
    /// `damageCooldownTime`（E74）：受击后 20 tick，>10 时只结算增量。
    pub damage_cooldown: f32,
    /// `hurtTime` / `hurtDuration`（E74）：受击动画计时器，10 tick。
    pub hurt_time: i32,
    pub hurt_duration: i32,
    /// `lastHurt`（E74）：冷却窗口内用来的增量比较基准。
    pub last_hurt: f32,
    /// `FoodData.tickTimer`（E75→M1-5）：自然回血/饿伤的 10 或 80 tick 计时器。
    /// 存档键 `foodTickTimer`。
    pub food_tick_timer: i32,
}

impl Default for Vitals {
    fn default() -> Self {
        Vitals {
            health: MAX_HEALTH,
            food: MAX_FOOD,
            saturation: DEFAULT_SATURATION,
            exhaustion: 0.0,
            xp_progress: 0.0,
            xp_level: 0,
            xp_total: 0,
            game_mode: GameMode::Survival,
            abilities: Abilities::default(),
            movement_speed_base: f64::from(DEFAULT_WALKING_SPEED),
            absorption: 0.0,
            damage_cooldown: 0.0,
            hurt_time: 0,
            hurt_duration: 10,
            last_hurt: 0.0,
            food_tick_timer: 0,
        }
    }
}

impl Vitals {
    /// 客户端对一个新玩家的**内置默认值**与本结构完全相同（血量 20、饥饿 20、
    /// 饱和度 5、经验 0/0/0、生存模式、无 ability flag）。
    ///
    /// 用来决定"进服是否要补发 95/94/59"：默认值不发，保持与 E66/E72 同一套
    /// 「变化才发」约定，让既有探针的 join 字节序列不变。原版是无条件发送，
    /// 但两条路径在客户端上等价（默认值覆盖默认值）。
    pub fn is_client_default(&self) -> bool {
        // 只看 CB 59/95/94 真正承载的字段：吸收值走实体元数据（CB 90），
        // 伤害计时器是瞬态——它们都不该触发进服补包。
        let default = Vitals::default();
        self.health == default.health
            && self.food == default.food
            && self.saturation == default.saturation
            && self.xp_progress == default.xp_progress
            && self.xp_level == default.xp_level
            && self.xp_total == default.xp_total
            && self.abilities() == default.abilities()
    }

    /// E74: 每 tick 递减伤害计时器（`LivingEntity.tick` 的 `hurtTime--` 与
    /// `ServerPlayer` 的 `damageCooldownTime--`）。
    pub fn tick_timers(&mut self) {
        if self.hurt_time > 0 {
            self.hurt_time -= 1;
        }
        if self.damage_cooldown > 0.0 {
            self.damage_cooldown = (self.damage_cooldown - 1.0).max(0.0);
        }
    }

    pub fn abilities(&self) -> Abilities {
        self.abilities
    }

    pub fn is_dead(&self) -> bool {
        self.health <= 0.0
    }

    /// `Player#hurt` 的最小子集：无敌模式（创造/旁观）免疫，其余直接扣血。
    /// 返回**实际扣除**的血量（0 表示被免疫）。
    ///
    /// 完整管线（护甲/抗性/吸收/无敌帧/击退/死亡屏）在 M1-2 接
    /// `combat::damage_after_armor_and_resistance`。
    pub fn hurt(&mut self, amount: f32) -> f32 {
        if amount <= 0.0 || self.abilities().invulnerable || self.is_dead() {
            return 0.0;
        }
        let applied = amount.min(self.health);
        self.health = (self.health - applied).max(0.0);
        applied
    }

    pub fn heal(&mut self, amount: f32) -> f32 {
        if amount <= 0.0 {
            return 0.0;
        }
        let applied = amount.min(MAX_HEALTH - self.health).max(0.0);
        self.health += applied;
        applied
    }

    pub fn set_game_mode(&mut self, mode: GameMode) {
        let previous = self.abilities;
        let mut next = mode.abilities();
        if mode == GameMode::Creative {
            next.flying = previous.flying;
        }
        next.flying_speed = previous.flying_speed;
        next.walking_speed = previous.walking_speed;
        self.game_mode = mode;
        self.abilities = next;
    }

    /// `ServerPlayer.restoreFrom` creates default abilities, then reapplies the
    /// old player's game type. It does not copy the old ability speeds/flying bit.
    pub fn reset_abilities_for_respawn(&mut self) {
        let movement_speed_base = self.movement_speed_base;
        self.abilities = Abilities::default();
        self.set_game_mode(self.game_mode);
        self.movement_speed_base = movement_speed_base;
    }

    /// `Player#giveExperiencePoints`（`Player.java`）——含正负进位循环。
    pub fn give_experience_points(&mut self, points: i32) {
        if points == 0 {
            return;
        }
        self.xp_progress += points as f32 / xp_needed_for_next_level(self.xp_level) as f32;
        self.xp_total = (self.xp_total.saturating_add(points)).max(0);
        while self.xp_progress < 0.0 {
            let remaining = self.xp_progress * xp_needed_for_next_level(self.xp_level) as f32;
            if self.xp_level > 0 {
                self.xp_level -= 1;
                self.xp_progress =
                    1.0 + remaining / xp_needed_for_next_level(self.xp_level) as f32;
            } else {
                self.xp_level = 0;
                self.xp_progress = 0.0;
            }
        }
        while self.xp_progress >= 1.0 {
            self.xp_progress =
                (self.xp_progress - 1.0) * xp_needed_for_next_level(self.xp_level) as f32;
            self.xp_level += 1;
            self.xp_progress /= xp_needed_for_next_level(self.xp_level) as f32;
        }
    }
}

/// `Player#getXpNeededForNextLevel` 三档曲线。
pub fn xp_needed_for_next_level(level: i32) -> i32 {
    if level >= 30 {
        112 + (level - 30) * 9
    } else if level >= 15 {
        37 + (level - 15) * 5
    } else {
        7 + level * 2
    }
}

fn write_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// CB 95 `set_health`：`[f32 health][varint food][f32 saturation]`。
pub fn encode_set_health(vitals: &Vitals) -> Vec<u8> {
    let mut out = Vec::new();
    write_f32(&mut out, vitals.health);
    p::write_varint(&mut out, vitals.food.max(0) as u32);
    write_f32(&mut out, vitals.saturation);
    out
}

/// CB 94 `set_experience`：`[f32 progress][varint level][varint total]`。
///
/// 线序是 `progress, level, total`；构造参数序是 `progress, total, level`，
/// 别按构造顺序写（`ClientboundSetExperiencePacket.java:31-36`）。
pub fn encode_set_experience(vitals: &Vitals) -> Vec<u8> {
    let mut out = Vec::new();
    write_f32(&mut out, vitals.xp_progress);
    p::write_varint(&mut out, vitals.xp_level.max(0) as u32);
    p::write_varint(&mut out, vitals.xp_total.max(0) as u32);
    out
}

/// CB 59 `player_abilities`：`[u8 flags][f32 flyingSpeed][f32 walkingSpeed]`。
pub fn encode_player_abilities(vitals: &Vitals) -> Vec<u8> {
    let abilities = vitals.abilities();
    let mut out = Vec::new();
    out.push(abilities.flags());
    write_f32(&mut out, abilities.flying_speed);
    write_f32(&mut out, abilities.walking_speed);
    out
}

/// 只发**变化的**包。原版也是分开调用的：`ServerPlayer#onUpdateAbilities`
/// 发 59，`refreshFoodAndHealth` 之类发 95，`giveExperiencePoints` 之后发 94。
/// 这样一次 `hurt` 不会顺带重发经验与 abilities。
pub fn changed_packets(previous: &Vitals, current: &Vitals) -> Vec<(u32, Vec<u8>)> {
    let mut out = Vec::new();
    let prev_abilities = previous.abilities();
    let cur_abilities = current.abilities();
        if prev_abilities != cur_abilities {
        out.push((crate::game_packets_data::CB_PLAYER_ABILITIES, encode_player_abilities(current)));
    }
    if previous.health != current.health
        || previous.food != current.food
        || previous.saturation != current.saturation
    {
        out.push((crate::game_packets_data::CB_SET_HEALTH, encode_set_health(current)));
    }
    if previous.xp_progress != current.xp_progress
        || previous.xp_level != current.xp_level
        || previous.xp_total != current.xp_total
    {
        out.push((crate::game_packets_data::CB_SET_EXPERIENCE, encode_set_experience(current)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vitals_in_mode(mode: GameMode) -> Vitals {
        let mut vitals = Vitals::default();
        vitals.set_game_mode(mode);
        vitals
    }

    fn f32_at(bytes: &[u8], off: usize) -> f32 {
        f32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    }

    #[test]
    fn set_health_layout_is_float_varint_float() {
        let vitals = Vitals { health: 13.5, food: 17, saturation: 2.5, ..Vitals::default() };
        let bytes = encode_set_health(&vitals);
        assert_eq!(bytes.len(), 4 + 1 + 4);
        assert_eq!(f32_at(&bytes, 0), 13.5);
        assert_eq!(bytes[4], 17);
        assert_eq!(f32_at(&bytes, 5), 2.5);
    }

    #[test]
    fn set_experience_writes_progress_then_level_then_total() {
        // 反例保护：progress 0.25 / level 7 / total 120
        let vitals = Vitals { xp_progress: 0.25, xp_level: 7, xp_total: 120, ..Vitals::default() };
        let bytes = encode_set_experience(&vitals);
        assert_eq!(f32_at(&bytes, 0), 0.25);
        assert_eq!(bytes[4], 7); // level 先于 total
        assert_eq!(bytes[5], 120);
        assert_eq!(bytes.len(), 6);
    }

    #[test]
    fn abilities_bitfield_matches_vanilla_flags() {
        let survival = Vitals::default();
        assert_eq!(encode_player_abilities(&survival)[0], 0);

        let creative = vitals_in_mode(GameMode::Creative);
        // invulnerable(1) | canFly(4) | instabuild(8) = 13，flying 仍是 false
        assert_eq!(encode_player_abilities(&creative)[0], 13);

        let spectator = vitals_in_mode(GameMode::Spectator);
        // invulnerable(1) | flying(2) | canFly(4) = 7
        assert_eq!(encode_player_abilities(&spectator)[0], 7);
        assert!(!spectator.abilities().may_build, "spectator cannot build");
        assert!(!GameMode::Adventure.abilities().may_build, "adventure is block-placement restricted");
    }

    #[test]
    fn native_game_type_updates_flags_and_preserves_creative_flying_and_speeds() {
        let mut vitals = Vitals::default();
        vitals.abilities.flying_speed = 0.08;
        vitals.abilities.walking_speed = 0.12;
        vitals.set_game_mode(GameMode::Creative);
        assert!(vitals.abilities.invulnerable && vitals.abilities.may_fly && vitals.abilities.instabuild);
        assert!(!vitals.abilities.flying);

        vitals.abilities.flying = true;
        vitals.set_game_mode(GameMode::Creative);
        assert!(vitals.abilities.flying, "Native Creative update preserves the flying bit");
        assert_eq!(vitals.abilities.flying_speed, 0.08);
        assert_eq!(vitals.abilities.walking_speed, 0.12);

        vitals.set_game_mode(GameMode::Spectator);
        assert!(vitals.abilities.invulnerable && vitals.abilities.may_fly && vitals.abilities.flying);
        assert!(!vitals.abilities.instabuild && !vitals.abilities.may_build);

        vitals.set_game_mode(GameMode::Adventure);
        assert!(!vitals.abilities.invulnerable && !vitals.abilities.may_fly && !vitals.abilities.flying);
        assert!(!vitals.abilities.instabuild && !vitals.abilities.may_build);
        vitals.set_game_mode(GameMode::Survival);
        assert!(vitals.abilities.may_build);
    }

    #[test]
    fn abilities_packet_carries_both_speeds() {
        let bytes = encode_player_abilities(&Vitals::default());
        assert_eq!(bytes.len(), 9);
        assert_eq!(f32_at(&bytes, 1), DEFAULT_FLYING_SPEED);
        assert_eq!(f32_at(&bytes, 5), DEFAULT_WALKING_SPEED);
    }

    #[test]
    fn fresh_player_is_client_default_so_join_stays_silent() {
        assert!(Vitals::default().is_client_default());
        assert!(!Vitals { health: 19.0, ..Vitals::default() }.is_client_default());
        assert!(!Vitals { xp_total: 1, ..Vitals::default() }.is_client_default());
        assert!(
            !vitals_in_mode(GameMode::Creative).is_client_default()
        );
    }

    #[test]
    fn creative_and_spectator_ignore_damage() {
        let mut creative = vitals_in_mode(GameMode::Creative);
        assert_eq!(creative.hurt(5.0), 0.0);
        assert_eq!(creative.health, MAX_HEALTH);

        let mut survival = Vitals::default();
        assert_eq!(survival.hurt(5.0), 5.0);
        assert_eq!(survival.health, 15.0);
        // 过量伤害被夹到当前血量，不会变负
        assert_eq!(survival.hurt(99.0), 15.0);
        assert_eq!(survival.health, 0.0);
        assert!(survival.is_dead());
        assert_eq!(survival.hurt(1.0), 0.0, "dead players take no more damage");
    }

    #[test]
    fn heal_stops_at_max_health() {
        let mut vitals = Vitals { health: 18.0, ..Vitals::default() };
        assert_eq!(vitals.heal(5.0), 2.0);
        assert_eq!(vitals.health, MAX_HEALTH);
        assert_eq!(vitals.heal(1.0), 0.0);
    }

    #[test]
    fn xp_curve_matches_vanilla_three_branches() {
        assert_eq!(xp_needed_for_next_level(0), 7);
        assert_eq!(xp_needed_for_next_level(14), 35);
        assert_eq!(xp_needed_for_next_level(15), 37);
        assert_eq!(xp_needed_for_next_level(29), 107);
        assert_eq!(xp_needed_for_next_level(30), 112);
        assert_eq!(xp_needed_for_next_level(31), 121);
    }

    #[test]
    fn xp_points_roll_over_levels() {
        let mut vitals = Vitals::default();
        vitals.give_experience_points(7); // 恰好升 1 级
        assert_eq!(vitals.xp_level, 1);
        assert_eq!(vitals.xp_progress, 0.0);
        assert_eq!(vitals.xp_total, 7);

        // 再给 4 点：level 1 需要 9 点，进度 4/9
        vitals.give_experience_points(4);
        assert_eq!(vitals.xp_level, 1);
        assert!((vitals.xp_progress - 4.0 / 9.0).abs() < 1e-6);

        // 负经验要能借位回退
        vitals.give_experience_points(-9);
        assert_eq!(vitals.xp_level, 0);
        assert_eq!(vitals.xp_total, 2);
    }

    #[test]
    fn changed_packets_send_only_what_moved() {
        let fresh = Vitals::default();

        // health only
        let hurt = Vitals { health: 15.0, ..fresh };
        let packets = changed_packets(&fresh, &hurt);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].0, crate::game_packets_data::CB_SET_HEALTH);

        // experience only
        let xp = Vitals { xp_total: 7, xp_level: 1, ..fresh };
        let packets = changed_packets(&fresh, &xp);
        assert_eq!(packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                   vec![crate::game_packets_data::CB_SET_EXPERIENCE]);

        // game mode only → abilities, and nothing else
        let mut creative = fresh;
        creative.set_game_mode(GameMode::Creative);
        let packets = changed_packets(&fresh, &creative);
        assert_eq!(packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                   vec![crate::game_packets_data::CB_PLAYER_ABILITIES]);

        // nothing moved → no packets at all
        assert!(changed_packets(&fresh, &fresh).is_empty());
        assert!(changed_packets(&hurt, &hurt).is_empty());

        // all three moved → abilities first, then health, then experience
        let mut everything = fresh;
        everything.health = 3.0;
        everything.xp_total = 9;
        everything.set_game_mode(GameMode::Creative);
        let ids: Vec<u32> = changed_packets(&fresh, &everything).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, vec![
            crate::game_packets_data::CB_PLAYER_ABILITIES,
            crate::game_packets_data::CB_SET_HEALTH,
            crate::game_packets_data::CB_SET_EXPERIENCE,
        ]);
    }

    #[test]
    fn game_mode_round_trips_through_id() {
        for mode in [GameMode::Survival, GameMode::Creative, GameMode::Adventure, GameMode::Spectator] {
            assert_eq!(GameMode::from_id(mode.id()), Some(mode));
        }
        assert_eq!(GameMode::from_id(4), None);
    }

    /// R03.1: `server.properties` `gamemode` accepts the lower-case name or the
    /// numeric id, and anything else must be `None` so the caller can fall back
    /// instead of silently choosing a mode.
    #[test]
    fn game_mode_property_accepts_names_and_ids_and_rejects_junk() {
        for mode in [GameMode::Survival, GameMode::Creative, GameMode::Adventure, GameMode::Spectator] {
            assert_eq!(GameMode::from_property(mode.name()), Some(mode));
            // The numeric form is also valid in server.properties.
            assert_eq!(GameMode::from_property(&mode.id().to_string()), Some(mode));
            // Mixed case and surrounding whitespace are tolerated.
            assert_eq!(
                GameMode::from_property(&format!("  {}  ", mode.name().to_uppercase())),
                Some(mode)
            );
        }
        for junk in ["", "  ", "creativee", "4", "-1", "hardcore", "null"] {
            assert_eq!(GameMode::from_property(junk), None, "must reject {junk:?}");
        }
    }
}
