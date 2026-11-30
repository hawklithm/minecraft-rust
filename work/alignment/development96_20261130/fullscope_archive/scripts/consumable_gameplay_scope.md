# Consumable gameplay implementation scope (Java 26.3 / protocol 777)

## Current reachable Rust path

`connection.rs` serverbound use-item dispatch -> `BlockWorld::start_using_item(key, hand)` -> per-world `use_item_remaining` + `use_item_snapshot` -> `BlockWorld::tick_using_item(key)` from world tick -> `consume_held_food(key, 0)` -> `food::eat_stack` -> cooldown -> shrink selected slot. Current admission rejects `hand != 0`, requires FOOD/legacy edible, checks fullness before an action is recorded, and snapshots only the stack (not hand/slot). Completion only updates Vitals and inventory; there is no active MobEffect state, player effect save/readback, sound event route for item effects, or used-item stat path.

## Existing production state/callers

- `rust_server/src/block_interaction.rs`: authoritative use maps and methods above; `BlockWorld` has player positions, inventories, vitals, cooldowns, packet queue, and world/chunk state. Owner scope for this feature.
- `rust_server/src/food.rs`: `consume_ticks`, `can_eat`, `eat_stack`, FOOD static defaults. Owner scope.
- `rust_server/src/connection.rs`: SB use-item dispatch, inventory/health/cooldown sync, player teleport packet/ack and sound/effect packet encoding. Trace current packet IDs before wiring. Do not edit until exact API need is proven and root approves.
- `rust_server/src/storage.rs` + player save/load path in `block_interaction.rs`: existing player data is inventory/vitals/recipe book; no active effects currently. A complete persistent status implementation may require coordinated storage format change, report precise caller first.
- `rust_server/src/inventory.rs`: `PlayerInventory::slot/set_slot`; slots include offhand at inventory index 40; selected slot is hotbar-only. Timed-use identity must store and re-read exact used slot, including offhand.
- `rust_server/src/mob_effects.rs`: static registry definitions only; no active status runtime or consumer.

## Verified Native evidence available locally

Pinned jar: `D:\workspace\re_minecraft\work\server-libs\server-26.3.jar` (expected SHA-256 `a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6`). `javap -c -p` evidence is under `F:\Temp\mcx_java26_3_fullscope_20261129\consumable_native_behavior\`.

- `Consumable.startConsuming`: calls `canConsume`; positive consumeTicks starts `LivingEntity.startUsingItem(hand)`, zero/nonpositive ticks completes immediately via `onConsume` and returns transformed held stack.
- `Consumable.onConsume`: emits particles/sounds; for ServerPlayer awards used-item stat; invokes `ItemStack.applyAfterUseComponentSideEffects`; applies effects in list order via effect `apply`; then consumes one item and returns the `UseRemainder`-transformed result.
- `LivingEntity` owns active hand/use stack and `completeUsingItem` validates the same hand stack; cancellation/release clears active use. Rust currently lacks hand+slot snapshot.
- `ItemStack.applyAfterUseComponentSideEffects` reads `USE_REMAINDER` and `USE_COOLDOWN` before mutating original count. The method applies remainder transform and cooldown before `Consumable`'s effect application/consume (confirm exact invokedynamic body before coding).
- Component codec has all 5 effect variants, but gameplay currently has no status effects runtime; registry definitions alone are not active effects.

## Implementation order / dependencies

1. Introduce an exact used-hand/slot record and read/write helper; admit effective CONSUMABLE independently of FOOD; check FOOD hunger only when present; cancel if selected hand/slot no longer contains the captured stack. Preserve zero-tick immediate completion.
2. Add a reusable active-status runtime with deterministic tick/expiry, source/flags/amplifier/duration, holder-set/tag removal, clear, and gameplay consumer hooks. Then wire apply/remove/clear consume effects to it; persist/load state if existing player storage permits.
3. Wire random teleport and sound to existing authoritative world/connection pathways, never as a queued event without a recipient consumer.
4. Apply native completion ordering for cooldown, effects, count, use remainder, stats and creative behavior. Avoid claims for any branch not backed by a consumer and basic test.

## Known remaining integration questions (do not silently claim complete)

- Need bytecode confirmation of precise `applyAfterUseComponentSideEffects` order and `Consumable.onConsume` order before port.
- Need exact existing connection packet helper for active-effect sync, teleport, and play sound. If caller changes outside owned files are necessary, ask owner/root before editing.
- `USE_REMAINDER`, stat award, and active effect persistence may not yet be represented in Rust component/player storage. Identify the precise source path/format and request coordination before broad changes.
- No GUI/server verification is in scope; only basic CPU unit tests on the new deterministic state transitions.
