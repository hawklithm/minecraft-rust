//! E127: 幼崽元数据 / 驯服 / 村民交易（26.3 protocol 777）。
//!
//! 取证（`work/jadx-out/sources/` + E119 式 jshell 反射 dump，见
//! `work/FINDINGS_LEDGER.md` E127）：
//! * `ClientboundSetEntityDataPacket.java:22,57-80` —— CB **101**（旧文档写
//!   的 CB 90 是历史号；26.3 里 90 = `set_border_center`）。payload =
//!   `[varint entityId]` + 若干 `[u8 index][varint serializerId][value]` + `0xFF`。
//! * `SynchedEntityData.java:164-172,175-185` —— `DataValue.write` 逐条写
//!   `writeByte(id)` / `writeVarInt(serializerId)` / codec 值；索引无符号 ≤254，
//!   255 是 EOF_MARKER（`:20`）。
//! * `ClassTreeIdRegistry.java:13-41` + 运行时 dump 三方互证 ——
//!   `Entity` 0..7 / `LivingEntity` 8..14 / `Mob` 15 /
//!   **`AgeableMob.DATA_BABY_ID = 16`** / `AGE_LOCKED` 17 /
//!   `TamableAnimal.DATA_FLAGS_ID = 18` / `DATA_OWNERUUID_ID = 19`。
//! * `entity_data_serializers_data.rs` 注册序：BYTE=0、INT=1、
//!   **BOOLEAN=8**（`EntityDataSerializers.java:93` 单字节）、
//!   **OPTIONAL_LIVING_ENTITY_REFERENCE=13**、VILLAGER_DATA=18。
//! * `TamableAnimal.java:114-128,140-151` —— tame 位 `0x04`、sitting 位 `0x01`；
//!   `EntityReference.java:25-36` + `UUIDUtil.java:60-71` —— owner present 值
//!   = `0x01 + 16 字节 UUID`（不是 entity id varint）。
//! * `Wolf.java:509-527` / `Cat.java:445-495` —— 骨 / 鱼消耗 1 个，
//!   `random.nextInt(3) == 0`（1/3）成功，广播 entity_event 7（heart）/ 6（smoke）。
//! * `Merchant.java:41-50` + `ServerPlayer.java:1473-1497` —— 打开交易先发
//!   CB 60 `open_screen`（menu id **19**），再发 CB 53 `merchant_offers`。
//! * `VillagerTrades.java:368,372,416,418,442,443` —— level-1 三条职业样本。

use crate::protocol as p;

// ── metadata wire ──────────────────────────────────────────────────────────

pub const SER_BYTE: u32 = 0;
pub const SER_INT: u32 = 1;
pub const SER_FLOAT: u32 = 3;
pub const SER_BOOLEAN: u32 = 8;
pub const SER_OPTIONAL_LIVING_ENTITY_REFERENCE: u32 = 13;
pub const SER_VILLAGER_DATA: u32 = 18;

pub const DATA_BABY_ID: u8 = 16;
pub const DATA_HEALTH_ID: u8 = 9;
pub const DATA_TAME_FLAGS: u8 = 18;
pub const DATA_OWNER_UUID: u8 = 19;
pub const DATA_WOLF_COLLAR_COLOR: u8 = 20;
pub const DATA_VILLAGER_DATA: u8 = 19;
pub const DATA_UNHAPPY_COUNTER: u8 = 18;

pub const TAME_FLAG: u8 = 0x04;
pub const SIT_FLAG: u8 = 0x01;

/// CB 101 `set_entity_data` payload：逐条 `[u8 index][varint serializer][bytes]`，
/// 末尾 0xFF。每条值由调用方按 codec 预编码，避免和 `entity_sync.rs` 里
/// 那个漏写 serializer id 的旧 `encode_set_entity_data` 混用。
pub fn encode_metadata(entity_id: u32, items: &[(u8, u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, entity_id);
    for (index, serializer, value) in items {
        out.push(*index);
        p::write_varint(&mut out, *serializer);
        out.extend_from_slice(value);
    }
    out.push(0xFF);
    out
}

/// `AgeableMob.DATA_BABY_ID`：成年 false 是非默认值里**没有**的一项，
/// vanilla `ServerEntity.java:105` 只发 non-default；幼崽首次上 wire 发 true，
/// 长大到 0 时补发 false。
pub fn encode_baby(entity_id: u32, baby: bool) -> Vec<u8> {
    encode_metadata(entity_id, &[(DATA_BABY_ID, SER_BOOLEAN, vec![u8::from(baby)])])
}

/// 驯服后的三条 metadata：flags（BYTE）、owner（optional UUID）、
/// 可选 villager data 走别的函数。
pub fn encode_tame(entity_id: u32, flags: u8, owner: Option<&[u8; 16]>) -> Vec<u8> {
    let mut owner_value = Vec::with_capacity(17);
    match owner {
        Some(uuid) => {
            owner_value.push(1);
            owner_value.extend_from_slice(uuid);
        }
        None => owner_value.push(0),
    }
    encode_metadata(entity_id, &[
        (DATA_TAME_FLAGS, SER_BYTE, vec![flags]),
        (DATA_OWNER_UUID, SER_OPTIONAL_LIVING_ENTITY_REFERENCE, owner_value),
    ])
}

/// `VillagerData.STREAM_CODEC`（`VillagerData.java:44-52`）：
/// `[varint typeId+1][varint professionId+1][varint level]`。
pub fn villager_data_value(villager_type: u32, profession: u32, level: u32) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, villager_type.wrapping_add(1));
    p::write_varint(&mut out, profession.wrapping_add(1));
    p::write_varint(&mut out, level);
    out
}

// ── 驯服状态 ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TameState {
    /// `TamableAnimal.DATA_FLAGS_ID` 的低两位：0x04 tame / 0x01 sitting。
    pub flags: u8,
    pub owner: Option<[u8; 16]>,
    /// `Wolf.DATA_COLLAR_COLOR` (index 20, BYTE). Only the
    /// low 4 bits are meaningful (`DyeColor` ordinal 0..15).
    pub collar: u8,
}

impl TameState {
    pub fn is_tame(&self) -> bool {
        self.flags & TAME_FLAG != 0
    }
    pub fn is_sitting(&self) -> bool {
        self.flags & SIT_FLAG != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TameOutcome {
    /// 物品不是该物种的驯服食物（wolf: bone，cat: cod/salmon）。
    NotTameFood,
    /// 1/3 判定未过，vanilla 发 entity_event 6（smoke），不消耗所有权。
    Failed,
    /// 成功：tame + sitting + owner，vanilla 发 entity_event 7（heart）。
    Tamed(TameState),
    /// 已驯服且主人空手 → 切换坐/站，不消耗物品。
    ToggleSit(TameState),
    /// 不是可驯服物种。
    /// `Wolf#mobInteract`: a dye recoloured the collar.
    CollarChanged(TameState),
    /// A tame animal ate its food and healed (amount in the payload).
    Healed(TameState, u32),
    NotTamable,
    NoSuchMob,
}

/// `Wolf#isFood` / `Cat#isFood`：只接 vanilla 的最小可观测子集。
pub fn is_tame_food(path: &str, item: &str) -> bool {
    match path {
        "wolf" => item == "bone",
        "cat" => item == "cod" || item == "salmon",
        _ => false,
    }
}

/// 确定性 1/3：`java.util.Random#nextInt(3)` 的等价替代（世界 seed + id +
/// tick 混合），避免探针成败随机。
fn taming_roll(seed: u64, mob_id: u32, tick: u64) -> u32 {
    let mut x = seed ^ (mob_id as u64).wrapping_mul(0x9E37_79B9)
        ^ tick.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_47D1_CE4E_5B9);
    x ^= x >> 27;
    (x % 3) as u32
}

/// `DyeColor` ordinals in registry order (`DyeColor.java`).
pub fn collar_dye_ordinal(item: &str) -> Option<u8> {
    let name = item.strip_suffix("_dye")?;
    let ord = match name {
        "white" => 0,
        "orange" => 1,
        "magenta" => 2,
        "light_blue" => 3,
        "yellow" => 4,
        "lime" => 5,
        "pink" => 6,
        "gray" => 7,
        "light_gray" => 8,
        "cyan" => 9,
        "purple" => 10,
        "blue" => 11,
        "brown" => 12,
        "green" => 13,
        "red" => 14,
        "black" => 15,
        _ => return None,
    };
    Some(ord)
}

/// `TamableAnimal#mobInteract` healing: a tame animal fed its own food heals
/// `getMaxHealth() / 2` and clears the breeding cooldown. Returns the heal
/// amount (0 when the item is not food).
pub fn tame_heal_amount(path: &str, item: &str, max_health: f32) -> f32 {
    if !is_tame_food(path, item) {
        return 0.0;
    }
    (max_health / 2.0).max(1.0)
}

/// `Wolf#followOwner`: a sitting wolf never follows; otherwise it starts
/// walking once the owner is farther than 10 blocks and stops inside 3.
pub fn follow_target(
    sitting: bool,
    mob: (f64, f64, f64),
    owner: (f64, f64, f64),
) -> Option<(f64, f64, f64)> {
    if sitting {
        return None;
    }
    let dx = owner.0 - mob.0;
    let dy = owner.1 - mob.1;
    let dz = owner.2 - mob.2;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if dist_sq <= 10.0 * 10.0 {
        return None;
    }
    // Aim at a point 3 blocks short of the owner so the wolf does not crowd.
    let dist = dist_sq.sqrt();
    let k = ((dist - 3.0) / dist).max(0.0);
    Some((mob.0 + dx * k, mob.1 + dy * k, mob.2 + dz * k))
}


/// 一次右键驯服交互。`seed`/`tick` 只用于 1/3 判定。
#[allow(clippy::too_many_arguments)]
pub fn tame_interact(
    path: &str,
    mob_id: u32,
    item: Option<&str>,
    owner_uuid: [u8; 16],
    current: Option<TameState>,
    seed: u64,
    tick: u64,
) -> (TameOutcome, bool) {
    // bool = 是否消耗一个手持物品
    if path != "wolf" && path != "cat" {
        return (TameOutcome::NotTamable, false);
    }
    let held = item.unwrap_or("");
    if let Some(mut state) = current {
        if !state.is_tame() {
            return (TameOutcome::NoSuchMob, false);
        }
        // 已驯服：只有主人空手（且不是食物/染料）才切换坐站。
        if held.is_empty() && state.owner == Some(owner_uuid) {
            state.flags ^= SIT_FLAG;
            return (TameOutcome::ToggleSit(state), false);
        }
        // `Wolf#mobInteract`: a dye item recolours the collar.
        if let Some(color) = collar_dye_ordinal(held) {
            if state.collar != color {
                state.collar = color;
                return (TameOutcome::CollarChanged(state), true);
            }
            return (TameOutcome::NotTameFood, false);
        }
        // `TamableAnimal#mobInteract`: the animal's own food heals it.
        if is_tame_food(path, held) {
            let heal = tame_heal_amount(path, held, WOLF_MAX_HEALTH) as u32;
            if heal > 0 {
                return (TameOutcome::Healed(state, heal), true);
            }
        }
        return (TameOutcome::NotTameFood, false);
    }
    if !is_tame_food(path, held) {
        return (TameOutcome::NotTameFood, false);
    }
    if taming_roll(seed, mob_id, tick) != 0 {
        return (TameOutcome::Failed, true);
    }
    (TameOutcome::Tamed(TameState {
        collar: 0,
        flags: TAME_FLAG | SIT_FLAG,
        owner: Some(owner_uuid),
    }), true)
}

// ── 村民交易 ───────────────────────────────────────────────────────────────

/// 四个职业的 level-1 样本（`data/minecraft/villager_trade/<profession>/1/*.json`）。
/// `(cost_a, cost_b, result, max_uses, xp, price_multiplier)`，
/// 物品名在接线时通过 `items::item_registry().id_of()` 解析。
pub struct TradeSpec {
    pub cost_a: &'static str,
    pub count_a: u32,
    /// E136: vanilla `additional_wants`（MerchantOffer 的 `buyB`）。
    pub cost_b: Option<(&'static str, u32)>,
    pub result: &'static str,
    pub count_result: u32,
    pub max_uses: u32,
    pub xp: u32,
    pub price_multiplier: f32,
}

pub const TRADES: &[(&str, &[TradeSpec])] = &[
    ("farmer", &[
        TradeSpec { cost_a: "wheat", count_a: 20, cost_b: None,
                    result: "emerald", count_result: 1,
                    max_uses: 16, xp: 2, price_multiplier: 0.05 },
        TradeSpec { cost_a: "emerald", count_a: 1, cost_b: None,
                    result: "bread", count_result: 6,
                    max_uses: 16, xp: 1, price_multiplier: 0.05 },
    ]),
    ("librarian", &[
        TradeSpec { cost_a: "paper", count_a: 24, cost_b: None,
                    result: "emerald", count_result: 1,
                    max_uses: 16, xp: 2, price_multiplier: 0.05 },
        TradeSpec { cost_a: "emerald", count_a: 9, cost_b: None,
                    result: "bookshelf", count_result: 1,
                    max_uses: 12, xp: 1, price_multiplier: 0.05 },
    ]),
    ("cleric", &[
        TradeSpec { cost_a: "rotten_flesh", count_a: 32, cost_b: None,
                    result: "emerald", count_result: 1,
                    max_uses: 16, xp: 2, price_multiplier: 0.05 },
        TradeSpec { cost_a: "emerald", count_a: 1, cost_b: None,
                    result: "redstone", count_result: 2,
                    max_uses: 12, xp: 1, price_multiplier: 0.05 },
    ]),
    // 26.3 `fletcher/1/gravel_and_emerald_flint.json`：10 gravel + 1 emerald
    // -> 10 flint —— 唯一落进建模职业集合的 `additional_wants` 配方。
    ("fletcher", &[
        TradeSpec { cost_a: "stick", count_a: 32, cost_b: None,
                    result: "emerald", count_result: 1,
                    max_uses: 16, xp: 2, price_multiplier: 0.05 },
        TradeSpec { cost_a: "emerald", count_a: 1, cost_b: None,
                    result: "arrow", count_result: 16,
                    max_uses: 12, xp: 1, price_multiplier: 0.05 },
        TradeSpec { cost_a: "gravel", count_a: 10, cost_b: Some(("emerald", 1)),
                    result: "flint", count_result: 10,
                    max_uses: 12, xp: 1, price_multiplier: 0.05 },
    ]),
];

pub fn profession_trades(profession: &str) -> &'static [TradeSpec] {
    TRADES.iter().find(|(name, _)| *name == profession)
        .map(|(_, t)| *t).unwrap_or(&[])
}

/// 26.3 VILLAGER_PROFESSION 注册序（jshell dump）：none 0、armorer 1 …
/// farmer 5、librarian 9、cleric 4。TYPE 默认 plains=2。
pub const VILLAGER_TYPE_PLAINS: u32 = 2;
pub fn profession_id(name: &str) -> u32 {
    match name {
        "cleric" => 4,
        "farmer" => 5,
        "fletcher" => 7,
        "librarian" => 9,
        _ => 0,
    }
}

/// 本实现没有村民 NBT 的职业字段：按 entity id 确定性选一个 level-1 样本职业，
/// RCON `trade <id> <profession>` 可显式覆盖（见 `villager_professions`）。
/// `Villager#getVillagerType`: this reduced implementation only
/// models the plains biome, so every villager reports
/// `VILLAGER_TYPE_PLAINS` (id 2). Kept as a function so the
/// biome-aware version can slot in without touching call sites.
pub fn villager_type_for_entity(_entity_id: u32) -> u32 {
    VILLAGER_TYPE_PLAINS
}

pub fn profession_for_entity(entity_id: u32) -> &'static str {
    match entity_id % 4 {
        0 => "farmer", 1 => "librarian", 2 => "cleric", _ => "fletcher",
    }
}

/// E135: reverse of [`profession_id`] for the modelled professions.
///
/// `None` = unknown / `minecraft:none` — the caller keeps its fallback.
pub fn profession_by_name(name: &str) -> Option<&'static str> {
    let path = name.strip_prefix("minecraft:").unwrap_or(name);
    ["farmer", "librarian", "cleric", "fletcher"]
        .into_iter()
        .find(|p| *p == path)
}

/// E135: `VillagerData.type` registry name (`VillagerType` holder name).
pub fn villager_type_name(_entity_id: u32) -> &'static str {
    "minecraft:plains"
}

/// CB 60 `open_screen` 的 merchant 分支（menu type 19）。
/// `encode_open_screen` 只支持 Chest/Hopper，这里按同一 wire 写标题。
pub fn encode_open_merchant_screen(container_id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, container_id);
    p::write_varint(&mut out, 19);
    out.push(8); // TAG_String（trusted literal component）
    let title = b"Villager";
    out.extend_from_slice(&(title.len() as u16).to_be_bytes());
    out.extend_from_slice(title);
    out
}

/// CB 53 `merchant_offers` payload：复用既有正确的 encoder。
pub fn encode_villager_offers(container_id: u32, profession: &str) -> Vec<u8> {
    let mut offers = Vec::new();
    let registry = crate::items::item_registry();
    for t in profession_trades(profession) {
        let cost = registry.id_of(t.cost_a).unwrap_or(0) as u32;
        let result = registry.id_of(t.result).unwrap_or(0) as u32;
        offers.push(crate::game_packets_extra::MerchantOfferWire {
            cost_a: (cost, t.count_a),
            cost_b: t
                .cost_b
                .map(|(name, n)| (registry.id_of(name).unwrap_or(0) as u32, n)),
            result: (result, t.count_result),
            out_of_stock: false,
            uses: 0,
            max_uses: t.max_uses,
            xp: t.xp,
            special_price_diff: 0,
            price_multiplier: t.price_multiplier,
            demand: 0,
        });
    }
    crate::game_packets_extra::encode_merchant_offers(
        container_id, &offers, 1, 0, true, true,
    )
}

// ── 交易报价运行时（E129：真正成交扣款）──────────────────────────────────

/// 一条**有状态**的报价：`MerchantOffer` 的可变部分。
///
/// 取证（`work/jadx-out/sources/net/minecraft/world/item/trading/MerchantOffer.java`）：
/// * `:91-95` `getModifiedCostCount(cost) = clamp(base + max(0,
///   floor(base * demand * priceMultiplier)) + specialPriceDiff, 1, maxStack)`。
/// * `:115-117` `updateDemand() = demand + uses - (maxUses - uses)`。
/// * `:135-137` `increaseUses()`；`:167-169` `isOutOfStock() = uses >= maxUses`；
///   `:171-173` `setToOutOfStock()` 把 uses 置为 maxUses。
/// * `:183-203` `satisfiedBy(buyA, buyB)` / `take(...)`：costB 存在时 buyB
///   必须满足它，不存在时 buyB 必须为空。
/// * `MerchantResultSlot.java:60-73` `onTake`：`offer.take(...)` 成功后
///   `merchant.notifyTrade(offer)` + `overrideXp(xp + offer.getXp())`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OfferState {
    /// `(item registry id, base count)`。
    pub cost_a: (u32, u32),
    pub cost_b: Option<(u32, u32)>,
    pub result: (u32, u32),
    pub uses: u32,
    pub max_uses: u32,
    pub xp: u32,
    pub special_price_diff: i32,
    pub price_multiplier: f32,
    pub demand: i32,
}

impl OfferState {
    pub fn new(
        spec: &TradeSpec,
        cost_a: (u32, u32),
        cost_b: Option<(u32, u32)>,
        result: (u32, u32),
    ) -> Self {
        OfferState {
            cost_a,
            cost_b,
            result,
            uses: 0,
            max_uses: spec.max_uses,
            xp: spec.xp,
            special_price_diff: 0,
            price_multiplier: spec.price_multiplier,
            demand: 0,
        }
    }

    /// `MerchantOffer#satisfiedBy` (L183-191): the payment slots must hold the
    /// right items and enough of them; with no `costB` the second slot must be
    /// empty.
    pub fn satisfied_by(&self, buy_a: (Option<u32>, u32), buy_b: (Option<u32>, u32)) -> bool {
        if buy_a.0 != Some(self.cost_a.0) || buy_a.1 < self.cost_a_count() {
            return false;
        }
        match self.cost_b {
            Some((id, n)) => buy_b.0 == Some(id) && buy_b.1 >= n,
            None => buy_b.0.is_none() || buy_b.1 == 0,
        }
    }

    /// `MerchantOffer#assemble` = a copy of the result stack.
    pub fn assemble(&self) -> (u32, u32) {
        self.result
    }

    /// `MerchantOffer.java:91-95`。
    pub fn modified_cost_count(&self, base: u32) -> u32 {
        let base_i = base as i64;
        let demand_diff = ((base as f32) * (self.demand as f32) * self.price_multiplier)
            .floor()
            .max(0.0) as i64;
        let raw = base_i + demand_diff + self.special_price_diff as i64;
        raw.clamp(1, 64) as u32
    }

    /// 实际需要的 cost A 数量（含动态涨价）。
    pub fn cost_a_count(&self) -> u32 {
        self.modified_cost_count(self.cost_a.1)
    }

    pub fn is_out_of_stock(&self) -> bool {
        self.uses >= self.max_uses
    }

    /// `MerchantOffer.java:115-117`。
    pub fn update_demand(&mut self) {
        self.demand = self.demand + self.uses as i32
            - (self.max_uses.saturating_sub(self.uses)) as i32;
    }

    /// 成交一次：校验 → 扣款 → `increaseUses` + `updateDemand`。
    /// 返回 `Some((消耗的 costA 数量, costB 数量))`，失败返回 `None`。
    pub fn try_take(
        &mut self,
        held_a: Option<u32>,
        count_a: u32,
        held_b: Option<u32>,
        count_b: u32,
    ) -> Option<(u32, u32)> {
        if self.is_out_of_stock() {
            return None;
        }
        let need_a = self.cost_a_count();
        if held_a != Some(self.cost_a.0) || count_a < need_a {
            return None;
        }
        let need_b = match self.cost_b {
            Some((id, n)) => {
                if held_b != Some(id) || count_b < n {
                    return None;
                }
                n
            }
            None => {
                // vanilla `satisfiedBy`：costB 不存在时 buyB 必须为空。
                if held_b.is_some() && count_b > 0 {
                    return None;
                }
                0
            }
        };
        self.uses += 1;
        self.update_demand();
        Some((need_a, need_b))
    }
}

/// 一个村民的报价列表 + 等级经验（`AbstractVillager` 的可变状态）。
#[derive(Debug, Clone, PartialEq)]
pub struct MerchantState {
    pub offers: Vec<OfferState>,
    pub villager_xp: u32,
    pub villager_level: u32,
}

impl MerchantState {
    pub fn for_profession(profession: &str) -> Self {
        let registry = crate::items::item_registry();
        let offers = profession_trades(profession)
            .iter()
            .map(|t| {
                OfferState::new(
                    t,
                    (registry.id_of(t.cost_a).unwrap_or(0) as u32, t.count_a),
                    t.cost_b
                        .map(|(name, n)| (registry.id_of(name).unwrap_or(0) as u32, n)),
                    (registry.id_of(t.result).unwrap_or(0) as u32, t.count_result),
                )
            })
            .collect();
        MerchantState { offers, villager_xp: 0, villager_level: 1 }
    }

    /// CB 53 的 offer 列表（把有状态报价转成 wire 结构）。
    pub fn wire_offers(&self) -> Vec<crate::game_packets_extra::MerchantOfferWire> {
        self.offers
            .iter()
            .map(|o| crate::game_packets_extra::MerchantOfferWire {
                cost_a: (o.cost_a.0, o.cost_a_count()),
                cost_b: o.cost_b,
                result: o.result,
                out_of_stock: o.is_out_of_stock(),
                uses: o.uses,
                max_uses: o.max_uses,
                xp: o.xp,
                special_price_diff: o.special_price_diff.max(0) as u32,
                price_multiplier: o.price_multiplier,
                demand: o.demand.max(0) as u32,
            })
            .collect()
    }
}

/// `VillagerData.STREAM_CODEC` 的完整 CB 101 payload（村民 metadata）。
/// `Wolf.DATA_COLLAR_COLOR` = index 20, serializer 0 (`BYTE`).
pub const DATA_COLLAR_COLOR: u8 = 20;
pub const WOLF_MAX_HEALTH: f32 = 20.0;

/// CB 101 payload carrying only the collar colour.
pub fn encode_collar(entity_id: u32, color: u8) -> Vec<u8> {
    encode_metadata(entity_id, &[(DATA_COLLAR_COLOR, SER_BYTE, vec![color])])
}


pub fn encode_villager_metadata(
    entity_id: u32, villager_type: u32, profession: u32, level: u32,
) -> Vec<u8> {
    encode_metadata(entity_id, &[(
        DATA_VILLAGER_DATA,
        SER_VILLAGER_DATA,
        villager_data_value(villager_type, profession, level),
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_wire_has_index_serializer_and_eof() {
        let buf = encode_metadata(1007, &[(16, SER_BOOLEAN, vec![1])]);
        // varint(1007) = 0xEF 0x07
        assert_eq!(buf, vec![0xEF, 0x07, 0x10, 0x08, 0x01, 0xFF]);
        assert_eq!(encode_baby(1007, false),
                   vec![0xEF, 0x07, 0x10, 0x08, 0x00, 0xFF]);
    }

    #[test]
    fn owner_is_a_flag_plus_16_byte_uuid() {
        let uuid = [0x5Au8; 16];
        let buf = encode_tame(9, TAME_FLAG | SIT_FLAG, Some(&uuid));
        assert_eq!(buf[0], 9, "entity id");
        assert_eq!(buf[1], 18, "DATA_FLAGS_ID");
        assert_eq!(buf[2], 0, "BYTE serializer");
        assert_eq!(buf[3], 0x05, "tame + sitting");
        assert_eq!(buf[4], 19, "DATA_OWNERUUID_ID");
        assert_eq!(buf[5], 13, "OPTIONAL_LIVING_ENTITY_REFERENCE");
        assert_eq!(buf[6], 1, "optional present");
        assert_eq!(&buf[7..23], &uuid);
        assert_eq!(buf[23], 0xFF);
        assert_eq!(buf.len(), 24);
    }

    #[test]
    fn villager_data_uses_holder_plus_one() {
        // plains(2) farmer(5) level 1 → [3][6][1]
        let v = villager_data_value(VILLAGER_TYPE_PLAINS, profession_id("farmer"), 1);
        assert_eq!(v, vec![3, 6, 1]);
    }

    #[test]
    fn tame_food_and_deterministic_one_in_three() {
        assert!(is_tame_food("wolf", "bone"));
        assert!(is_tame_food("cat", "cod"));
        assert!(!is_tame_food("wolf", "wheat"));
        let owner = [1u8; 16];
        let (outcome, consume) =
            tame_interact("wolf", 42, Some("bone"), owner, None, 42, 0);
        assert!(consume, "尝试驯服必须消耗 1 个骨");
        match outcome {
            TameOutcome::Tamed(s) => {
                assert!(s.is_tame() && s.is_sitting());
                assert_eq!(s.owner, Some(owner));
            }
            TameOutcome::Failed => {}
            other => panic!("unexpected {other:?}"),
        }
        // 同一 seed/id/tick 结果可复现（探针确定性）
        let a = tame_interact("wolf", 42, Some("bone"), owner, None, 42, 0).0;
        let b = tame_interact("wolf", 42, Some("bone"), owner, None, 42, 0).0;
        assert_eq!(a, b);
        // 3 个不同 tick 里至少有一次成功，证明 1/3 不是永远失败
        assert!((0..12).any(|t| matches!(
            tame_interact("wolf", 42, Some("bone"), owner, None, 42, t).0,
            TameOutcome::Tamed(_))));
    }

    #[test]
    fn tamed_owner_toggles_sitting_without_consuming() {
        let owner = [7u8; 16];
        let state = TameState { flags: TAME_FLAG | SIT_FLAG, owner: Some(owner), collar: 0 };
        let (outcome, consume) =
            tame_interact("wolf", 3, None, owner, Some(state), 0, 0);
        assert!(!consume);
        assert_eq!(outcome, TameOutcome::ToggleSit(TameState {
            flags: TAME_FLAG, owner: Some(owner),
            collar: 0,
        }));
    }

    #[test]
    fn trade_tables_match_villager_trades_java() {
        assert_eq!(profession_trades("farmer").len(), 2);
        let f = &profession_trades("farmer")[0];
        assert_eq!((f.cost_a, f.count_a, f.result, f.max_uses, f.xp),
                   ("wheat", 20, "emerald", 16, 2));
        assert_eq!((profession_trades("librarian")[0].count_a,
                    profession_trades("librarian")[1].count_a), (24, 9));
        assert_eq!(profession_trades("cleric")[0].count_a, 32);
        assert!(profession_trades("nitwit").is_empty());
    }

    #[test]
    fn merchant_screen_and_offers_have_the_vanilla_order_and_ids() {
        let screen = encode_open_merchant_screen(1);
        assert_eq!(screen[0], 1, "container id");
        assert_eq!(screen[1], 19, "menu type merchant");
        assert_eq!(screen[2], 8, "TAG_String");
        assert_eq!(&screen[5..], b"Villager");
        let offers = encode_villager_offers(1, "farmer");
        assert_eq!(offers[0], 1, "container id");
        assert_eq!(offers[1], 2, "两条 offer");
    }

    /// E129：vanilla `MerchantOffer` 的动态价格公式
    /// （`MerchantOffer.java:91-95,115-117`）。
    #[test]
    fn modified_cost_follows_vanilla_demand_formula() {
        let mut o = OfferState {
            cost_a: (1, 20), cost_b: None, result: (2, 1),
            uses: 0, max_uses: 16, xp: 2,
            special_price_diff: 0, price_multiplier: 0.05, demand: 0,
        };
        // demand=0 → 原价
        assert_eq!(o.cost_a_count(), 20);
        // 成交一次：uses=1，updateDemand = 0+1-(16-1) = -14
        assert_eq!(o.try_take(Some(1), 20, None, 0), Some((20, 0)));
        assert_eq!(o.uses, 1);
        assert_eq!(o.demand, -14);
        // demand 为负 → max(0, floor(...)) = 0 → 仍是 20
        assert_eq!(o.cost_a_count(), 20);
        // 把 uses 拉满：第 16 次成交后 out of stock
        for _ in 0..15 {
            assert!(o.try_take(Some(1), 20, None, 0).is_some(), "第 {} 次应成功", o.uses + 1);
        }
        assert_eq!(o.uses, 16);
        assert!(o.is_out_of_stock(), "uses >= maxUses 即售罄");
        assert_eq!(o.try_take(Some(1), 20, None, 0), None, "售罄后拒绝");
    }

    /// E129：正 demand 会涨价（`base + floor(base*demand*mult)`）。
    #[test]
    fn positive_demand_raises_the_price() {
        let mut o = OfferState {
            cost_a: (1, 20), cost_b: None, result: (2, 1),
            uses: 0, max_uses: 100, xp: 2,
            special_price_diff: 0, price_multiplier: 0.05, demand: 0,
        };
        // demand = 10 → floor(20*10*0.05) = 10 → 30
        o.demand = 10;
        assert_eq!(o.cost_a_count(), 30);
        // demand = 100 → floor(20*100*0.05)=100 → 120，但 clamp 到 64
        o.demand = 100;
        assert_eq!(o.cost_a_count(), 64, "上限是物品最大堆叠");
        // 负 demand 不减价（max(0, …)）
        o.demand = -50;
        assert_eq!(o.cost_a_count(), 20);
    }

    /// E129：costB 存在时必须满足；不存在时 buyB 必须为空
    /// （`MerchantOffer.java:183-203`）。
    #[test]
    fn cost_b_gate_matches_satisfied_by() {
        let mut o = OfferState {
            cost_a: (1, 5), cost_b: Some((9, 2)), result: (2, 1),
            uses: 0, max_uses: 4, xp: 1,
            special_price_diff: 0, price_multiplier: 0.05, demand: 0,
        };
        assert_eq!(o.try_take(Some(1), 5, None, 0), None, "缺 costB 不能成交");
        assert_eq!(o.try_take(Some(1), 5, Some(9), 1), None, "costB 数量不足");
        assert_eq!(o.try_take(Some(1), 5, Some(9), 2), Some((5, 2)));
        assert_eq!(o.uses, 1);

        // costB 为 None 时，手里有 buyB 反而不能成交。
        let mut p = OfferState { cost_b: None, ..o };
        p.uses = 0;
        assert_eq!(p.try_take(Some(1), 5, Some(9), 1), None);
        assert_eq!(p.try_take(Some(1), 5, None, 0), Some((5, 0)));
    }

    /// E129：村民 metadata 的 CB 101 字节（plains/farmer/level 1）。
    #[test]
    fn villager_metadata_uses_index_19_serializer_18() {
        let buf = encode_villager_metadata(143, VILLAGER_TYPE_PLAINS,
                                           profession_id("farmer"), 1);
        assert_eq!(buf[0..2], [0x8F, 0x01], "varint(143)");
        assert_eq!(buf[2], 19, "DATA_VILLAGER_DATA");
        assert_eq!(buf[3], 18, "VILLAGER_DATA serializer");
        assert_eq!(&buf[4..7], &[3, 6, 1], "plains+1 / farmer+1 / level");
        assert_eq!(buf[7], 0xFF);
    }

    /// E129：`MerchantState` 从职业表建出两条有状态报价。
    #[test]
    fn merchant_state_builds_stateful_offers_from_the_table() {
        let m = MerchantState::for_profession("farmer");
        assert_eq!(m.offers.len(), 2);
        assert_eq!(m.offers[0].cost_a.1, 20);
        assert_eq!(m.offers[0].max_uses, 16);
        assert_eq!(m.villager_level, 1);
        let wire = m.wire_offers();
        assert_eq!(wire.len(), 2);
        assert_eq!(wire[0].cost_a.1, 20);
        assert!(!wire[0].out_of_stock);
        assert!(MerchantState::for_profession("nitwit").offers.is_empty());
    }

    /// E136: `fletcher/1/gravel_and_emerald_flint.json` —— 10 gravel + 1
    /// emerald -> 10 flint（带 `additional_wants`/`buyB` 的配方）。
    #[test]
    fn fletcher_gravel_trade_carries_the_second_cost() {
        let m = MerchantState::for_profession("fletcher");
        assert_eq!(m.offers.len(), 3);
        let gravel = crate::items::item_registry().id_of("gravel").unwrap() as u32;
        let emerald = crate::items::item_registry().id_of("emerald").unwrap() as u32;
        let flint = crate::items::item_registry().id_of("flint").unwrap() as u32;
        let o = m.offers[2];
        assert_eq!(o.cost_a, (gravel, 10));
        assert_eq!(o.cost_b, Some((emerald, 1)));
        assert_eq!(o.result, (flint, 10));
        assert_eq!(o.max_uses, 12);
        assert_eq!(profession_id("fletcher"), 7);
        assert_eq!(profession_by_name("minecraft:fletcher"), Some("fletcher"));
    }

    #[test]
    fn collar_dye_maps_to_the_registry_ordinal() {
        assert_eq!(collar_dye_ordinal("red_dye"), Some(14));
        assert_eq!(collar_dye_ordinal("white_dye"), Some(0));
        assert_eq!(collar_dye_ordinal("light_blue_dye"), Some(3));
        assert_eq!(collar_dye_ordinal("black_dye"), Some(15));
        assert_eq!(collar_dye_ordinal("bone"), None);
        assert_eq!(collar_dye_ordinal("redstone"), None);
    }

    #[test]
    fn a_tame_wolf_accepts_a_dye_and_reports_the_new_colour() {
        let owner = [3u8; 16];
        let state = TameState { flags: TAME_FLAG, owner: Some(owner), collar: 0 };
        let (outcome, consume) =
            tame_interact("wolf", 9, Some("red_dye"), owner, Some(state), 0, 0);
        assert!(consume, "dyeing consumes one item");
        assert_eq!(outcome, TameOutcome::CollarChanged(TameState {
            flags: TAME_FLAG,
            owner: Some(owner),
            collar: 14,
        }));
    }

    #[test]
    fn dyeing_with_the_same_colour_is_a_no_op() {
        let owner = [3u8; 16];
        let state = TameState { flags: TAME_FLAG, owner: Some(owner), collar: 14 };
        let (outcome, consume) =
            tame_interact("wolf", 9, Some("red_dye"), owner, Some(state), 0, 0);
        assert!(!consume, "vanilla returns CONSUME without using the item");
        assert_eq!(outcome, TameOutcome::NotTameFood);
    }

    #[test]
    fn feeding_a_tame_wolf_heals_half_its_health() {
        let owner = [4u8; 16];
        let state = TameState { flags: TAME_FLAG, owner: Some(owner), collar: 0 };
        let (outcome, consume) =
            tame_interact("wolf", 11, Some("bone"), owner, Some(state), 0, 0);
        assert!(consume);
        assert_eq!(outcome, TameOutcome::Healed(state, 10));
        // A cat heals from fish, not from bone.
        let (cat_outcome, _) =
            tame_interact("cat", 12, Some("bone"), owner, Some(state), 0, 0);
        assert_eq!(cat_outcome, TameOutcome::NotTameFood);
    }

    #[test]
    fn a_sitting_wolf_never_follows() {
        let mob = (0.0, 64.0, 0.0);
        let owner = (100.0, 64.0, 0.0);
        assert_eq!(follow_target(true, mob, owner), None);
        assert!(follow_target(false, mob, owner).is_some());
        // Within 10 blocks nothing happens.
        assert_eq!(follow_target(false, mob, (5.0, 64.0, 0.0)), None);
    }

    #[test]
    fn collar_metadata_uses_index_20_and_the_byte_serializer() {
        let buf = encode_collar(9, 14);
        assert_eq!(buf[0], 9, "entity id");
        assert_eq!(buf[1], 20, "Wolf.DATA_COLLAR_COLOR");
        assert_eq!(buf[2], 0, "BYTE serializer");
        assert_eq!(buf[3], 14, "red");
        assert_eq!(buf[4], 0xFF, "EOF");
    }

    #[test]
    fn an_out_of_stock_offer_refuses_even_with_the_items() {
        let spec = TradeSpec {
            cost_a: "wheat",
            count_a: 20,
            cost_b: None,
            result: "bread",
            count_result: 1,
            max_uses: 2,
            xp: 1,
            price_multiplier: 0.05,
        };
        let mut offer = OfferState::new(&spec, (1, 20), None, (2, 1));
        assert!(!offer.is_out_of_stock());
        assert!(offer.try_take(Some(1), 20, None, 0).is_some());
        assert!(offer.try_take(Some(1), 20, None, 0).is_some());
        assert!(offer.is_out_of_stock(), "uses reached max_uses");
        assert_eq!(offer.try_take(Some(1), 20, None, 0), None);
    }

    #[test]
    fn cost_b_must_be_supplied_exactly() {
        let spec = TradeSpec {
            cost_a: "emerald",
            count_a: 1,
            cost_b: None,
            result: "book",
            count_result: 1,
            max_uses: 12,
            xp: 2,
            price_multiplier: 0.05,
        };
        let mut offer = OfferState::new(&spec, (1, 1), None, (2, 1));
        offer.cost_b = Some((3, 2));
        // Missing costB entirely -> refused (`satisfiedBy` requires it).
        assert_eq!(offer.try_take(Some(1), 1, None, 0), None);
        // Wrong item -> refused.
        assert_eq!(offer.try_take(Some(1), 1, Some(4), 2), None);
        // Not enough -> refused.
        assert_eq!(offer.try_take(Some(1), 1, Some(3), 1), None);
        // Exact -> accepted, reports both spends.
        assert_eq!(offer.try_take(Some(1), 1, Some(3), 2), Some((1, 2)));
    }

    #[test]
    fn cost_b_absent_requires_an_empty_second_slot() {
        let spec = TradeSpec {
            cost_a: "wheat",
            count_a: 20,
            cost_b: None,
            result: "bread",
            count_result: 1,
            max_uses: 16,
            xp: 1,
            price_multiplier: 0.05,
        };
        let mut offer = OfferState::new(&spec, (1, 20), None, (2, 1));
        assert_eq!(offer.try_take(Some(1), 20, Some(9), 1), None,
                   "costB absent -> buyB must be empty");
        assert_eq!(offer.try_take(Some(1), 20, None, 0), Some((20, 0)));
    }

    #[test]
    fn merchant_menu_id_matches_the_menu_type_registry() {
        assert_eq!(crate::containers::MENU_MERCHANT, 19);
        assert_eq!(crate::containers::MERCHANT_SLOTS, 3);
        assert_eq!(crate::containers::MENU_HOPPER, 16);
    }

}
