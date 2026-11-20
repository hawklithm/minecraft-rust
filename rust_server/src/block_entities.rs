//! S6 block-entity tick (E60): chests and hoppers driven by the shared
//! 20 TPS world clock, ported from the decompiled server-26.3.jar.
//!
//! ## Evidence (work/FINDINGS_LEDGER.md E60)
//! - `HopperBlockEntity.MOVE_ITEM_SPEED = 8` (:34),
//!   `HOPPER_CONTAINER_SIZE = 5` (:35), `NO_COOLDOWN_TIME = -1` (:36).
//! - `pushItemsTick` (:99-107): decrement `cooldownTime`, and when not on
//!   cooldown set it to 0 and call `tryMoveItems`; `tryMoveItems` (:110-127)
//!   ejects / sucks items and calls `setCooldown(8)` on success (:120).
//!   `isOnCooldown() = cooldownTime > 0` (:430-432).
//! - One item per transfer: `self.removeItem(slot, 1)` (:151, eject) and
//!   `container.removeItem(slot, 1)` (:231, suck), over 5 slots (:147).
//! - Hopper-to-hopper de-bounce: `setCooldown(8 - skipTickCount)` with
//!   `skipTickCount = 1` (:336-339) = 7.
//! - `ChestBlockEntity`: 27 slots (`NonNullList.withSize(27, ...)` :40,
//!   `getContainerSize()` :97-99), `EVENT_SET_OPEN_COUNT = 1` (:32, also
//!   ChestBlock.java:61).
//! - `Container.getMaxStackSize()` returns **99** (Container.java:39-41);
//!   `Item.DEFAULT_MAX_STACK_SIZE = 64` and
//!   `Item.ABSOLUTE_MAX_STACK_SIZE = 99` (Item.java:133-134).
//! - `ChestBlock.createTickerHelper(..., ChestBlockEntity::lidAnimateTick)`
//!   (ChestBlock.java:323-325) — the lid animation tick only.
//!
//! ## Documented boundaries
//! - Containers share the owned inventory Stack; full component admission,
//!   max-stack overrides and complete persistent codecs remain separate.
//! - Hopper direction is reduced to UP (suck) / DOWN (eject); other FACING
//!   directions and the hopper-to-hopper 7-tick de-bounce are exposed as
//!   constants/tests but not in the world placement path.
//! - `block_entities` from L3 chunk NBT are not imported into this runtime;
//!   containers are created through the API / optional debug demo.
//! - No `open_screen`/`set_container_content` packets: chest open events are
//!   diagnostics only (the server has no inventory yet — S1 held_block=None).

use std::collections::HashMap;

use crate::block_interaction::{BlockWorld, Pos};
use crate::core::Direction;

/// HopperBlockEntity.java:34-36.
pub const MOVE_ITEM_SPEED: i32 = 8;
pub const HOPPER_CONTAINER_SIZE: usize = 5;
pub const NO_COOLDOWN_TIME: i32 = -1;
/// HopperBlockEntity.java:336-339.
pub const HOPPER_HOPPER_COOLDOWN: i32 = MOVE_ITEM_SPEED - 1;
/// ChestBlockEntity.java:40,98,32.
pub const CHEST_CONTAINER_SIZE: usize = 27;
pub const CHEST_EVENT_SET_OPEN_COUNT: u32 = 1;
/// Container.java:39-41 / Item.java:133-134.
pub const CONTAINER_MAX_STACK_SIZE: u32 = 99;
pub const ITEM_DEFAULT_MAX_STACK_SIZE: u32 = 64;
pub const ITEM_ABSOLUTE_MAX_STACK_SIZE: u32 = 99;

/// Containers and player inventories share one owned component payload.
pub use crate::inventory::Stack as ItemStack;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    Chest,
    Hopper,
}

#[derive(Debug, Clone)]
pub struct Container {
    pub kind: ContainerKind,
    pub slots: Vec<ItemStack>,
    /// `TransferCooldown` (NBT), -1 = never ticked.
    pub cooldown: i32,
    pub open_count: u32,
    pub facing: Direction,
}

impl Container {
    pub fn new(kind: ContainerKind) -> Self {
        let size = match kind {
            ContainerKind::Chest => CHEST_CONTAINER_SIZE,
            ContainerKind::Hopper => HOPPER_CONTAINER_SIZE,
        };
        Container {
            kind,
            slots: vec![ItemStack::EMPTY; size],
            cooldown: NO_COOLDOWN_TIME,
            open_count: 0,
            facing: Direction::Down,
        }
    }

    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(|s| s.count == 0)
    }

    pub fn inventory_full(&self) -> bool {
        self.slots.iter().all(|s| !s.is_empty() && s.count >= crate::inventory::max_stack_size(s.item.unwrap()).min(CONTAINER_MAX_STACK_SIZE))
    }

    pub fn is_on_cooldown(&self) -> bool {
        self.cooldown > 0
    }

    pub fn set_cooldown(&mut self, ticks: i32) {
        self.cooldown = ticks;
    }

    /// `Container.addItem`: fill matching stacks first, then an empty slot.
    /// Returns the number of items actually inserted.
    pub fn insert(&mut self, item: u32, count: u32) -> u32 {
        self.insert_stack(&ItemStack::of(item,count))
    }

    /// Merge only complete component matches, preserving the shared payload
    /// when filling an empty slot. The container limit is per slot, not per call.
    pub fn insert_stack(&mut self, stack: &ItemStack) -> u32 {
        if stack.is_empty(){return 0;}
        let max_stack=crate::inventory::max_stack_size(stack.item.unwrap()).min(CONTAINER_MAX_STACK_SIZE);
        let mut left=stack.count;
        for slot in &mut self.slots {
            if left==0{break;}
            if slot.same_item(stack)&&slot.count<max_stack {
                let moved=left.min(max_stack-slot.count);slot.count+=moved;left-=moved;
            }
        }
        for slot in &mut self.slots {
            if left==0{break;}
            if slot.is_empty(){let moved=left.min(max_stack);let mut inserted=stack.clone();inserted.count=moved;*slot=inserted;left-=moved;}
        }
        stack.count-left
    }

    pub fn take_one(&mut self) -> Option<ItemStack> {
        for slot in &mut self.slots {
            if !slot.is_empty(){
                let mut taken=slot.clone();taken.count=1;slot.count-=1;
                if slot.count==0{*slot=ItemStack::EMPTY;}return Some(taken);
            }
        }
        None
    }

    pub fn total_count(&self) -> u32 {
        self.slots.iter().map(|s| s.count).sum()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ItemMove {
    pub from: Pos,
    pub to: Pos,
    pub item: u32,
    pub count: u32,
}

#[derive(Debug, Default)]
pub struct BlockEntityOutcome {
    pub game_time: u64,
    pub moves: Vec<ItemMove>,
    /// `(pos, open_count)` — ChestBlockEntity lid/event state.
    pub open_events: Vec<(Pos, u32)>,
}

#[derive(Debug, Clone)]
pub struct BlockEntityRuntime {
    pub containers: HashMap<Pos, Container>,
    pub game_time: u64,
    pub total_moves: u64,
}

impl Default for BlockEntityRuntime {
    fn default() -> Self {
        BlockEntityRuntime::new()
    }
}

impl BlockEntityRuntime {
    pub fn new() -> Self {
        BlockEntityRuntime {
            containers: HashMap::new(),
            game_time: 0,
            total_moves: 0,
        }
    }

    pub fn add_chest(&mut self, pos: Pos) {
        self.containers.insert(pos, Container::new(ContainerKind::Chest));
    }

    pub fn add_hopper(&mut self, pos: Pos, facing: Direction) {
        let mut c = Container::new(ContainerKind::Hopper);
        c.facing = facing;
        self.containers.insert(pos, c);
    }

    pub fn remove(&mut self, pos: Pos) -> bool {
        self.containers.remove(&pos).is_some()
    }

    pub fn insert_item(&mut self, pos: Pos, item: u32, count: u32) -> u32 {
        self.containers.get_mut(&pos).map_or(0, |c| c.insert(item, count))
    }

    /// E67: a mutable copy of a container's slots (the menu writes back with
    /// `set_slots`).
    pub fn slots_of(&self, pos: Pos) -> Option<Vec<ItemStack>> {
        self.containers.get(&pos).map(|c| c.slots.clone())
    }

    /// E67: write the slots back after a container-window click.
    pub fn set_slots(&mut self, pos: Pos, slots: &[ItemStack]) -> bool {
        match self.containers.get_mut(&pos) {
            Some(c) => {
                let n = c.slots.len().min(slots.len());
                c.slots[..n].clone_from_slice(&slots[..n]);
                true
            }
            None => false,
        }
    }

    /// E67: create the runtime container for a newly placed chest/hopper.
    pub fn ensure_container(&mut self, pos: Pos, kind: ContainerKind) -> bool {
        if self.containers.contains_key(&pos) {
            return false;
        }
        match kind {
            ContainerKind::Chest => self.add_chest(pos),
            ContainerKind::Hopper => self.add_hopper(pos, crate::core::Direction::Down),
        }
        true
    }

    pub fn contents(&self, pos: Pos) -> Option<&[ItemStack]> {
        self.containers.get(&pos).map(|c| c.slots.as_slice())
    }

    pub fn set_open_count(&mut self, pos: Pos, count: u32) {
        if let Some(c) = self.containers.get_mut(&pos) {
            c.open_count = count;
        }
    }

    fn shift(pos: Pos, dir: Direction) -> Pos {
        let v = dir.as_vec();
        (pos.0 + v.0, pos.1 + v.1, pos.2 + v.2)
    }

    /// Commit destination insertion before shrinking the exact source slot.
    /// A failed insertion cannot reorder source slots or drop component values.
    fn transfer_one(&mut self,from:Pos,to:Pos,outcome:&mut BlockEntityOutcome)->bool {
        if from==to||!self.containers.contains_key(&to){return false;}
        let Some(source)=self.containers.get(&from)else{return false;};
        let slots=source.slots.len();
        for index in 0..slots {
            let mut one=self.containers[&from].slots[index].clone();
            if one.is_empty(){continue;}one.count=1;
            if self.containers.get_mut(&to).unwrap().insert_stack(&one)==0{continue;}
            let source=&mut self.containers.get_mut(&from).unwrap().slots[index];
            source.count-=1;if source.count==0{*source=ItemStack::EMPTY;}
            outcome.moves.push(ItemMove{from,to,item:one.item.unwrap(),count:1});return true;
        }
        false
    }

    /// Preserve the existing one-transfer/cooldown schedule while sharing owned
    /// stacks. Full native sided/two-direction tick semantics remain separate.
    fn try_move_items(&mut self,pos:Pos,outcome:&mut BlockEntityOutcome)->bool {
        let eject_to=Self::shift(pos,self.containers[&pos].facing);
        if self.transfer_one(pos,eject_to,outcome){return true;}
        let suck_from=Self::shift(pos,Direction::Up);
        self.transfer_one(suck_from,pos,outcome)
    }

    /// One server tick for every container in the world.
    pub fn tick(&mut self, _world: &mut BlockWorld) -> BlockEntityOutcome {
        let mut outcome = BlockEntityOutcome::default();
        self.game_time += 1;
        outcome.game_time = self.game_time;
        let positions: Vec<Pos> = self.containers.keys().copied().collect();
        let mut sorted = positions;
        sorted.sort_unstable();
        for pos in sorted {
            let Some((kind,open_count)) = self.containers.get(&pos).map(|c|(c.kind,c.open_count)) else { continue };
            // Chest lid animation / open-count event (ChestBlockEntity:123).
            if kind == ContainerKind::Chest && open_count > 0 {
                outcome.open_events.push((pos, open_count));
            }
            if kind != ContainerKind::Hopper {
                continue;
            }
            // pushItemsTick (:99-107): `cooldownTime--` is written first,
            // then `if (!isOnCooldown()) { setCooldown(0); tryMoveItems(); }`.
            {
                let live = self.containers.get_mut(&pos).unwrap();
                live.cooldown = (live.cooldown - 1).max(NO_COOLDOWN_TIME);
            }
            if !self.containers[&pos].is_on_cooldown() {
                self.containers.get_mut(&pos).unwrap().set_cooldown(0);
                if self.try_move_items(pos, &mut outcome) {
                    self.containers.get_mut(&pos).unwrap().set_cooldown(MOVE_ITEM_SPEED);
                }
            }
        }
        self.total_moves += outcome.moves.len() as u64;
        outcome
    }

    /// The optional `MC_DEBUG_SIM=1` demo: a chest above a hopper above a
    /// chest in chunk (2,2), with 16 items seeded in the source chest.
    pub fn install_debug_containers(&mut self, world: &mut BlockWorld) {
        let reg = crate::block_interaction::block_registry();
        let chest_id = reg.id_of("chest").unwrap_or(0) as u32;
        let hopper_id = reg.id_of("hopper").unwrap_or(0) as u32;
        let source = (36, 66, 36);
        let hopper = (36, 65, 36);
        let dest = (36, 64, 36);
        world.set_block_raw(source, chest_id);
        world.set_block_raw(hopper, hopper_id);
        world.set_block_raw(dest, chest_id);
        self.add_chest(source);
        self.add_hopper(hopper, Direction::Down);
        self.add_chest(dest);
        self.insert_item(source, crate::block_interaction::item_id_of("dirt").unwrap_or(1) as u32, 16);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_container_constants() {
        assert_eq!(MOVE_ITEM_SPEED, 8);
        assert_eq!(HOPPER_CONTAINER_SIZE, 5);
        assert_eq!(CHEST_CONTAINER_SIZE, 27);
        assert_eq!(NO_COOLDOWN_TIME, -1);
        assert_eq!(HOPPER_HOPPER_COOLDOWN, 7);
        assert_eq!(CONTAINER_MAX_STACK_SIZE, 99);
        assert_eq!(ITEM_DEFAULT_MAX_STACK_SIZE, 64);
        assert_eq!(ITEM_ABSOLUTE_MAX_STACK_SIZE, 99);
        assert_eq!(CHEST_EVENT_SET_OPEN_COUNT, 1);
    }

    #[test]
    fn chest_and_hopper_sizes() {
        assert_eq!(Container::new(ContainerKind::Chest).capacity(), 27);
        assert_eq!(Container::new(ContainerKind::Hopper).capacity(), 5);
        assert_eq!(Container::new(ContainerKind::Hopper).cooldown, -1);
    }

    #[test]
    fn common_stack_hopper_chain_preserves_components_and_failed_source_slots() {
        let mut world=BlockWorld::new(42);let mut rt=BlockEntityRuntime::new();
        let(source,hopper,dest)=((0,66,0),(0,65,0),(0,64,0));
        rt.add_chest(source);rt.add_hopper(hopper,Direction::Down);rt.add_chest(dest);
        let mut named=ItemStack::damaged(1,4,17);named.set_repair_cost(7);
        named.set_custom_name(crate::inventory::ItemName::from_anvil_request("Shared relic").unwrap());
        rt.containers.get_mut(&source).unwrap().slots[2]=named.clone();
        for _ in 0..72{rt.tick(&mut world);}
        assert_eq!(rt.containers[&dest].slots[0],named);assert!(rt.containers[&source].is_empty());assert!(rt.containers[&hopper].is_empty());
        let before=rt.containers[&dest].slots.clone();
        assert!(!rt.transfer_one(dest,(90,90,90),&mut BlockEntityOutcome::default()));assert_eq!(rt.containers[&dest].slots,before);
        let destination=rt.containers.get_mut(&source).unwrap();
        for slot in &mut destination.slots{*slot=ItemStack::of(2,64);}
        assert!(!rt.transfer_one(dest,source,&mut BlockEntityOutcome::default()));assert_eq!(rt.containers[&dest].slots,before);
        println!("container_slot_bytes={}",std::mem::size_of::<ItemStack>());
    }

    #[test]
    fn common_stack_insert_conserves_large_counts_and_keeps_different_components_separate(){
        let mut hopper=Container::new(ContainerKind::Hopper);
        assert_eq!(hopper.insert(1,350),320);assert_eq!(hopper.total_count(),320);assert!(hopper.inventory_full());
        let mut chest=Container::new(ContainerKind::Chest);
        let mut named=ItemStack::of(1,70);named.set_repair_cost(5);assert_eq!(chest.insert_stack(&named),70);
        assert_eq!(chest.insert(1,10),10);assert_eq!(chest.slots[0].count,64);assert_eq!(chest.slots[1].count,6);assert_eq!(chest.slots[2],ItemStack::of(1,10));
        assert_eq!(chest.slots[0].repair_cost(),5);assert_eq!(chest.slots[1].repair_cost(),5);
    }

    #[test]
    fn insert_respects_stack_size_and_merges() {
        let mut c = Container::new(ContainerKind::Chest);
        // Container.addItem spreads across empty slots: 70 items fill one
        // 64-stack plus a 6-stack (each slot is capped at the 64 item limit).
        assert_eq!(c.insert(3, 70), 70);
        assert_eq!(c.slots[0], ItemStack::of(3, 64));
        assert_eq!(c.slots[1], ItemStack::of(3, 6));
        assert_eq!(c.insert(3, 5), 5);
        assert_eq!(c.slots[1], ItemStack::of(3, 11));
        assert_eq!(c.total_count(), 75);
        assert_eq!(c.insert(4, 2), 2);
    }

    #[test]
    fn take_one_removes_exactly_one_item() {
        let mut c = Container::new(ContainerKind::Hopper);
        c.insert(7, 3);
        assert_eq!(c.take_one(), Some(ItemStack::of(7, 1)));
        assert_eq!(c.total_count(), 2);
        assert_eq!(c.take_one(), Some(ItemStack::of(7, 1)));
        assert_eq!(c.take_one(), Some(ItemStack::of(7, 1)));
        assert_eq!(c.take_one(), None);
        assert!(c.is_empty());
    }

    #[test]
    fn hopper_cooldown_is_eight_ticks_and_moves_one_item() {
        let mut w = BlockWorld::new(42);
        let mut rt = BlockEntityRuntime::new();
        let (source, hopper, dest) = ((0, 66, 0), (0, 65, 0), (0, 64, 0));
        rt.add_chest(source);
        rt.add_hopper(hopper, Direction::Down);
        rt.add_chest(dest);
        rt.insert_item(source, 9, 10);
        let mut move_ticks = Vec::new();
        for t in 1..=40u64 {
            let out = rt.tick(&mut w);
            if !out.moves.is_empty() {
                move_ticks.push(t);
                assert_eq!(out.moves[0].count, 1);
            }
        }
        assert!(move_ticks.len() >= 2, "hopper must move repeatedly");
        assert_eq!(move_ticks[1] - move_ticks[0], MOVE_ITEM_SPEED as u64, "8-tick cooldown");
        // Eject and suck alternate: every move transfers exactly one item,
        // and no item is created or destroyed along the chain.
        let total: u32 = [source, hopper, dest]
            .iter()
            .map(|p| rt.contents(*p).unwrap().iter().map(|s| s.count).sum::<u32>())
            .sum();
        assert_eq!(total, 10);
        assert_eq!(rt.total_moves, move_ticks.len() as u64);
    }

    #[test]
    fn chest_open_event_is_reported() {
        let mut w = BlockWorld::new(42);
        let mut rt = BlockEntityRuntime::new();
        rt.add_chest((0, 64, 0));
        rt.set_open_count((0, 64, 0), 1);
        let out = rt.tick(&mut w);
        assert_eq!(out.open_events, vec![((0, 64, 0), 1)]);
    }

    #[test]
    fn removal_and_inventory_full() {
        let mut rt = BlockEntityRuntime::new();
        rt.add_hopper((0, 64, 0), Direction::Down);
        assert!(rt.remove((0, 64, 0)));
        assert!(!rt.remove((0, 64, 0)));
        let mut c = Container::new(ContainerKind::Hopper);
        for i in 0..5 {
            c.insert(100 + i, 64);
        }
        assert!(c.inventory_full());
        assert_eq!(c.insert(200, 1), 0);
    }

    #[test]
    fn debug_containers_live_outside_the_pinned_chunk() {
        let mut w = BlockWorld::new(42);
        let mut rt = BlockEntityRuntime::new();
        rt.install_debug_containers(&mut w);
        let source = (36, 66, 36);
        assert_eq!(source.0 >> 4, 2);
        assert_eq!(rt.contents(source).unwrap().iter().map(|s| s.count).sum::<u32>(), 16);
        let out = rt.tick(&mut w);
        assert_eq!(out.moves.len(), 1);
    }
}
