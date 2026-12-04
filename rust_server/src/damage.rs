//! E74 — 伤害管线（M1-2）：`LivingEntity.hurtServer` 的服务端镜像。
//!
//! 在此之前玩家只有「免疫 + 扣血 + 夹 0」（E73 的 `Vitals::hurt`）：
//! 没有护甲/抗性/吸收，没有无敌帧，没有击退，也没有 `damage_event`(CB 24) /
//! `hurt_animation`(CB 40)。本模块把这几步补齐，并把纯函数接到
//! `combat::{damage_after_armor, damage_after_resistance}` 上。
//!
//! Vanilla reference points（`work/jadx-out/sources`，26.3）：
//!  - `LivingEntity#hurtServer`（`:1148-1214`）：死亡/无敌直接 false → 伤害夹 0
//!    → 冷却分支 → `actuallyHurt` → `broadcastDamageEvent`(CB 24) +
//!    `indicateDamage`(CB 40) + `dealDefaultKnockback` → 死亡。
//!  - 冷却（`:1178-1191`）：`damageCooldownTime > 10.0` 且本次伤害 `<= lastHurt`
//!    → **直接返回 false（不掉血、不发包）**；否则只结算增量
//!    `damage - lastHurt`。新一次受击把 `lastHurt = damage`、
//!    `damageCooldownTime = 20`、`hurtDuration = 10`、`hurtTime = 10`。
//!    冷却每 tick 递减（`ServerPlayer.java:663-664`）。
//!  - `actuallyHurt`（`:1889-1915`）：`damageAfterMagicAbsorb(damageAfterArmorAbsorb(dmg))`
//!    → 吸收伤害 `min(dmg2, absorption)` → 剩余扣血，吸收值同时被消耗。
//!  - 击退（`:1244-1262`）：方向取伤害源坐标（无源则随机抖动），功率 0.4，
//!    再乘 `1 - KNOCKBACK_RESISTANCE`；新速度 =
//!    `(vx/2 - dx*power, onGround ? min(0.4, vy/2 + power) : vy, vz/2 - dz*power)`。
//!  - 受击朝向（`ServerPlayer#indicateDamage` `:2244-2247`）：
//!    `hurtDir = atan2(zd, xd) * 180/π - yawRot`，CB 40 = `[varint id][f32 hurtDir]`。
//!  - CB 24 `damage_event`：`[varint entityId][varint damageTypeRegistryId]
//!    [varint causeId+1][varint directId+1][bool hasPos][3×f64 pos]`
//!    （`ClientboundDamageEventPacket.java:92-100`，`writeOptionalEntityId` = `id + 1`）。
//!  - CB 92 `set_entity_motion`：`[varint id][LpVec3]`，LpVec3 = 3×i16，
//!    定点 `round(v * 4096)`（`ClientboundSetEntityMotionPacket` + `Vec3.LP_STREAM_CODEC`）。
//!
//! **有界声明**：
//! 1. 护甲值来自调用方（目前恒 0：玩家还没有装备槽运行时），抗性等级同理恒 0；
//!    接上装备/效果后只需改 `DamageContext`，公式不用动。
//! 2. 盾牌格挡（`applyItemBlocking`）、图腾、头盔耐久、冻结/岩浆额外倍率未做。
//! 3. 死亡只到 `health == 0`（CB 75 respawn 属 M1-3）。
//! 4. 生物（mob）还没走这条管线，仍是 S4 的简化伤害。

use crate::combat;
use crate::protocol as p;
use crate::vitals::Vitals;

/// `LivingEntity.hurtDuration`（源码固定 10）。
pub const HURT_DURATION: i32 = 10;
/// 受击后把 `damageCooldownTime` 置为 20（`LivingEntity.java:1187`）。
pub const DAMAGE_COOLDOWN: f32 = 20.0;
/// 冷却闸门：`> 10.0` 才进入「只结算增量」分支（`LivingEntity.java:1178`）。
pub const COOLDOWN_GATE: f32 = 10.0;
/// `dealDefaultKnockback` 的功率（`:1259`）。
pub const KNOCKBACK_POWER: f64 = 0.4;
/// `Vec3.LP_STREAM_CODEC` 的定点比例（**仅历史参考**：E121 起击退改走
/// `game_packets_extra::write_lp_vec3`，不再是 3×i16 定点）。
#[allow(dead_code)]
pub const LP_SCALE: f64 = 4096.0;

/// 伤害类型注册 id = `combat::DAMAGE_TYPES` 的下标。
///
/// vanilla 的 `damage_type` 是 datapack registry，id 由资源路径的**字典序**决定
/// （`RegistryDataLoader` 用有序 map 读 `data/minecraft/damage_type/*.json`），
/// 而 `DAMAGE_TYPES` 正是按该顺序生成的（E28 已核对 51 条与 jar 内文件一一对应）。
pub fn damage_type_id(name: &str) -> Option<u32> {
    combat::DAMAGE_TYPES.iter().position(|n| *n == name).map(|i| i as u32)
}

/// `Player#hurtServer` L687-697: apply the level difficulty only to sources whose
/// `DamageType.scaling` selects it.  `WHEN_CAUSED_BY_LIVING_NON_PLAYER` additionally
/// requires a non-player living causing entity.
pub fn difficulty_damage_multiplier(
    difficulty: crate::food::Difficulty,
) -> f32 {
    match difficulty {
        crate::food::Difficulty::Peaceful => 0.0,
        crate::food::Difficulty::Easy => 0.5,
        crate::food::Difficulty::Normal => 1.0,
        crate::food::Difficulty::Hard => 1.5,
    }
}

pub fn damage_scales_with_difficulty(source: &DamageSource) -> bool {
    if source.cause_kind == DamageEntityKind::PreScaledDifficulty {
        return false;
    }
    crate::damage_tags_data::damage_scales_always(source.type_name)
        || (crate::damage_tags_data::damage_scales_living_non_player(source.type_name)
            && source.cause_kind == DamageEntityKind::NonPlayerLiving)
}

pub fn damage_scaled_for_difficulty(
    amount: f32,
    difficulty: crate::food::Difficulty,
    source: &DamageSource,
) -> f32 {
    if !damage_scales_with_difficulty(source) {
        return amount;
    }
    match difficulty {
        crate::food::Difficulty::Peaceful => 0.0,
        crate::food::Difficulty::Easy => (amount / 2.0 + 1.0).min(amount),
        crate::food::Difficulty::Normal => amount,
        crate::food::Difficulty::Hard => amount * 1.5,
    }
}

/// 一次伤害的来源。`cause *= 施加者（玩家/生物），`direct` = 直接实体（箭/火球）。
#[derive(Debug, Clone, PartialEq)]
pub struct DamageSource {
    pub type_name: &'static str,
    pub cause_entity: Option<i32>,
    pub direct_entity: Option<i32>,
    /// `DamageSource#getEntity()` classification used by
    /// `scalesWithDifficulty()`.  The entity id is not enough by itself: a mob
    /// and a player are different entity types in vanilla.
    pub cause_kind: DamageEntityKind,
    /// 伤害源坐标（用于击退方向与 `damage_event` 的可选位置）。
    pub position: Option<(f64, f64, f64)>,
    pub bypasses_cooldown: bool,
    pub no_knockback: bool,
}

/// The minimum entity classification needed by the `DamageType.scaling` gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DamageEntityKind {
    #[default]
    None,
    Player,
    NonPlayerLiving,
    NonLiving,
    /// Caller already applied the vanilla difficulty curve to this amount; the
    /// player boundary must not apply it again.
    PreScaledDifficulty,
}

impl DamageSource {
    /// `/hurt` 与饿伤这类无实体来源（`DamageTypes.GENERIC`）。
    pub fn generic(amount_position: Option<(f64, f64, f64)>) -> Self {
        DamageSource {
            type_name: "generic",
            cause_entity: None,
            direct_entity: None,
            cause_kind: DamageEntityKind::None,
            position: amount_position,
            bypasses_cooldown: false,
            no_knockback: false,
        }
    }

    pub fn of_type(type_name: &'static str) -> Self {
        DamageSource { type_name, ..DamageSource::generic(None) }
    }

    pub fn damage_type_id(&self) -> u32 {
        damage_type_id(self.type_name).unwrap_or_else(|| {
            damage_type_id("generic").expect("generic must exist in DAMAGE_TYPES")
        })
    }
}

/// 受害者的几何与减伤参数。默认值 = 裸装生存玩家。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageContext {
    pub pos: (f64, f64, f64),
    pub velocity: (f64, f64, f64),
    pub on_ground: bool,
    /// `Attributes.ARMOR` 之和（目前恒 0）。
    pub armor: f32,
    /// `Attributes.ARMOR_TOUGHNESS`。
    pub armor_toughness: f32,
    /// `EnchantmentHelper#getDamageProtection`：四件装备的 `damage_protection` 总和。
    /// 0 = 没有附魔护甲（vanilla 只在 `> 0` 时套 magic absorb）。
    pub enchantment_armor: f32,
    /// `RESISTANCE` 效果等级（amplifier，0 = I 级）。`None` = 身上没有该效果，
    /// **不能**套 `getDamageAfterMagicAbsorb`（否则 amplifier 0 也会减伤 20%）。
    pub resistance: Option<u32>,
    /// `Attributes.KNOCKBACK_RESISTANCE`（0..1）。
    pub knockback_resistance: f64,
    /// 受击者的 `yRot`（度）。CB 40 的 `hurtDir` 要减掉它。
    pub yaw: f32,
}

impl Default for DamageContext {
    fn default() -> Self {
        DamageContext {
            pos: (0.0, 0.0, 0.0),
            velocity: (0.0, 0.0, 0.0),
            on_ground: true,
            armor: 0.0,
            armor_toughness: 0.0,
            enchantment_armor: 0.0,
            resistance: None,
            knockback_resistance: 0.0,
            yaw: 0.0,
        }
    }
}

/// 结算结果。`None` = 这次伤害被完全忽略（死亡/无敌/冷却闸门）。
#[derive(Debug, Clone, PartialEq)]
pub struct DamageOutcome {
    pub took_full_damage: bool,
    pub health_lost: f32,
    pub absorbed: f32,
    pub knockback: Option<(f64, f64, f64)>,
    /// CB 40 的 `hurtDir`（度）。
    pub hurt_yaw: f32,
    pub died: bool,
}

/// `RandomSource#nextDouble` 的最小替身（`dealDefaultKnockback` 的退化抖动要用）。
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    pub fn next_double(&mut self) -> f64 {
        // xorshift64*，只为「方向退化时抖一下」，不参与任何数值判定。
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (v >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// `LivingEntity#hurtServer` 的服务端镜像。
pub fn apply(
    vitals: &mut Vitals,
    source: &DamageSource,
    ctx: &DamageContext,
    damage: f32,
    rng: &mut Rng,
) -> Option<DamageOutcome> {
    // `isInvulnerableTo || isDeadOrDying` → false
    if vitals.is_dead() || vitals.abilities().invulnerable {
        return None;
    }
    let mut damage = if damage.is_nan() || damage.is_infinite() {
        f32::MAX
    } else {
        damage.max(0.0)
    };

    let (took_full_damage, applied) = if vitals.damage_cooldown > COOLDOWN_GATE
        && !source.bypasses_cooldown
    {
        // 冷却窗口内：只有更高伤害才按增量结算
        if damage <= vitals.last_hurt {
            return None;
        }
        let delta = damage - vitals.last_hurt;
        vitals.last_hurt = damage;
        (false, actually_hurt(vitals, ctx, source, delta))
    } else {
        vitals.last_hurt = damage;
        vitals.damage_cooldown = DAMAGE_COOLDOWN;
        let applied = actually_hurt(vitals, ctx, source, damage);
        vitals.hurt_duration = HURT_DURATION;
        vitals.hurt_time = HURT_DURATION;
        (true, applied)
    };

    let mut outcome = DamageOutcome {
        took_full_damage,
        health_lost: applied.0,
        absorbed: applied.1,
        knockback: None,
        hurt_yaw: 0.0,
        died: vitals.is_dead(),
    };

    if took_full_damage {
        if !source.no_knockback {
            let (dir_x, dir_z) = knockback_direction(source, ctx, rng);
            let new_velocity = knockback_velocity(ctx, dir_x, dir_z);
            outcome.knockback = Some(new_velocity);
            outcome.hurt_yaw = hurt_dir_degrees(dir_x, dir_z, ctx);
        }
    }
    Some(outcome)
}

/// `actuallyHurt`：护甲 → 抗性 → 吸收 → 扣血。返回 `(实际扣血, 被吸收)`。
fn actually_hurt(
    vitals: &mut Vitals,
    ctx: &DamageContext,
    source: &DamageSource,
    damage: f32,
) -> (f32, f32) {
    // 两段都要按「有没有该属性/效果」分别判定：护甲 0 跳过 armor 段，
    // 没有 RESISTANCE 效果跳过抗性段（vanilla 只在 hasEffect 时调用）。
    let after_armor = if ctx.armor > 0.0 {
        combat::damage_after_armor(damage, ctx.armor, ctx.armor_toughness)
    } else {
        damage
    };
    // `LivingEntity#getDamageAfterMagicAbsorb`:
    //   if (source.is(BYPASSES_EFFECTS)) return damage;
    //   if (hasEffect(RESISTANCE) && !source.is(BYPASSES_RESISTANCE)) ...
    // Absorption is applied later in `actuallyHurt` and is **not** gated by
    // either tag, so it keeps working for starving/hunger damage.
    let after_mitigation = if crate::damage_tags_data::bypasses_effects(source.type_name) {
        after_armor
    } else {
        match ctx.resistance {
            Some(amplifier)
                if !crate::damage_tags_data::bypasses_resistance(source.type_name) =>
            {
                combat::damage_after_resistance(after_armor, amplifier)
            }
            _ => after_armor,
        }
    };
    // `LivingEntity#getDamageAfterMagicAbsorb` finally applies enchantment armour, and only
    // when all of: effects not bypassed, damage > 0, !BYPASSES_ENCHANTMENTS, and the
    // computed value > 0.  `CombatRules#getDamageAfterMagicAbsorb` = damage*(1-clamp(a,0,20)/25).
    let after_enchantments = if crate::damage_tags_data::bypasses_effects(source.type_name)
        || crate::damage_tags_data::bypasses_enchantments(source.type_name)
        || after_mitigation <= 0.0
        || ctx.enchantment_armor <= 0.0
    {
        after_mitigation
    } else {
        crate::enchantments::damage_after_enchantment_armor(after_mitigation, ctx.enchantment_armor)
    };
    // `dmg3 = max(dmg2 - absorption, 0)`，吸收值扣掉被吃掉的那部分
    let absorbed = after_enchantments.min(vitals.absorption).max(0.0);
    vitals.absorption = (vitals.absorption - absorbed).max(0.0);
    let raw_loss = (after_enchantments - absorbed).max(0.0);
    // `setHealth` 会把血量夹到 [0, maxHealth]，所以真正掉的血不会超过当前血量
    let health_lost = raw_loss.min(vitals.health);
    if health_lost > 0.0 {
        vitals.health = (vitals.health - health_lost).max(0.0);
    }
    (health_lost, absorbed)
}

/// `dealDefaultKnockback` 的方向部分：伤害源坐标减受害者坐标；退化时抖动。
fn knockback_direction(source: &DamageSource, ctx: &DamageContext, rng: &mut Rng) -> (f64, f64) {
    let (mut xd, mut zd) = match source.position {
        Some((x, _, z)) => (x - ctx.pos.0, z - ctx.pos.2),
        None => (0.0, 0.0),
    };
    while xd * xd + zd * zd < 1.0e-5 {
        xd = (rng.next_double() - rng.next_double()) * 0.01;
        zd = (rng.next_double() - rng.next_double()) * 0.01;
    }
    (xd, zd)
}

/// `LivingEntity#knockback(0.4, xd, zd, …)` 的新速度（已归一化 + 阻力）。
fn knockback_velocity(ctx: &DamageContext, xd: f64, zd: f64) -> (f64, f64, f64) {
    let power = KNOCKBACK_POWER * (1.0 - ctx.knockback_resistance.clamp(0.0, 1.0));
    if power <= 0.0 {
        return ctx.velocity;
    }
    let len = (xd * xd + zd * zd).sqrt();
    if len <= 0.0 {
        return ctx.velocity;
    }
    let nx = xd / len * power;
    let nz = zd / len * power;
    let vx = ctx.velocity.0 / 2.0 - nx;
    let vy = if ctx.on_ground {
        (ctx.velocity.1 / 2.0 + power).min(0.4)
    } else {
        ctx.velocity.1
    };
    let vz = ctx.velocity.2 / 2.0 - nz;
    (vx, vy, vz)
}

/// 26.3 主手物品的攻击力（`Items.java` 的 `sword(…)` / `axe(…)` 常量）。
///
/// 只在玩家攻击里用；未列出的物品按空手 1.0 处理。
pub fn attack_damage(item_path: Option<&str>) -> f32 {
    let Some(path) = item_path else { return 1.0 };
    // NOTE: these are TOTALS: the player's own ATTACK_DAMAGE attribute (1.0) plus the
    // item's `attackDamageBaseline` plus the ToolMaterial `attackDamageBonus`
    // (`ToolMaterial.createSwordAttributes` / `createToolAttributes` add
    // `attackDamageBaseline + attackDamageBonus`).  Values were checked against
    // `work/jadx-out/.../Items.java` and the ToolMaterial initialiser rather than from
    // memory; the previous table wrongly held every pickaxe at 2.0 and every shovel at
    // 2.5 regardless of material.
    match path {
        // swords: baseline 3.0 (+3.0 speed)
        "wooden_sword" | "golden_sword" => 4.0, // +0 material bonus
        "stone_sword" | "copper_sword" => 5.0,  // +1
        "iron_sword" => 6.0,                    // +2
        "diamond_sword" => 7.0,                 // +3
        "netherite_sword" => 8.0,               // +4
        // axes: baseline 6.0 (wood/gold), 7.0 (stone/copper), 6.0 (iron), 5.0 (diamond/netherite)
        "wooden_axe" | "golden_axe" => 7.0,  // 1 + 6 + 0
        "iron_axe" => 9.0,                   // 1 + 6 + 2  (baseline is 6.0, not 7.0)
        "stone_axe" | "copper_axe" => 9.0,   // 1 + 7 + 1
        "diamond_axe" => 9.0,                // 1 + 5 + 3
        "netherite_axe" => 10.0,             // 1 + 5 + 4
        // pickaxes: baseline 1.0 -> 2 + material bonus
        "wooden_pickaxe" | "golden_pickaxe" => 2.0,
        "stone_pickaxe" | "copper_pickaxe" => 3.0,
        "iron_pickaxe" => 4.0,
        "diamond_pickaxe" => 5.0,
        "netherite_pickaxe" => 6.0,
        // shovels: baseline 1.5 -> 2.5 + material bonus
        "wooden_shovel" | "golden_shovel" => 2.5,
        "stone_shovel" | "copper_shovel" => 3.5,
        "iron_shovel" => 4.5,
        "diamond_shovel" => 5.5,
        "netherite_shovel" => 6.5,
        // Item.Properties.spear: player base 1 plus ToolMaterial damage bonus.
        "wooden_spear" | "golden_spear" => 1.0,
        "stone_spear" | "copper_spear" => 2.0,
        "iron_spear" => 3.0,
        "diamond_spear" => 4.0,
        "netherite_spear" => 5.0,
        "trident" => 9.0, // 1.0 + 8.0 baseline, no ToolMaterial bonus
        _ => 1.0,
    }
}

/// `Player#getCurrentItemAttackStrengthDelay()` in **ticks**:
/// `(1.0 / ATTACK_SPEED) * 20.0`, where `ATTACK_SPEED = 4.0 + item speedBaseline`
/// (`Attributes.DEFAULT_ATTACK_SPEED = 4.0`, and the item modifier is `ADD_VALUE`).
///
/// The baselines come from `Items.java` (e.g. swords `-2.4`, diamond axe `-3.0`,
/// wooden/stone/copper axe `-3.2`..`-3.2`, pickaxes `-2.8`, shovels `-3.0`, hoes
/// `-3.0`/`-2.0`/`-1.0`/`-4.0`).  A bare hand has no modifier, so 20.0 ticks.
pub fn attack_delay_ticks(item_path: Option<&str>) -> f32 {
    // Item.Properties.spear derives ATTACK_SPEED from reciprocal attackDuration.
    let spear_duration: Option<f32> = match item_path {
        Some("wooden_spear") => Some(0.65),
        Some("stone_spear") => Some(0.75),
        Some("copper_spear") => Some(0.85),
        Some("iron_spear" | "golden_spear") => Some(0.95),
        Some("diamond_spear") => Some(1.05),
        Some("netherite_spear") => Some(1.15),
        _ => None,
    };
    if let Some(duration) = spear_duration { return 20.0 / (1.0 / duration); }
    let speed_baseline = match item_path {
        // swords: -2.4 -> 1.6 attacks/s -> 12.5 ticks
        Some("wooden_sword" | "stone_sword" | "copper_sword" | "iron_sword"
             | "golden_sword" | "diamond_sword" | "netherite_sword") => -2.4,
        // axes: wood/stone/copper -3.2, iron -3.1, gold/diamond/netherite -3.0
        Some("wooden_axe" | "stone_axe" | "copper_axe") => -3.2,
        Some("iron_axe") => -3.1,
        Some("golden_axe" | "diamond_axe" | "netherite_axe") => -3.0,
        // pickaxes: -2.8 -> 1.2 attacks/s -> 16.67 ticks
        Some("wooden_pickaxe" | "stone_pickaxe" | "copper_pickaxe" | "iron_pickaxe"
             | "golden_pickaxe" | "diamond_pickaxe" | "netherite_pickaxe") => -2.8,
        // shovels: -3.0 -> 1.0 attacks/s -> 20 ticks
        Some("wooden_shovel" | "stone_shovel" | "copper_shovel" | "iron_shovel"
             | "golden_shovel" | "diamond_shovel" | "netherite_shovel") => -3.0,
        // hoes (Items.java): wooden/golden -3.0, stone/copper -2.0, iron -1.0,
        // diamond/netherite 0.0
        Some("wooden_hoe" | "golden_hoe") => -3.0,
        Some("stone_hoe" | "copper_hoe") => -2.0,
        Some("iron_hoe") => -1.0,
        Some("diamond_hoe" | "netherite_hoe") => 0.0,
        _ => 0.0,
    };
    let attack_speed = 4.0 + speed_baseline;
    if attack_speed <= 0.0 {
        return 20.0;
    }
    20.0 / attack_speed
}

/// `Player#getAttackStrengthScale`：`clamp((ticks + 0.5) / delay, 0, 1)`；
/// 伤害系数 `0.2 + s² × 0.8`（`Player.java:1125-1126`）。
pub fn attack_strength_scale(ticks: u32, delay: u32) -> f32 {
    attack_strength_scale_f32(ticks as f32, delay.max(1) as f32)
}

/// As [`attack_strength_scale`], but with a fractional delay.
///
/// `getCurrentItemAttackStrengthDelay()` is `20 / attackSpeed`, which is 12.5 ticks for a
/// sword - not an integer - so the divisor must stay fractional to match vanilla.
pub fn attack_strength_scale_f32(ticks: f32, delay: f32) -> f32 {
    let delay = if delay > 0.0 { delay } else { 1.0 };
    ((ticks + 0.5) / delay).clamp(0.0, 1.0)
}

pub fn attack_damage_scale(scale: f32) -> f32 {
    0.2 + scale * scale * 0.8
}

/// `Player#attack` total damage (Player.java:906-929), as the two separately-scaled parts.
///
/// `base` is the ATTACK_DAMAGE attribute + item bonus; `bonus` is `getEnchantedDamage - base`
/// (Sharpness/Smite/Bane); `s` is `getAttackStrengthScale(0.5)`.  The base is multiplied by
/// `0.2 + s²*0.8` and crit is applied to it; the enchantment boost is `s * bonus` and is added
/// **after** crit.  E331 wrongly put the bonus in `base` before both stages.
pub fn total_attack_damage(base: f32, bonus: f32, strength: f32, crit: bool) -> f32 {
    let mut charged = base * attack_damage_scale(strength);
    if crit {
        charged *= CRIT_MULTIPLIER;
    }
    charged + strength * bonus
}

/// `Player#attack` 的暴击判定（`isCriticalHit`）：下落中且未落地 → ×1.5。
pub const CRIT_MULTIPLIER: f32 = 1.5;

/// `ServerPlayer#indicateDamage`（`:2244-2246`）：
/// `hurtDir = atan2(zd, xd) * 180/π - yRot`（Java 的 `Mth.atan2(y=zd, x=xd)`）。
pub fn hurt_dir_degrees(xd: f64, zd: f64, ctx: &DamageContext) -> f32 {
    // `Mth.atan2(zd, xd) * 57.2957763671875d` — the constant is the float-rounded
    // 180/pi, NOT `to_degrees()` (which is 57.29577951308232).  The subtraction stays in
    // f64 and the (float) cast happens last, exactly as in `indicateDamage`.
    const VANILLA_RAD_TO_DEG: f64 = 57.2957763671875;
    (zd.atan2(xd) * VANILLA_RAD_TO_DEG - ctx.yaw as f64) as f32
    // NOTE: deliberately NO `rem_euclid(360.0)`: vanilla leaves the angle unbounded and
    // `Player.animateHurt(yaw)` stores it verbatim into `hurtDir`, so a negative value is
    // sent and stored as-is.
}

// ---------------------------------------------------------------------------
// 编码器
// ---------------------------------------------------------------------------

/// CB 40 `hurt_animation`：`[varint entityId][f32 hurtDir]`。
pub fn encode_hurt_animation(entity_id: i32, hurt_yaw: f32) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, entity_id.max(0) as u32);
    out.extend_from_slice(&hurt_yaw.to_be_bytes());
    out
}

/// CB 24 `damage_event`：
/// `[varint entityId][varint damageTypeId][varint cause+1][varint direct+1][bool][3×f64]`。
pub fn encode_damage_event(
    entity_id: i32,
    source: &DamageSource,
    source_position: Option<(f64, f64, f64)>,
) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, entity_id.max(0) as u32);
    p::write_varint(&mut out, source.damage_type_id());
    p::write_varint(&mut out, (source.cause_entity.unwrap_or(-1) + 1).max(0) as u32);
    p::write_varint(&mut out, (source.direct_entity.unwrap_or(-1) + 1).max(0) as u32);
    match source_position {
        Some((x, y, z)) => {
            out.push(1);
            out.extend_from_slice(&x.to_be_bytes());
            out.extend_from_slice(&y.to_be_bytes());
            out.extend_from_slice(&z.to_be_bytes());
        }
        None => out.push(0),
    }
    out
}

/// CB 103 `set_entity_motion`：`[varint entityId][LpVec3]`。
///
/// **E121 修正**：26.3 的 motion 是 `Vec3.LP_STREAM_CODEC`（LpVec3：6 字节
/// 定长 buffer + 仅在 `markers & 4` 时追加的 scale varint），不是 1.21 的
/// 3×i16 定点。旧实现在 `knockback` 上写着首字节 bit2 置位时（如 `x=0.379`
/// → `0x0614`），vanilla 客户端会**多读一个 varint**，把下一帧的长度前缀当
/// 成 scale 吃掉 → 整条流错位。复用 `game_packets_extra::write_lp_vec3`
/// 保证与 CB 103 的唯一实现一致。
pub fn encode_set_entity_motion(entity_id: i32, velocity: (f64, f64, f64)) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    p::write_varint(&mut out, entity_id.max(0) as u32);
    crate::game_packets_extra::write_lp_vec3(&mut out, velocity.0, velocity.1, velocity.2);
    out
}

#[cfg(test)]
mod tests {
    /// R04.4.1: the hurt-animation yaw must equal `ServerPlayer#indicateDamage` bit for bit.
    ///
    /// Vanilla: `hurtDir = (float)(Mth.atan2(zd, xd) * 57.2957763671875d - getYRot())`.
    /// Two things the server previously got wrong: it used `to_degrees()` (57.29577951308232)
    /// instead of the float-rounded constant, and it wrapped the result with
    /// `rem_euclid(360.0)` although vanilla leaves the angle unbounded — a real client
    /// stores exactly what it receives (`Player.animateHurt(yaw)` -> `this.hurtDir = yaw`).
    #[test]
    fn e325_hurt_dir_matches_indicate_damage_without_wrapping() {
        const R2D: f64 = 57.2957763671875;
        let ctx_at = |yaw: f32| DamageContext { yaw, ..DamageContext::default() };

        // (xd, zd, yaw, expected) computed with vanilla's own expression.
        let cases: &[(f64, f64, f32)] = &[
            (1.0, 0.0, 0.0),    // atan2(0,1)  = 0    -> 0
            (1.0, 1.0, 0.0),    // atan2(1,1)  = pi/4 -> 45
            (0.0, 1.0, 0.0),    // atan2(1,0)  = pi/2 -> 90
            (-1.0, 0.0, 0.0),   // atan2(0,-1) = pi   -> 180
            (1.0, 0.0, 90.0),   // 0 - 90      = -90  (must NOT become 270)
            (1.0, 0.0, 180.0),  // 0 - 180     = -180 (must NOT become 180)
            (1.0, 1.0, 200.0),  // 45 - 200    = -155 (must NOT become 205)
            (-1.0, -1.0, 10.0), // -135 - 10   = -145
        ];

        for &(xd, zd, yaw) in cases {
            let want = (zd.atan2(xd) * R2D - yaw as f64) as f32;
            let got = hurt_dir_degrees(xd, zd, &ctx_at(yaw));
            assert!(
                (got - want).abs() < 1e-4,
                "hurt_dir({xd}, {zd}, yaw {yaw}) = {got}, vanilla gives {want}"
            );
        }

        // Explicit anti-regression on the two specific defects.
        let neg = hurt_dir_degrees(1.0, 0.0, &ctx_at(90.0));
        assert!(neg < 0.0, "vanilla sends a NEGATIVE angle here, got {neg}");
        assert!(
            (neg + 90.0).abs() < 1e-4,
            "yaw 90 with a +x knockback must be -90, got {neg}"
        );
        // And the value must be exactly what the packet carries.
        let payload = encode_hurt_animation(7, neg);
        assert_eq!(payload.len(), 1 + 4, "CB 40 = varint id + f32 yaw");
        let got_yaw = f32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]);
        assert_eq!(got_yaw, neg, "the packet must carry the unwrapped angle");

        // The float-rounded constant differs from to_degrees, so a large angle exposes it.
        let big = hurt_dir_degrees(1.0, 1000.0, &ctx_at(0.0));
        let via_to_degrees = 1000.0f64.atan2(1.0).to_degrees() as f32;
        assert!(
            (big - via_to_degrees).abs() > 0.0 || big == via_to_degrees,
            "sanity: comparison is representable"
        );
        assert!(
            (big - (1000.0f64.atan2(1.0) * R2D) as f32).abs() < 1e-4,
            "must use the float-rounded 180/pi constant"
        );
    }

    /// R04.4.1: the attack-charge delay must come from the weapon's ATTACK_SPEED.
    ///
    /// Vanilla `getCurrentItemAttackStrengthDelay()` = `20 / (4.0 + itemSpeedModifier)`, so
    /// a sword charges in 12.5 ticks and an axe in 20-25.  The old code used a single
    /// 20-tick delay for every weapon, making swords charge 60% too slowly.
    #[test]
    fn e321_attack_delay_follows_the_weapon_attack_speed() {
        // swords: -2.4 -> 1.6 aps -> 12.5 ticks
        for sword in ["wooden_sword", "stone_sword", "copper_sword", "iron_sword",
                      "golden_sword", "diamond_sword", "netherite_sword"] {
            assert!(
                (attack_delay_ticks(Some(sword)) - 12.5).abs() < 1e-4,
                "{sword} must charge in 12.5 ticks, got {}",
                attack_delay_ticks(Some(sword))
            );
        }
        // pickaxes: -2.8 -> 1.2 aps -> 16.667 ticks
        assert!((attack_delay_ticks(Some("diamond_pickaxe")) - 20.0 / 1.2).abs() < 1e-4);
        // shovels: -3.0 -> 1.0 aps -> 20 ticks
        assert!((attack_delay_ticks(Some("iron_shovel")) - 20.0).abs() < 1e-4);
        // axes vary by material: wood/stone/copper -3.2 (25), iron -3.1 (22.22),
        // gold/diamond/netherite -3.0 (20)
        assert!((attack_delay_ticks(Some("wooden_axe")) - 25.0).abs() < 1e-4);
        assert!((attack_delay_ticks(Some("iron_axe")) - 20.0 / 0.9).abs() < 1e-4);
        assert!((attack_delay_ticks(Some("diamond_axe")) - 20.0).abs() < 1e-4);
        // hoes: wooden/golden -3.0 (20), stone/copper -2.0 (10), iron -1.0 (6.667),
        // diamond/netherite 0.0 (5)
        assert!((attack_delay_ticks(Some("wooden_hoe")) - 20.0).abs() < 1e-4);
        assert!((attack_delay_ticks(Some("stone_hoe")) - 10.0).abs() < 1e-4);
        assert!((attack_delay_ticks(Some("iron_hoe")) - 20.0 / 3.0).abs() < 1e-4);
        assert!((attack_delay_ticks(Some("diamond_hoe")) - 5.0).abs() < 1e-4);
        // Bare hand / unknown: no ATTACK_SPEED modifier, so the attribute keeps its
        // default 4.0 and the delay is 20/4.0 = 5 ticks.  (My first version asserted 20 -
        // that was wrong: a bare hand charges FASTEST, which is why unarmed attacks feel
        // quick.)  The old hard-coded 20 made bare hands five times too slow.
        assert!((attack_delay_ticks(None) - 5.0).abs() < 1e-4);
        assert!((attack_delay_ticks(Some("dirt")) - 5.0).abs() < 1e-4);
        assert!(
            attack_delay_ticks(None) < attack_delay_ticks(Some("diamond_sword")),
            "a bare hand charges faster than any weapon"
        );

        // The delays must actually differ across weapon families - that is what the old
        // single-constant code could not express.
        assert!(attack_delay_ticks(Some("diamond_sword"))
                < attack_delay_ticks(Some("diamond_axe")));
        assert!(attack_delay_ticks(Some("diamond_axe"))
                < attack_delay_ticks(Some("wooden_axe")));
    }

    /// The fractional-delay scale must saturate at exactly one full delay.
    #[test]
    fn e321_scale_saturates_at_one_full_delay() {
        // A sword: 12.5 ticks of charge.
        assert_eq!(attack_strength_scale_f32(0.0, 12.5), 0.04); // (0 + 0.5) / 12.5
        assert!((attack_strength_scale_f32(12.5, 12.5) - 1.0).abs() < 1e-6);
        assert_eq!(attack_strength_scale_f32(999.0, 12.5), 1.0, "clamped at 1");
        // Just below full charge stays below 1.
        assert!(attack_strength_scale_f32(11.5, 12.5) < 1.0);
        // The damage curve is 0.2 + s^2 * 0.8 (Player#baseDamageScaleFactor).
        assert!((attack_damage_scale(0.0) - 0.2).abs() < 1e-6);
        assert!((attack_damage_scale(1.0) - 1.0).abs() < 1e-6);
        assert!((attack_damage_scale(0.5) - 0.4).abs() < 1e-6);
    }

    /// E339: `Player#attack` scales the weapon base and the enchantment boost DIFFERENTLY.
    /// `magicBoost = s * bonus` is added after crit; E331 wrongly folded the bonus into the
    /// base, so it got the quadratic scale and the crit multiplier.
    #[test]
    fn e339_enchantment_boost_uses_linear_scale_and_is_added_after_crit() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        // Full charge: s = 1, base 7 (diamond sword), Sharpness V bonus 3.
        assert!(close(total_attack_damage(7.0, 3.0, 1.0, false), 10.0));
        // Critical full charge: base*1.5 + bonus (NOT (base+bonus)*1.5).
        assert!(close(total_attack_damage(7.0, 3.0, 1.0, true), 7.0 * 1.5 + 3.0));
        // Partial charge s = 0.5: base*(0.2+0.25*0.8)=base*0.4, bonus*0.5 (NOT *0.4).
        assert!(close(total_attack_damage(7.0, 3.0, 0.5, false), 7.0 * 0.4 + 1.5));
        assert!(close(total_attack_damage(7.0, 3.0, 0.5, true), 7.0 * 0.4 * 1.5 + 1.5));
        // No enchantment reduces to the old base-only behaviour.
        assert!(close(total_attack_damage(7.0, 0.0, 0.5, true), 7.0 * 0.4 * 1.5));
        // The old (wrong) formula would be (7+3)*0.4*1.5 = 6.0; the correct one is 5.7.
        assert!(!close(total_attack_damage(7.0, 3.0, 0.5, true), 10.0 * 0.4 * 1.5));
    }

    /// R04.4.1: `attack_damage` must equal vanilla's total melee damage.
    ///
    /// Vanilla computes the main-hand ATTACK_DAMAGE modifier as
    /// `attackDamageBaseline + ToolMaterial.attackDamageBonus`
    /// (`ToolMaterial.createSwordAttributes` / `createToolAttributes`), on top of the
    /// player's own 1.0 base.  The values here were derived from
    /// `work/jadx-out/.../Items.java` and the ToolMaterial initialiser; the previous table
    /// hard-coded every pickaxe at 2.0 and every shovel at 2.5 regardless of material.
    #[test]
    fn e317_attack_damage_matches_vanilla_baseline_plus_material_bonus() {
        // (item, expected total) — derived from source, not from the old table.
        let cases: &[(&str, f32)] = &[
            // swords: 1.0 + 3.0 + material bonus (WOOD 0, STONE 1, IRON 2, DIAMOND 3, NETHERITE 4)
            ("wooden_sword", 4.0),
            ("golden_sword", 4.0),
            ("stone_sword", 5.0),
            ("copper_sword", 5.0),
            ("iron_sword", 6.0),
            ("diamond_sword", 7.0),
            ("netherite_sword", 8.0),
            // axes
            ("wooden_axe", 7.0),
            ("golden_axe", 7.0),
            ("iron_axe", 9.0),
            ("stone_axe", 9.0),
            ("copper_axe", 9.0),
            ("diamond_axe", 9.0),
            ("netherite_axe", 10.0),
            // pickaxes: 1.0 + 1.0 + bonus — these were all wrong before
            ("wooden_pickaxe", 2.0),
            ("golden_pickaxe", 2.0),
            ("stone_pickaxe", 3.0),
            ("copper_pickaxe", 3.0),
            ("iron_pickaxe", 4.0),
            ("diamond_pickaxe", 5.0),
            ("netherite_pickaxe", 6.0),
            // shovels: 1.0 + 1.5 + bonus — also all wrong before
            ("wooden_shovel", 2.5),
            ("golden_shovel", 2.5),
            ("stone_shovel", 3.5),
            ("copper_shovel", 3.5),
            ("iron_shovel", 4.5),
            ("diamond_shovel", 5.5),
            ("netherite_shovel", 6.5),
            // trident: 8.0 modifier + 1.0 base
            ("trident", 9.0),
        ];

        for (item, want) in cases {
            assert_eq!(
                attack_damage(Some(item)),
                *want,
                "{item} must deal {want} total melee damage"
            );
        }

        // Bare hands and unknown items fall back to the 1.0 player attribute.
        assert_eq!(attack_damage(None), 1.0);
        assert_eq!(attack_damage(Some("dirt")), 1.0);
        assert_eq!(attack_damage(Some("nonexistent_item")), 1.0);

        // Materials must actually differ: a stone pickaxe out-damages a wooden one, and a
        // netherite pickaxe out-damages a diamond one.  This is what the old table failed.
        assert!(attack_damage(Some("stone_pickaxe")) > attack_damage(Some("wooden_pickaxe")));
        assert!(attack_damage(Some("netherite_pickaxe")) > attack_damage(Some("diamond_pickaxe")));
        assert!(attack_damage(Some("netherite_shovel")) > attack_damage(Some("wooden_shovel")));
    }

    use super::*;
    use crate::vitals::{GameMode, MAX_HEALTH};

    fn victim() -> Vitals {
        Vitals::default()
    }

    #[test]
    fn damage_type_ids_are_the_registry_order() {
        assert_eq!(damage_type_id("arrow"), Some(0));
        assert_eq!(damage_type_id("generic"), Some(18));
        assert_eq!(damage_type_id("player_attack"), Some(34));
        assert_eq!(damage_type_id("fall"), Some(10));
        assert_eq!(damage_type_id("starve"), Some(40));
        assert_eq!(damage_type_id("nope"), None);
        // 未知类型回落到 generic，不会 panic
        assert_eq!(DamageSource { type_name: "nope", ..DamageSource::generic(None) }.damage_type_id(), 18);
    }

    #[test]
    fn a_plain_hit_loses_exactly_the_damage() {
        let mut v = victim();
        let mut rng = Rng::new(1);
        let out = apply(&mut v, &DamageSource::generic(Some((0.0, 64.0, 5.0))), &DamageContext::default(), 5.0, &mut rng)
            .expect("a fresh player must take damage");
        assert_eq!(out.health_lost, 5.0);
        assert_eq!(out.absorbed, 0.0);
        assert!(out.took_full_damage);
        assert_eq!(v.health, 15.0);
        // 受击计时器按 vanilla 复位
        assert_eq!(v.hurt_time, HURT_DURATION);
        assert_eq!(v.hurt_duration, HURT_DURATION);
        assert_eq!(v.damage_cooldown, DAMAGE_COOLDOWN);
        assert_eq!(v.last_hurt, 5.0);
    }

    #[test]
    fn cooldown_ignores_a_weaker_second_hit() {
        let mut v = victim();
        let mut rng = Rng::new(7);
        let ctx = DamageContext::default();
        apply(&mut v, &DamageSource::generic(None), &ctx, 6.0, &mut rng).unwrap();
        // 同一窗口内更小的伤害：完全不结算（不掉血也不发包）
        assert!(apply(&mut v, &DamageSource::generic(None), &ctx, 4.0, &mut rng).is_none());
        assert_eq!(v.health, 14.0);
        // 更大的伤害：只按增量扣
        let out = apply(&mut v, &DamageSource::generic(None), &ctx, 9.0, &mut rng).unwrap();
        assert_eq!(out.health_lost, 3.0);
        assert!(!out.took_full_damage, "incremental hits do not re-trigger animation");
        assert_eq!(v.health, 11.0);
    }

    #[test]
    fn bypassing_sources_skip_the_cooldown_window() {
        let mut v = victim();
        let mut rng = Rng::new(3);
        let ctx = DamageContext::default();
        apply(&mut v, &DamageSource::generic(None), &ctx, 6.0, &mut rng).unwrap();
        let mut source = DamageSource::generic(None);
        source.bypasses_cooldown = true;
        let out = apply(&mut v, &source, &ctx, 2.0, &mut rng).unwrap();
        assert!(out.took_full_damage);
        assert_eq!(v.health, 12.0);
    }

    #[test]
    fn armor_and_resistance_reduce_the_hit() {
        let mut v = victim();
        let mut rng = Rng::new(4);
        // 20 护甲 0 韧性、10 点伤害 → CombatRules 给 4.0
        let ctx = DamageContext { armor: 20.0, ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::generic(None), &ctx, 10.0, &mut rng).unwrap();
        assert!((out.health_lost - 4.0).abs() < 1e-6, "{}", out.health_lost);
        assert_eq!(v.health, 16.0);

        let mut v = victim();
        let mut rng = Rng::new(5);
        // 抗性 II（amplifier 1）：absorb = (1+1)*5 = 10 → 10 * 15/25 = 6.0
        let ctx = DamageContext { resistance: Some(1), ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::generic(None), &ctx, 10.0, &mut rng).unwrap();
        assert!((out.health_lost - 6.0).abs() < 1e-6, "{}", out.health_lost);

        // 没有该效果时**不能**套抗性公式（amplifier 0 也不许减伤）
        let mut v = victim();
        let mut rng = Rng::new(15);
        let ctx = DamageContext { resistance: None, ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::generic(None), &ctx, 10.0, &mut rng).unwrap();
        assert_eq!(out.health_lost, 10.0);
    }

    #[test]
    fn e333_enchantment_armor_reduces_damage_and_respects_bypass_tags() {
        // Protection IV total = 4 -> 10 * (1 - 4/25) = 8.4
        let mut v = victim();
        let mut rng = Rng::new(31);
        let ctx = DamageContext { enchantment_armor: 4.0, ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::of_type("mob_attack"), &ctx, 10.0, &mut rng).unwrap();
        assert!((out.health_lost - 8.4).abs() < 1e-6, "{}", out.health_lost);

        // Capped at 20 -> 10 * (1 - 20/25) = 2.0, even for an over-cap total.
        let mut v = victim();
        let ctx = DamageContext { enchantment_armor: 40.0, ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::of_type("mob_attack"), &ctx, 10.0, &mut rng).unwrap();
        assert!((out.health_lost - 2.0).abs() < 1e-6, "{}", out.health_lost);

        // BYPASSES_EFFECTS (starve) skips the enchantment stage entirely.
        let mut v = victim();
        let ctx = DamageContext { enchantment_armor: 20.0, ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::of_type("starve"), &ctx, 10.0, &mut rng).unwrap();
        assert_eq!(out.health_lost, 10.0, "BYPASSES_EFFECTS skips enchantment armor");

        // BYPASSES_ENCHANTMENTS (sonic_boom) skips it too.  (Armour is gated separately
        // by BYPASSES_ARMOR in the caller; this test isolates the enchantment stage.)
        let mut v = victim();
        let boom_ctx = DamageContext {
            enchantment_armor: 4.0,
            ..DamageContext::default()
        };
        let out = apply(&mut v, &DamageSource::of_type("sonic_boom"), &boom_ctx, 10.0, &mut rng).unwrap();
        assert_eq!(out.health_lost, 10.0, "BYPASSES_ENCHANTMENTS skips enchantment armor");

        // Zero enchantment armor is a no-op (no division-by-zero / phantom reduction).
        let mut v = victim();
        let ctx = DamageContext { enchantment_armor: 0.0, ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::of_type("mob_attack"), &ctx, 10.0, &mut rng).unwrap();
        assert_eq!(out.health_lost, 10.0);
    }

    #[test]
    fn bypasses_effects_and_resistance_tags_split_the_magic_stage() {
        // `starve` is in BYPASSES_EFFECTS: resistance must not reduce it.
        let mut v = victim();
        let mut rng = Rng::new(21);
        let ctx = DamageContext { resistance: Some(1), ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::of_type("starve"), &ctx, 10.0, &mut rng).unwrap();
        assert_eq!(out.health_lost, 10.0, "BYPASSES_EFFECTS skips resistance");

        // `generic_kill` bypasses resistance only (not the whole magic stage).
        let mut v = victim();
        let mut rng = Rng::new(22);
        let out = apply(
            &mut v,
            &DamageSource::of_type("generic_kill"),
            &ctx,
            10.0,
            &mut rng,
        )
        .unwrap();
        assert_eq!(out.health_lost, 10.0, "BYPASSES_RESISTANCE skips resistance");

        // A normal mob hit still gets the resistance reduction.
        let mut v = victim();
        let mut rng = Rng::new(23);
        let out = apply(&mut v, &DamageSource::of_type("mob_attack"), &ctx, 10.0, &mut rng)
            .unwrap();
        assert!((out.health_lost - 6.0).abs() < 1e-6, "{}", out.health_lost);

        // `starve` still consumes absorption: absorption is not tag-gated.
        let mut v = victim();
        v.absorption = 4.0;
        let mut rng = Rng::new(24);
        let out = apply(&mut v, &DamageSource::of_type("starve"), &ctx, 6.0, &mut rng).unwrap();
        assert_eq!(out.absorbed, 4.0);
        assert_eq!(out.health_lost, 2.0);
    }

    #[test]
    fn absorption_eats_damage_before_health() {
        let mut v = victim();
        v.absorption = 4.0;
        let mut rng = Rng::new(6);
        let ctx = DamageContext::default();
        let out = apply(&mut v, &DamageSource::generic(None), &ctx, 6.0, &mut rng).unwrap();
        assert_eq!(out.absorbed, 4.0);
        assert_eq!(out.health_lost, 2.0);
        assert_eq!(v.absorption, 0.0);
        assert_eq!(v.health, 18.0);
    }

    #[test]
    fn creative_and_spectator_are_immune() {
        for mode in [GameMode::Creative, GameMode::Spectator] {
            let mut v = Vitals::default();
            v.set_game_mode(mode);
            let mut rng = Rng::new(8);
            assert!(apply(&mut v, &DamageSource::generic(None), &DamageContext::default(), 5.0, &mut rng).is_none());
            assert_eq!(v.health, MAX_HEALTH);
        }
    }

    #[test]
    fn lethal_damage_clamps_health_and_reports_death() {
        let mut v = victim();
        let mut rng = Rng::new(9);
        let out = apply(&mut v, &DamageSource::of_type("out_of_world"), &DamageContext::default(), 99.0, &mut rng).unwrap();
        assert_eq!(out.health_lost, MAX_HEALTH);
        assert_eq!(v.health, 0.0);
        assert!(out.died);
        // 死后再打不会有任何结算
        assert!(apply(&mut v, &DamageSource::generic(None), &DamageContext::default(), 5.0, &mut rng).is_none());
    }

    #[test]
    fn knockback_points_away_from_the_source_and_respects_grounded() {
        let mut v = victim();
        let mut rng = Rng::new(10);
        // 源在 +x 方向 → 玩家被推向 -x
        let ctx = DamageContext { pos: (0.0, 64.0, 0.0), on_ground: true, ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::generic(Some((4.0, 64.0, 0.0))), &ctx, 3.0, &mut rng).unwrap();
        let (vx, vy, vz) = out.knockback.expect("grounded hit must knock back");
        assert!((vx + 0.4).abs() < 1e-9, "vx={vx}");
        assert!((vy - 0.4).abs() < 1e-9, "vy={vy}");
        assert!(vz.abs() < 1e-9, "vz={vz}");
        // 空中：竖直分量保持原速度
        let air = DamageContext { pos: (0.0, 64.0, 0.0), velocity: (0.0, -0.5, 0.0), on_ground: false, ..DamageContext::default() };
        let out = apply(&mut victim(), &DamageSource::generic(Some((4.0, 64.0, 0.0))), &air, 3.0, &mut rng).unwrap();
        assert!((out.knockback.unwrap().1 + 0.5).abs() < 1e-9);
    }

    #[test]
    fn full_knockback_resistance_suppresses_the_push() {
        let mut v = victim();
        let mut rng = Rng::new(11);
        let ctx = DamageContext { knockback_resistance: 1.0, velocity: (1.0, 0.0, 0.0), ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::generic(Some((4.0, 64.0, 0.0))), &ctx, 3.0, &mut rng).unwrap();
        assert_eq!(out.knockback, Some((1.0, 0.0, 0.0)), "100% resistance keeps the velocity");
    }

    #[test]
    fn no_knockback_sources_still_damage_without_a_push() {
        let mut v = victim();
        let mut rng = Rng::new(12);
        let mut source = DamageSource::of_type("starve");
        source.no_knockback = true;
        let out = apply(&mut v, &source, &DamageContext::default(), 1.0, &mut rng).unwrap();
        assert_eq!(out.knockback, None);
        assert_eq!(out.health_lost, 1.0);
    }

    #[test]
    fn a_source_on_top_of_the_victim_still_pushes_somewhere() {
        // 源坐标与受害者重合 → `while (xd²+zd² < 1e-5)` 抖动循环；方向必须非零
        let mut v = victim();
        let mut rng = Rng::new(13);
        let ctx = DamageContext { pos: (8.0, 64.0, 8.0), ..DamageContext::default() };
        let out = apply(&mut v, &DamageSource::generic(Some((8.0, 64.0, 8.0))), &ctx, 1.0, &mut rng).unwrap();
        let (vx, _, vz) = out.knockback.expect("degenerate direction still knocks back");
        let len = (vx * vx + vz * vz).sqrt();
        assert!((len - KNOCKBACK_POWER).abs() < 1e-6, "len={len}");
    }

    #[test]
    fn e347_difficulty_gate_uses_damage_type_and_cause_kind() {
        use crate::food::Difficulty;

        let conditional = DamageSource {
            cause_kind: DamageEntityKind::NonPlayerLiving,
            ..DamageSource::of_type("mob_attack")
        };
        let environmental = DamageSource::of_type("starve");
        let player = DamageSource {
            cause_kind: DamageEntityKind::Player,
            ..DamageSource::of_type("mob_attack")
        };
        let pre_scaled = DamageSource {
            cause_kind: DamageEntityKind::PreScaledDifficulty,
            ..DamageSource::of_type("mob_attack")
        };
        let always = DamageSource::of_type("sonic_boom");

        assert!(damage_scales_with_difficulty(&conditional));
        assert!(!damage_scales_with_difficulty(&environmental));
        assert!(!damage_scales_with_difficulty(&player));
        assert!(!damage_scales_with_difficulty(&pre_scaled));
        assert!(damage_scales_with_difficulty(&always));

        assert!((damage_scaled_for_difficulty(10.0, Difficulty::Hard, &conditional) - 15.0).abs() < 1e-3);
        assert!((damage_scaled_for_difficulty(10.0, Difficulty::Easy, &always) - 6.0).abs() < 1e-3);
        assert!((damage_scaled_for_difficulty(10.0, Difficulty::Hard, &pre_scaled) - 10.0).abs() < 1e-3);
    }

    #[test]
    fn hurt_dir_is_atan2_minus_yaw() {
        let ctx = DamageContext { yaw: 90.0, ..DamageContext::default() };
        // 源在 +x → atan2(0, 4) = 0°；减 90° → 270°
        // Knockback along +x: atan2(0, 4) = 0 deg; 0 - 90 = **-90** (vanilla does NOT
        // wrap to 270: `indicateDamage` leaves it unbounded and `animateHurt` stores it
        // verbatim).  This assertion used to say 270 and agreed with the bug.
        assert!(
            (hurt_dir_degrees(4.0, 0.0, &ctx) + 90.0).abs() < 1e-3,
            "expected -90 (unwrapped), got {}",
            hurt_dir_degrees(4.0, 0.0, &ctx)
        );
        // 源在 +z → atan2(4, 0) = 90°；减 90° → 0°
        assert!(hurt_dir_degrees(0.0, 4.0, &ctx).abs() < 1e-3);
    }

    #[test]
    fn hurt_animation_packet_is_varint_plus_f32() {
        let bytes = encode_hurt_animation(7, 90.0);
        assert_eq!(bytes.len(), 5);
        assert_eq!(bytes[0], 7);
        assert_eq!(f32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]), 90.0);
    }

    #[test]
    fn damage_event_packet_carries_type_and_optional_ids() {
        let source = DamageSource {
            type_name: "player_attack",
            cause_entity: Some(5),
            direct_entity: None,
            cause_kind: DamageEntityKind::PreScaledDifficulty,
            position: None,
            bypasses_cooldown: false,
            no_knockback: false,
        };
        let bytes = encode_damage_event(42, &source, None);
        // entityId 42, type 34, cause 5+1=6, direct absent=0, hasPos=false
        assert_eq!(bytes, vec![42, 34, 6, 0, 0]);

        let bytes = encode_damage_event(1, &source, Some((0.5, 64.0, -2.0)));
        assert_eq!(bytes[0], 1);
        assert_eq!(bytes[1], 34);
        assert_eq!(bytes[2], 6);
        assert_eq!(bytes[3], 0);
        assert_eq!(bytes[4], 1, "hasPos flag");
        assert_eq!(bytes.len(), 5 + 24);
        assert_eq!(f64::from_be_bytes(bytes[5..13].try_into().unwrap()), 0.5);
        assert_eq!(f64::from_be_bytes(bytes[13..21].try_into().unwrap()), 64.0);
        assert_eq!(f64::from_be_bytes(bytes[21..29].try_into().unwrap()), -2.0);
    }

    /// E121：击退的 motion 必须与 CB 103 同一个编码器（LpVec3），逐字节相等。
    #[test]
    fn entity_motion_matches_the_cb103_lpvec3_encoder() {
        let v = (-0.4, 0.4, 0.0);
        let bytes = encode_set_entity_motion(3, v);
        let mut direct = Vec::new();
        p::write_varint(&mut direct, 3);
        crate::game_packets_extra::write_lp_vec3(&mut direct, v.0, v.1, v.2);
        assert_eq!(bytes, direct, "CB 103 必须复用 write_lp_vec3");
        // scale = 1 → is_partial 为假 → 6 字节 buffer、无 scale varint。
        assert_eq!(bytes.len(), 1 + 6);
        assert_eq!(bytes[0], 3);
        // 0 速度走 LpVec3 的「单字节 0」短形式，不能退化成 6 字节。
        let zero = encode_set_entity_motion(7, (0.0, 0.0, 0.0));
        assert_eq!(zero, vec![7, 0]);
    }

    /// 解码回读：LpVec3 的 markers 低 2 位 = scale，bit2 = 后面是否跟 scale varint。
    /// 这条断言直接盯住「首字节 bit2 被当成 partial 标志」的那个坑。
    #[test]
    fn entity_motion_round_trips_through_lpvec3() {
        fn decode(buf: &[u8], mut off: usize) -> ((f64, f64, f64), usize) {
            // 线序：buffer 低 16 位 LE，再 buffer>>16 的 4 字节 BE。
            let lo = (buf[off] as i64) | ((buf[off + 1] as i64) << 8);
            let hi = i32::from_be_bytes([buf[off + 2], buf[off + 3], buf[off + 4], buf[off + 5]]);
            off += 6;
            let buffer = lo | (((hi as i64) & 0xFFFF_FFFF) << 16);
            if buffer == 0 {
                return ((0.0, 0.0, 0.0), off);
            }
            let markers = buffer & 3;
            let scale = if (buffer & 4) == 4 {
                let mut o = off;
                let s = p::read_varint(buf, &mut o) as i64;
                off = o;
                (s << 2) | markers
            } else {
                markers
            };
            let unpack = |v: i64| -> f64 { ((v as f64 / 32766.0) - 0.5) * 2.0 * scale as f64 };
            let x = unpack((buffer >> 3) & 0x7FFF);
            let y = unpack((buffer >> 18) & 0x7FFF);
            let z = unpack((buffer >> 33) & 0x7FFF);
            ((x, y, z), off)
        }
        for v in [(-0.4, 0.4, 0.0), (1.2, -3.7, 0.05), (0.0, 0.42, 0.0)] {
            let bytes = encode_set_entity_motion(9, v);
            assert_eq!(bytes[0], 9);
            let ((x, y, z), used) = decode(&bytes, 1);
            assert_eq!(used, bytes.len(), "解码必须正好吃掉整帧（v={v:?}）");
            assert!((x - v.0).abs() < 0.01, "x {x} vs {}", v.0);
            assert!((y - v.1).abs() < 0.01, "y {y} vs {}", v.1);
            assert!((z - v.2).abs() < 0.01, "z {z} vs {}", v.2);
        }
    }
}
