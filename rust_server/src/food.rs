//! 饥饿系统：`FoodData` 的服务端镜像（M1-5）。
//!
//! 取证来源（26.3 反编译）：
//! - `FoodData#tick`（`FoodData.java:35-84`）——疲劳消耗、两档自然回血、饿伤。
//! - `FoodData#add` / `#eat`（`:24-33`）——进食回复，`saturationByModifier`
//!   = `nutrition * modifier * 2`（`FoodConstants.java:31-33`）。
//! - `FoodConstants`：`EXHAUSTION_DROP=4`、`MAX_SATURATION=20`、
//!   `HEALTH_TICK_COUNT=80`、`HEALTH_TICK_COUNT_SATURATED=10`、`HEAL_LEVEL=18`、
//!   `EXHAUSTION_HEAL=6`、`EXHAUSTION_JUMP=0.05`、`EXHAUSTION_SPRINT_JUMP=0.2`、
//!   `EXHAUSTION_MINE=0.005`、`EXHAUSTION_ATTACK=0.1`、`EXHAUSTION_WALK=0`。
//! - `ServerPlayer#checkMovementStatistics`（`:1562-1627`）——冲刺 0.1/米、
//!   游泳 0.01/米（其余 0）。
//! - `Player#causeFoodExhaustion`（`:1511-1515`）——**无敌（创造/旁观）玩家不累积疲劳**。
//! - `Player#isHurt`（`:1529-1531`）——`0 < health < maxHealth`（**不是** `hurtTime > 0`）。
//!
//! 边界（写清楚，别当成完整饥饿系统）：
//! 1. 只有 `starve` 一种饿伤来源；和平难度不扣饥饿、也不饿伤。
//! 2. 跳跃/攻击/骑马等疲劳源没有接线（玩家速度由客户端权威，服务端看不到跳跃）；
//!    已接的是**挖掘**（0.005/次）与**冲刺移动**（0.1/米）。
//! 3. `eat()` 没有食物注册表，靠调用方给 `(nutrition, saturation_modifier)`。
//! 4. 自然回血只看 `naturalRegen` 全局开关，不回查 `GameRules`（本仓还没有规则系统）。

use crate::vitals::{Vitals, MAX_FOOD, MAX_HEALTH};

/// `FoodConstants.MAX_SATURATION`。
pub const MAX_SATURATION: f32 = 20.0;
/// `FoodConstants.EXHAUSTION_DROP`：疲劳超过它才"结算"一次。
pub const EXHAUSTION_DROP: f32 = 4.0;
/// `FoodData.addExhaustion` 的上限（`:106`）。
pub const EXHAUSTION_CAP: f32 = 40.0;
/// `FoodConstants.HEALTH_TICK_COUNT`。
pub const HEALTH_TICK_COUNT: i32 = 80;
/// `FoodConstants.HEALTH_TICK_COUNT_SATURATED`。
pub const HEALTH_TICK_COUNT_SATURATED: i32 = 10;
/// `FoodConstants.HEAL_LEVEL`：饥饿 >= 18 才走第二档回血。
pub const HEAL_LEVEL: i32 = 18;
/// `FoodConstants.EXHAUSTION_HEAL`：一次回血消耗的疲劳。
pub const EXHAUSTION_HEAL: f32 = 6.0;
/// `FoodConstants.EXHAUSTION_MINE`。
pub const EXHAUSTION_MINE: f32 = 0.005;
/// `FoodConstants.EXHAUSTION_ATTACK`。
pub const EXHAUSTION_ATTACK: f32 = 0.1;
/// `FoodConstants.EXHAUSTION_SPRINT_JUMP` / `EXHAUSTION_JUMP`（未接线，留给跳跃）。
pub const EXHAUSTION_SPRINT_JUMP: f32 = 0.2;
pub const EXHAUSTION_JUMP: f32 = 0.05;

/// `Difficulty` 的四个等级（原版顺序 `PEACEFUL/EASY/NORMAL/HARD`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Difficulty {
    Peaceful,
    Easy,
    #[default]
    Normal,
    Hard,
}

impl Difficulty {
    pub fn id(self) -> u8 {
        match self {
            Difficulty::Peaceful => 0,
            Difficulty::Easy => 1,
            Difficulty::Normal => 2,
            Difficulty::Hard => 3,
        }
    }

    pub fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Difficulty::Peaceful,
            1 => Difficulty::Easy,
            2 => Difficulty::Normal,
            3 => Difficulty::Hard,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Difficulty::Peaceful => "peaceful",
            Difficulty::Easy => "easy",
            Difficulty::Normal => "normal",
            Difficulty::Hard => "hard",
        }
    }

    /// E121: `server.properties` 的 `difficulty` 字面值 → 难度。
    /// 也接受数字写法（`difficulty=1`），与 vanilla 的命令行/属性解析一致。
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "peaceful" | "0" => Some(Difficulty::Peaceful),
            "easy" | "1" => Some(Difficulty::Easy),
            "normal" | "2" => Some(Difficulty::Normal),
            "hard" | "3" => Some(Difficulty::Hard),
            _ => None,
        }
    }
}

/// 一次 `FoodData#tick` 的结果。血量变化由 `sync_vitals` 的 diff 负责发 CB 95，
/// 这里只把「需要外部副作用」的部分（饿伤）交给调用方。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FoodTick {
    /// 无事发生（含"只在累加计时器"）。
    Idle,
    /// 自然回血触发，`amount` 是实际回复量。
    Healed(f32),
    /// 饿伤触发：调用方要跑 `hurtServer(starve, 1.0)`。
    Starve,
}

/// `FoodData#addExhaustion`：累加并夹到 40。
pub fn add_exhaustion(vitals: &mut Vitals, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    vitals.exhaustion = (vitals.exhaustion + amount).min(EXHAUSTION_CAP);
}

/// `Player#causeFoodExhaustion`：**无敌（创造/旁观）玩家不累积疲劳**。
pub fn cause_exhaustion(vitals: &mut Vitals, amount: f32) {
    if vitals.abilities().invulnerable {
        return;
    }
    add_exhaustion(vitals, amount);
}

/// `FoodData#add`：`foodLevel` 夹 `[0,20]`，`saturation` 夹 `[0, foodLevel]`。
fn add(vitals: &mut Vitals, food: i32, saturation: f32) {
    vitals.food = (vitals.food + food).clamp(0, MAX_FOOD);
    vitals.saturation = (vitals.saturation + saturation).clamp(0.0, vitals.food as f32);
}

/// `FoodConstants.saturationByModifier`：`nutrition * modifier * 2`。
pub fn saturation_by_modifier(nutrition: i32, modifier: f32) -> f32 {
    nutrition as f32 * modifier * 2.0
}

/// Whether this stack can complete a `use_item` food action: it needs either a
/// FOOD component or a static `FOODS` entry for its item id.
pub fn is_edible_stack(stack: &crate::inventory::Stack) -> bool {
    if matches!(
        stack.effective_value(component_core::component_ids::FOOD),
        Some(component_core::Value::Food(_))
    ) {
        return true;
    }
    let Some(item) = stack.item else { return false };
    crate::food_data::FOODS.iter().any(|(id, _, _)| *id == item)
}

/// The stack's effective `canAlwaysEat`: the FOOD component wins over the static
/// table, and registry foods are never always-edible.
pub fn stack_can_always_eat(stack: &crate::inventory::Stack) -> bool {
    match stack.effective_value(component_core::component_ids::FOOD) {
        Some(component_core::Value::Food(food)) => food.can_always_eat,
        _ => false,
    }
}

/// `FoodData#eat(int, float)`。
pub fn eat(vitals: &mut Vitals, nutrition: i32, saturation_modifier: f32) {
    add(
        vitals,
        nutrition,
        saturation_by_modifier(nutrition, saturation_modifier),
    );
}

/// `FoodData#eat(FoodProperties)`：调用方已经把 `saturation` 算好了。
pub fn eat_properties(vitals: &mut Vitals, nutrition: i32, saturation: f32) {
    add(vitals, nutrition, saturation);
}

/// 吃一个注册表里的食物（26.3 `Foods.java` / `Items.java` 的真实数值）。
/// 返回 `false` = 不是食物 / 饥饿已满（原版 `Player#canEat`）。
pub fn eat_item(vitals: &mut Vitals, item: u32) -> bool {
    let Some(&(_, nutrition, modifier)) = crate::food_data::FOODS
        .iter()
        .find(|(id, _, _)| *id == item)
    else {
        return false;
    };
    // Registry food has `canAlwaysEat = false`, but `Player#canEat` also lets an
    // invulnerable player eat while full, so gate on `can_eat`, not on fullness alone.
    if !can_eat(vitals, false) {
        return false;
    }
    eat(vitals, nutrition, modifier);
    true
}

/// R04.4.1: the item-use duration in ticks for a stack that is being consumed.
///
/// Native 26.3: `Consumable.consumeTicks()` multiplies as `f32` and converts to
/// `i32` (JVM truncation toward zero), defaulting to
/// `DEFAULT_CONSUME_SECONDS = 1.6f` (32 ticks).  A stack with a CONSUMABLE patch reports
/// its own value.  Falls back to the food default when the component is absent.
pub fn consume_ticks(stack: &crate::inventory::Stack) -> i32 {
    match stack.effective_value(component_core::component_ids::CONSUMABLE) {
        Some(component_core::Value::Consumable(c)) => c.use_ticks(),
        _ => component_core::Consumable::food_default().use_ticks(),
    }
}

/// R04.4.1: `eat` honouring a per-stack `FOOD` component (id 23).
///
/// `FoodProperties` is a data component, so a stack that carries one overrides the
/// item prototype.  `FOODS` remains the registry default for stacks without a patch.
/// Returns `false` when the player cannot eat or the stack carries no food.
pub fn eat_stack(vitals: &mut Vitals, stack: &crate::inventory::Stack) -> bool {
    let Some(item) = stack.item else { return false; };
    // A component patch on the stack wins over the registry default.
    if let Some(component_core::Value::Food(food)) =
        stack.effective_value(component_core::component_ids::FOOD)
    {
        if !can_eat(vitals, food.can_always_eat) {
            return false;
        }
        eat_properties(vitals, food.nutrition, food.saturation());
        return true;
    }
    eat_item(vitals, item)
}

/// `Consumable#canConsume`: FOOD is an admission rule only when the effective
/// component is present. A non-food CONSUMABLE (for example a potion) does not
/// require hunger capacity.
pub fn can_consume(vitals: &Vitals, stack: &crate::inventory::Stack) -> bool {
    match stack.effective_value(component_core::component_ids::FOOD) {
        Some(component_core::Value::Food(food)) => can_eat(vitals, food.can_always_eat),
        _ => true,
    }
}

/// Apply the optional FOOD listener without rechecking start-use admission.
/// A consumable without FOOD completes without changing hunger.
pub fn apply_food_on_consume(vitals: &mut Vitals, stack: &crate::inventory::Stack) -> bool {
    match stack.effective_value(component_core::component_ids::FOOD) {
        Some(component_core::Value::Food(food)) => {
            eat_properties(vitals, food.nutrition, food.saturation());
            true
        }
        // A removed or absent FOOD component has no nutrition listener. In
        // particular, do not resurrect a static Foods.java default here.
        _ => true,
    }
}

/// `Player#canEat(boolean canAlwaysEat)`:
/// `abilities.invulnerable || canAlwaysEat || foodData.needsFood()`.
///
/// Note there is deliberately **no** nutrition-based condition here: vanilla lets a player
/// begin eating a zero-nutrition item, and `canAlwaysEat` (creative/invulnerable) overrides
/// fullness.
pub fn can_eat(vitals: &Vitals, can_always_eat: bool) -> bool {
    vitals.abilities().invulnerable || can_always_eat || needs_food(vitals)
}

/// How the player was moving during a reported position step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovementKind {
    Swimming,
    UnderWater,
    InWater,
    Climbing,
    Airborne,
    Sprinting,
    Crouching,
    Walking,
}

/// `ServerPlayer#checkMovementStatistics` exhaustion for one movement step.
///
/// `dx`/`dy`/`dz` are the world-space deltas in blocks.  Vanilla computes the distance in
/// **centimetres rounded to an int** and then applies a per-kind coefficient:
///
/// | kind | distance used | coefficient |
/// | --- | --- | --- |
/// | swimming / eye-in-water | 3D | 0.01 |
/// | in water | horizontal | 0.01 |
/// | sprinting | horizontal | 0.1 |
/// | walking / crouching | horizontal | 0.0 |
/// | climbing / airborne | — | none |
pub fn movement_exhaustion(kind: MovementKind, dx: f64, dy: f64, dz: f64) -> f32 {
    // `Math.round(((float) Math.sqrt(...)) * 100.0f)` — note the float cast, which the
    // tests rely on for exactness at small deltas.
    let cm3d = ((dx * dx + dy * dy + dz * dz).sqrt() as f32 * 100.0).round();
    let cm_h = ((dx * dx + dz * dz).sqrt() as f32 * 100.0).round();
    match kind {
        MovementKind::Swimming | MovementKind::UnderWater => {
            if cm3d <= 0.0 { return 0.0; }
            0.01 * cm3d * 0.01
        }
        MovementKind::InWater => {
            if cm_h <= 0.0 { return 0.0; }
            0.01 * cm_h * 0.01
        }
        MovementKind::Sprinting => {
            if cm_h <= 0.0 { return 0.0; }
            0.1 * cm_h * 0.01
        }
        // Crouching and walking both use a 0.0 coefficient: vanilla still calls
        // causeFoodExhaustion, but it adds nothing.  Climbing and airborne add nothing.
        MovementKind::Crouching | MovementKind::Walking
        | MovementKind::Climbing | MovementKind::Airborne => 0.0,
    }
}

/// `FoodData#needsFood`。
pub fn needs_food(vitals: &Vitals) -> bool {
    vitals.food < MAX_FOOD
}

/// `Player#isHurt`：`0 < health < maxHealth`。
pub fn is_hurt(vitals: &Vitals) -> bool {
    vitals.health > 0.0 && vitals.health < MAX_HEALTH
}

/// `FoodData#tick`（`FoodData.java:35-84`）的逐行镜像。
///
/// 结构刻意与源码一致：疲劳段**不 return**，后面三段用 `return` 互斥。
pub fn tick(vitals: &mut Vitals, difficulty: Difficulty, natural_regen: bool) -> FoodTick {
    // 1) 疲劳结算：超过 4 点先扣 4；有饱和度扣 1 点饱和度，否则（非和平）扣 1 点饥饿。
    if vitals.exhaustion > EXHAUSTION_DROP {
        vitals.exhaustion -= EXHAUSTION_DROP;
        if vitals.saturation > 0.0 {
            vitals.saturation = (vitals.saturation - 1.0).max(0.0);
        } else if difficulty != Difficulty::Peaceful {
            vitals.food = (vitals.food - 1).max(0);
        }
    }

    let hurt = is_hurt(vitals);

    // 2) 满饥饿 + 有饱和度：每 10 tick 回 1 血，消耗 min(saturation, 6) 点疲劳。
    if natural_regen && vitals.saturation > 0.0 && hurt && vitals.food >= MAX_FOOD {
        vitals.food_tick_timer += 1;
        if vitals.food_tick_timer >= HEALTH_TICK_COUNT_SATURATED {
            let spent = vitals.saturation.min(EXHAUSTION_HEAL);
            let healed = vitals.heal(spent / EXHAUSTION_HEAL);
            add_exhaustion(vitals, spent);
            vitals.food_tick_timer = 0;
            return FoodTick::Healed(healed);
        }
        return FoodTick::Idle;
    }

    // 3) 饥饿 >= 18：每 80 tick 回 1 血，消耗 6 点疲劳。
    if natural_regen && vitals.food >= HEAL_LEVEL && hurt {
        vitals.food_tick_timer += 1;
        if vitals.food_tick_timer >= HEALTH_TICK_COUNT {
            let healed = vitals.heal(1.0);
            add_exhaustion(vitals, EXHAUSTION_HEAL);
            vitals.food_tick_timer = 0;
            return FoodTick::Healed(healed);
        }
        return FoodTick::Idle;
    }

    // 4) 饿到底：每 80 tick 一次饿伤，是否真的掉血看难度与剩余血量。
    if vitals.food <= 0 {
        vitals.food_tick_timer += 1;
        if vitals.food_tick_timer >= HEALTH_TICK_COUNT {
            vitals.food_tick_timer = 0;
            let lethal = vitals.health > 10.0
                || difficulty == Difficulty::Hard
                || (vitals.health > 1.0 && difficulty == Difficulty::Normal);
            return if lethal { FoodTick::Starve } else { FoodTick::Idle };
        }
        return FoodTick::Idle;
    }

    vitals.food_tick_timer = 0;
    FoodTick::Idle
}

/// 冲刺移动的疲劳：`0.1f * distanceCm * 0.01f`（`ServerPlayer.java:1617`）。
pub fn sprint_exhaustion(horizontal_distance: f64) -> f32 {
    let cm = (horizontal_distance * 100.0).round() as f32;
    if cm <= 0.0 {
        return 0.0;
    }
    0.1 * cm * 0.01
}

/// 游泳的疲劳：`0.01f * distanceCm * 0.01f`（`ServerPlayer.java:1570`）。
pub fn swim_exhaustion(horizontal_distance: f64) -> f32 {
    let cm = (horizontal_distance * 100.0).round() as f32;
    if cm <= 0.0 {
        return 0.0;
    }
    0.01 * cm * 0.01
}

#[cfg(test)]
mod tests {
    /// R04.4.1: movement exhaustion must cover every branch of
    /// `ServerPlayer#checkMovementStatistics`, not just sprinting.
    ///
    /// Vanilla coefficients: swimming / eye-in-water 0.01 over the **3D** distance,
    /// in-water 0.01 over the horizontal distance, sprinting 0.1, walking/crouching 0.0
    /// times the horizontal distance.  The server previously charged only for sprinting,
    /// so `swim_exhaustion` was dead code and swimming was free.
    #[test]
    fn e323_movement_exhaustion_matches_every_checkMovementStatistics_branch() {
        // 1 block forward, no vertical component: 100 cm.
        let f = movement_exhaustion(MovementKind::Sprinting, 1.0, 0.0, 0.0);
        assert!((f - 0.1).abs() < 1e-6, "sprint 100cm -> 0.1, got {f}");

        // In water uses the horizontal distance with the 0.01 coefficient.
        let w = movement_exhaustion(MovementKind::InWater, 1.0, 0.0, 0.0);
        assert!((w - 0.01).abs() < 1e-6, "walk-in-water 100cm -> 0.01, got {w}");

        // Swimming and eye-in-water use the FULL 3D distance, so vertical motion counts.
        let s_flat = movement_exhaustion(MovementKind::Swimming, 1.0, 0.0, 0.0);
        assert!((s_flat - 0.01).abs() < 1e-6, "swim 100cm flat -> 0.01, got {s_flat}");
        let s_vert = movement_exhaustion(MovementKind::Swimming, 0.0, 1.0, 0.0);
        assert!(
            (s_vert - 0.01).abs() < 1e-6,
            "swimming STRAIGHT UP 100cm must cost too (3D distance), got {s_vert}"
        );
        let u = movement_exhaustion(MovementKind::UnderWater, 0.0, 0.0, 1.0);
        assert!((u - 0.01).abs() < 1e-6, "eye-in-water 3D distance counts, got {u}");

        // Walking and crouching multiply by 0.0 -> nothing, but they are distinct kinds.
        assert_eq!(movement_exhaustion(MovementKind::Walking, 1.0, 0.0, 0.0), 0.0);
        assert_eq!(movement_exhaustion(MovementKind::Crouching, 1.0, 0.0, 0.0), 0.0);
        // Climbing and airborne add nothing.
        assert_eq!(movement_exhaustion(MovementKind::Climbing, 0.0, 1.0, 0.0), 0.0);
        assert_eq!(movement_exhaustion(MovementKind::Airborne, 1.0, 0.0, 0.0), 0.0);

        // No movement -> no exhaustion, for every kind.
        for kind in [
            MovementKind::Swimming, MovementKind::UnderWater, MovementKind::InWater,
            MovementKind::Climbing, MovementKind::Airborne, MovementKind::Sprinting,
            MovementKind::Crouching, MovementKind::Walking,
        ] {
            assert_eq!(movement_exhaustion(kind, 0.0, 0.0, 0.0), 0.0, "{kind:?}");
        }

        // Swimming must cost strictly less than sprinting for the same horizontal move,
        // and the in-water case must differ from the swimming case once dy != 0.
        assert!(
            movement_exhaustion(MovementKind::Swimming, 1.0, 0.0, 0.0)
                < movement_exhaustion(MovementKind::Sprinting, 1.0, 0.0, 0.0)
        );
        assert_ne!(
            movement_exhaustion(MovementKind::Swimming, 0.0, 1.0, 0.0),
            movement_exhaustion(MovementKind::InWater, 0.0, 1.0, 0.0),
            "3D vs horizontal distance must differ when moving vertically"
        );
    }

    /// R04.4.1: `canEat` must match vanilla exactly —
    /// `abilities.invulnerable || canAlwaysEat || foodData.needsFood()`.
    ///
    /// The previous implementation omitted the invulnerable (creative/spectator) branch and
    /// invented a `food <= 0 && nutrition <= 0` refusal that vanilla does not have.
    #[test]
    fn e315_can_eat_matches_vanilla_invulnerable_and_nutrition_rules() {
        use component_core::{FoodProperties, Patch, Value};
        use component_core::component_ids::FOOD;
        use crate::vitals::GameMode;

        let apple = crate::items::item_registry().id_of("apple").expect("apple") as u32;

        // --- a FULL survival player cannot eat a plain (canAlwaysEat = false) food
        let mut full = Vitals::default();
        full.food = MAX_FOOD;
        full.saturation = 20.0;
        let plain = crate::inventory::Stack::of(apple, 1);
        assert!(
            !can_eat(&full, false),
            "a full survival player cannot eat ordinary food"
        );

        // --- the SAME full player in creative (invulnerable) CAN eat: this is the branch
        //     the old code was missing.
        let mut creative_full = Vitals::default();
        creative_full.food = MAX_FOOD;
        creative_full.saturation = 20.0;
        creative_full.set_game_mode(GameMode::Creative);
        assert!(
            creative_full.abilities().invulnerable,
            "sanity: creative is invulnerable"
        );
        assert!(
            can_eat(&creative_full, false),
            "vanilla canEat allows an invulnerable player to eat regardless of fullness"
        );
        // and eating through the stack path must therefore succeed
        let mut creative_full2 = Vitals::default();
        creative_full2.food = MAX_FOOD;
        creative_full2.saturation = 20.0;
        creative_full2.set_game_mode(GameMode::Creative);
        assert!(
            eat_stack(&mut creative_full2, &plain),
            "a creative player can eat a plain apple"
        );

        // --- canAlwaysEat wins for a full survival player
        assert!(can_eat(&full, true), "canAlwaysEat overrides fullness");

        // --- a hungry player can eat
        let mut hungry = Vitals::default();
        hungry.food = 3;
        assert!(can_eat(&hungry, false), "a hungry player can eat");

        // --- vanilla has NO nutrition-based refusal: a zero-nutrition food is edible for a
        //     hungry player.  The old code wrongly refused this.
        let zero = crate::inventory::Stack::with_patch(
            apple,
            1,
            {
                let mut p = Patch::default();
                p.set(FOOD, Value::Food(FoodProperties::new(0, 0.0, false)));
                p
            },
        );
        let mut hungry2 = Vitals::default();
        hungry2.food = 3;
        assert!(
            can_eat(&hungry2, false),
            "canEat must not depend on nutrition"
        );
        assert!(
            eat_stack(&mut hungry2, &zero),
            "a zero-nutrition food is still edible when hungry (vanilla has no such refusal)"
        );
    }

    /// R04.4.1: a per-stack `CONSUMABLE` patch changes the reported consume duration.
    ///
    /// This closes the loop on E311's recorded gap ("eating is instantaneous because
    /// CONSUMABLE is not modelled"): the duration is now observable per stack.  It is
    /// still NOT enforced by a multi-tick use state, which this server has no runtime for.
    #[test]
    fn e313_consumable_component_changes_the_reported_consume_duration() {
        use component_core::{Consumable, Patch, Value};
        use component_core::component_ids::CONSUMABLE;

        let apple = crate::items::item_registry().id_of("apple").expect("apple") as u32;

        // No component: the native default (1.6s -> 32 ticks).
        let plain = crate::inventory::Stack::of(apple, 1);
        assert_eq!(consume_ticks(&plain), 32, "native default is 32 ticks");

        // A patch with a shorter duration must be reported.
        let quick = Consumable {
            consume_seconds_bits: 0.5f32.to_bits(),
            animation: 1,
            has_consume_particles: true,
            ..Consumable::food_default()
        };
        assert_eq!(quick.use_ticks(), 10, "native float-to-int duration is 10 ticks");
        let mut patch = Patch::default();
        patch.set(CONSUMABLE, Value::Consumable(quick));
        let fast = crate::inventory::Stack::with_patch(apple, 1, patch);
        assert_eq!(
            consume_ticks(&fast),
            10,
            "the CONSUMABLE component must override the default duration"
        );

        // A longer one too, so the test cannot pass on a constant.
        let slow = Consumable {
            consume_seconds_bits: 3.2f32.to_bits(),
            animation: 2,
            has_consume_particles: false,
            ..Consumable::food_default()
        };
        assert_eq!(slow.use_ticks(), 64, "native float-to-int duration is 64 ticks");
        let mut patch2 = Patch::default();
        patch2.set(CONSUMABLE, Value::Consumable(slow));
        let slow_stack = crate::inventory::Stack::with_patch(apple, 1, patch2);
        assert_eq!(consume_ticks(&slow_stack), 64, "a longer duration is also honoured");
        assert_ne!(
            consume_ticks(&fast),
            consume_ticks(&slow_stack),
            "the duration must actually vary with the component"
        );
    }

    /// R04.4.1: a per-stack `FOOD` component must actually affect eating.
    ///
    /// This is the "real consumer" half of modelling the component: the codec test in
    /// component_core proves it persists, and this proves the game observes it.  A stack
    /// with a patched FOOD must use the patched nutrition/saturation, and `canAlwaysEat`
    /// must let a full player keep eating.
    #[test]
    fn e311_food_component_overrides_the_static_food_table() {
        use component_core::{FoodProperties, Patch, Value};
        use component_core::component_ids::FOOD;

        // A hungry player on an item that IS in the static table (apple).
        let apple = crate::items::item_registry().id_of("apple").expect("apple") as u32;
        let plain = crate::inventory::Stack::of(apple, 1);
        let mut v = Vitals::default();
        v.food = 4;
        v.saturation = 0.0;
        let before_food = v.food;
        assert!(eat_stack(&mut v, &plain), "a plain apple is edible");
        let plain_gain = v.food - before_food;
        assert!(plain_gain > 0, "the static table path still works");

        // Same item, but carrying a FOOD patch with a much larger nutrition.
        let mut patch = Patch::default();
        patch.set(FOOD, Value::Food(FoodProperties::new(20, 1.0, true)));
        let mut v2 = Vitals::default();
        v2.food = 4;
        v2.saturation = 0.0;
        let boosted = crate::inventory::Stack::with_patch(apple, 1, patch.clone());
        assert!(eat_stack(&mut v2, &boosted), "the patched stack is edible");
        assert!(
            v2.food - 4 > plain_gain,
            "the FOOD component must override the static nutrition \
             (patched {} vs plain {})",
            v2.food - 4,
            plain_gain
        );

        // canAlwaysEat = true lets a FULL player eat; the plain apple cannot.
        let mut full = Vitals::default();
        full.food = MAX_FOOD;
        full.saturation = 20.0;
        assert!(!eat_stack(&mut full, &plain), "a full player cannot eat a plain apple");
        let mut full2 = Vitals::default();
        full2.food = MAX_FOOD;
        full2.saturation = 20.0;
        assert!(
            eat_stack(&mut full2, &boosted),
            "canAlwaysEat must allow eating while full"
        );

        // canAlwaysEat = false on a full player must refuse.
        let mut patch3 = Patch::default();
        patch3.set(FOOD, Value::Food(FoodProperties::new(5, 0.5, false)));
        let not_always = crate::inventory::Stack::with_patch(apple, 1, patch3);
        let mut full3 = Vitals::default();
        full3.food = MAX_FOOD;
        full3.saturation = 20.0;
        assert!(
            !eat_stack(&mut full3, &not_always),
            "canAlwaysEat = false must not allow eating while full"
        );
    }

    use super::*;
    use crate::vitals::Vitals;

    fn hungry(food: i32, saturation: f32) -> Vitals {
        Vitals { food, saturation, ..Vitals::default() }
    }

    #[test]
    fn exhaustion_over_four_is_dropped_one_saturation_at_a_time() {
        let mut v = hungry(20, 5.0);
        add_exhaustion(&mut v, 4.5);
        tick(&mut v, Difficulty::Normal, true);
        assert_eq!(v.exhaustion, 0.5);
        assert_eq!(v.saturation, 4.0);
        assert_eq!(v.food, 20, "saturation absorbs the drop first");
    }

    #[test]
    fn without_saturation_exhaustion_eats_a_food_point() {
        let mut v = hungry(20, 0.0);
        add_exhaustion(&mut v, 5.0);
        tick(&mut v, Difficulty::Normal, true);
        assert_eq!(v.food, 19);
        assert_eq!(v.saturation, 0.0);
    }

    #[test]
    fn peaceful_does_not_drain_food() {
        let mut v = hungry(20, 0.0);
        add_exhaustion(&mut v, 5.0);
        tick(&mut v, Difficulty::Peaceful, true);
        assert_eq!(v.food, 20, "peaceful keeps the food bar full");
    }

    #[test]
    fn exhaustion_caps_at_forty() {
        let mut v = hungry(20, 20.0);
        add_exhaustion(&mut v, 100.0);
        assert_eq!(v.exhaustion, EXHAUSTION_CAP);
    }

    #[test]
    fn saturated_regeneration_heals_every_ten_ticks() {
        let mut v = hungry(20, 6.0);
        v.health = 10.0;
        for _ in 0..9 {
            assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Idle);
        }
        assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Healed(1.0));
        assert_eq!(v.health, 11.0);
        // 消耗了 6 点疲劳（此时疲劳还没被下一 tick 结算）
        assert_eq!(v.exhaustion, 6.0);
        assert_eq!(v.food_tick_timer, 0);
    }

    #[test]
    fn saturated_regeneration_uses_the_remaining_saturation() {
        let mut v = hungry(20, 3.0);
        v.health = 19.0;
        for _ in 0..10 {
            tick(&mut v, Difficulty::Normal, true);
        }
        // spent = min(3, 6) = 3 → heal(3/6) = 0.5
        assert_eq!(v.health, 19.5);
        assert_eq!(v.exhaustion, 3.0);
    }

    #[test]
    fn low_food_regeneration_heals_every_eighty_ticks() {
        let mut v = hungry(18, 0.0);
        v.health = 10.0;
        for _ in 0..79 {
            assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Idle);
        }
        assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Healed(1.0));
        assert_eq!(v.health, 11.0);
        assert_eq!(v.exhaustion, EXHAUSTION_HEAL);
    }

    #[test]
    fn saturation_tier_wins_over_the_low_food_tier() {
        // food 20 且 saturation > 0 → 走 10 tick，不走 80 tick
        let mut v = hungry(20, 5.0);
        v.health = 5.0;
        for _ in 0..10 {
            tick(&mut v, Difficulty::Normal, true);
        }
        assert!(v.health > 5.0, "saturated tier healed");
    }

    #[test]
    fn no_regeneration_when_the_player_is_full() {
        let mut v = hungry(20, 5.0);
        for _ in 0..200 {
            assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Idle);
        }
        assert_eq!(v.health, MAX_HEALTH);
        assert_eq!(v.food_tick_timer, 0, "timer keeps resetting while full");
    }

    #[test]
    fn natural_regeneration_off_stops_both_heal_tiers() {
        let mut v = hungry(20, 5.0);
        v.health = 5.0;
        for _ in 0..200 {
            assert_eq!(tick(&mut v, Difficulty::Normal, false), FoodTick::Idle);
        }
        assert_eq!(v.health, 5.0);
    }

    #[test]
    fn starvation_hurts_every_eighty_ticks_on_normal() {
        let mut v = hungry(0, 0.0);
        v.health = 20.0;
        for _ in 0..79 {
            assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Idle);
        }
        assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Starve);
        assert_eq!(v.food_tick_timer, 0);
    }

    #[test]
    fn starvation_threshold_depends_on_difficulty_and_health() {
        // 血量 > 10 → 任何难度都饿伤
        let mut v = hungry(0, 0.0);
        v.health = 11.0;
        v.food_tick_timer = HEALTH_TICK_COUNT - 1;
        assert_eq!(tick(&mut v, Difficulty::Easy, true), FoodTick::Starve);

        // 血量 5、简单难度 → 不饿伤（可能饿死自己，但 vanilla 不让）
        let mut v = hungry(0, 0.0);
        v.health = 5.0;
        v.food_tick_timer = HEALTH_TICK_COUNT - 1;
        assert_eq!(tick(&mut v, Difficulty::Easy, true), FoodTick::Idle);

        // 血量 5、普通难度（> 1）→ 饿伤
        let mut v = hungry(0, 0.0);
        v.health = 5.0;
        v.food_tick_timer = HEALTH_TICK_COUNT - 1;
        assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Starve);

        // 血量 5、困难难度 → 饿伤
        let mut v = hungry(0, 0.0);
        v.health = 5.0;
        v.food_tick_timer = HEALTH_TICK_COUNT - 1;
        assert_eq!(tick(&mut v, Difficulty::Hard, true), FoodTick::Starve);

        // 血量 1、普通难度 → 不饿伤（> 1 不成立）
        let mut v = hungry(0, 0.0);
        v.health = 1.0;
        v.food_tick_timer = HEALTH_TICK_COUNT - 1;
        assert_eq!(tick(&mut v, Difficulty::Normal, true), FoodTick::Idle);
    }

    #[test]
    fn eating_restores_food_and_saturation_with_vanilla_clamps() {
        let mut v = hungry(10, 0.0);
        // 熟牛排：nutrition 8、saturation modifier 0.8 → 12.8
        eat(&mut v, 8, 0.8);
        assert_eq!(v.food, 18);
        assert_eq!(v.saturation, 12.8);

        // 饱和度高过饥饿时夹到 foodLevel
        let mut v = hungry(19, 19.0);
        eat(&mut v, 8, 1.0);
        assert_eq!(v.food, 20);
        assert_eq!(v.saturation, 20.0, "saturation clamps to food level");

        // 满饥饿时再吃只涨饱和度
        let mut v = hungry(20, 0.0);
        eat(&mut v, 4, 0.5);
        assert_eq!(v.food, 20);
        assert_eq!(v.saturation, 4.0);
    }

    #[test]
    fn creative_players_do_not_accumulate_exhaustion() {
        let mut v = Vitals::default();
        v.set_game_mode(crate::vitals::GameMode::Creative);
        cause_exhaustion(&mut v, 10.0);
        assert_eq!(v.exhaustion, 0.0, "abilities.invulnerable blocks it");
    }

    #[test]
    fn eating_a_generated_food_item_restores_nutrition_and_saturation() {
        let mut v = hungry(10, 0.0);
        let bread = crate::items::item_registry().id_of("bread").unwrap() as u32;
        assert!(eat_item(&mut v, bread));
        assert_eq!(v.food, 15, "bread has nutrition 5");
        assert!((v.saturation - 6.0).abs() < 1e-3, "5 * 0.6 * 2 = 6");
        // 满饥饿时不能吃
        let mut full = Vitals::default();
        assert!(!eat_item(&mut full, bread));
        // 非食物
        let dirt = crate::items::item_registry().id_of("dirt").unwrap() as u32;
        assert!(!eat_item(&mut v, dirt));
    }

    #[test]
    fn sprint_exhaustion_matches_the_per_centimetre_formula() {
        // 1 米 = 100 cm → 0.1 * 100 * 0.01 = 0.1
        assert!((sprint_exhaustion(1.0) - 0.1).abs() < 1e-6);
        assert!((sprint_exhaustion(10.0) - 1.0).abs() < 1e-6);
        assert_eq!(sprint_exhaustion(0.0), 0.0);
        // 游泳是冲刺的 1/10
        assert!((swim_exhaustion(1.0) - 0.01).abs() < 1e-6);
    }

    #[test]
    fn is_hurt_only_counts_missing_health() {
        let mut v = Vitals::default();
        assert!(!is_hurt(&v));
        v.health = 19.0;
        assert!(is_hurt(&v));
        // hurtTime 与 isHurt 无关（原版是 health 判定）
        v.health = MAX_HEALTH;
        v.hurt_time = 10;
        assert!(!is_hurt(&v));
    }
}
