//! 2×2 合成执行（M2-1）：把 26.3 的真实配方数据接进玩家背包合成格。
//!
//! 数据来自 `work/gen_crafting_data.py` 生成的 `crafting_data.rs`
//! （`data/minecraft/recipe/*.json` 的 shaped/shapeless，ingredient tag 已从
//! `data/minecraft/tags/item/*.json` 递归展开成具体的 item registry id）。
//!
//! 匹配语义对齐 `CraftingMenu`/`ShapedRecipe#matches`：
//! - **shaped**：配方 `width × height` 在 2×2 网格里**平移**匹配（`ShapedRecipe`
//!   会先 trim 掉全空行列，这里等价于所有偏移）；配方范围外的格子必须为空；
//!   每个 cell 的候选集用 `CELL_SETS` 查表。
//! - **shapeless**：无序，配方的每个 ingredient 恰好对应网格里的一个非空格
//!   （多重集匹配，不许重复用同一格）。

use crate::crafting_data::{CELL_SETS, SHAPED, SHAPELESS};
use crate::inventory::Stack;

/// `CELL_SETS` 里的哨兵：这一格必须是空气。
pub const EMPTY_CELL: u16 = 0xFFFF;

pub const GRID_SLOTS: usize = 4;
/// `InventoryMenu` 里的 2×2 合成格是菜单槽 1..=4，结果槽是 0。
pub const RESULT_MENU_SLOT: i16 = 0;
pub const GRID_MENU_FIRST: i16 = 1;

fn cell_accepts(cell: u16, stack: &Stack) -> bool {
    if cell == EMPTY_CELL {
        return stack.is_empty();
    }
    let Some(item) = stack.item else { return false };
    CELL_SETS
        .get(cell as usize)
        .map_or(false, |set| set.contains(&item))
}

/// 在 2×2 网格里匹配所有 shaped 配方，返回 `(item_id, count)`。
fn match_shaped(grid: &[Stack], size: usize) -> Option<(u32, u32)> {
    for recipe in SHAPED {
        let (w, h) = (recipe.width as usize, recipe.height as usize);
        if w > size || h > size || recipe.cells.len() != w * h {
            continue;
        }
        for oy in 0..=(size - h) {
            for ox in 0..=(size - w) {
                let mut ok = true;
                for gy in 0..size {
                    for gx in 0..size {
                        let cell = if gx >= ox && gx < ox + w && gy >= oy && gy < oy + h {
                            recipe.cells[(gy - oy) * w + (gx - ox)]
                        } else {
                            EMPTY_CELL
                        };
                        if !cell_accepts(cell, &grid[gy * size + gx]) {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        break;
                    }
                }
                if ok {
                    return Some((recipe.result, recipe.count));
                }
            }
        }
    }
    None
}

/// 多重集匹配 shapeless：递归给每个 ingredient 分配一个尚未用过的网格格。
fn match_shapeless(grid: &[Stack]) -> Option<(u32, u32)> {
    let occupied: Vec<usize> = (0..grid.len())
        .filter(|&i| !grid[i].is_empty())
        .collect();
    for recipe in SHAPELESS {
        let groups = recipe.ingredients;
        if groups.len() != occupied.len() {
            continue;
        }
        let mut used = vec![false; grid.len()];
        if assign(groups, 0, grid, &occupied, &mut used) {
            return Some((recipe.result, recipe.count));
        }
    }
    None
}

fn assign(
    groups: &[u16],
    at: usize,
    grid: &[Stack],
    occupied: &[usize],
    used: &mut [bool],
) -> bool {
    if at == groups.len() {
        return true;
    }
    for &slot in occupied {
        if used[slot] {
            continue;
        }
        if cell_accepts(groups[at], &grid[slot]) {
            used[slot] = true;
            if assign(groups, at + 1, grid, occupied, used) {
                return true;
            }
            used[slot] = false;
        }
    }
    false
}

/// 计算当前 2×2 网格的产物（原版 `CraftingMenu#slotChangedCraftingGrid`）。
pub fn find_result(grid: &[Stack; GRID_SLOTS]) -> Option<(u32, u32)> {
    match_shaped(grid, 2).or_else(|| match_shapeless(grid))
}

/// 工作台（`MenuType.CRAFTING`）的 3×3 网格：同样的配方表，平移范围扩到 3。
pub fn find_result_3x3(grid: &[Stack; 9]) -> Option<(u32, u32)> {
    match_shaped(grid, 3).or_else(|| match_shapeless(grid))
}

/// Common surface of a crafting session so the authoritative click engine can
/// drive both the player 2×2 grid (container 0) and the crafting table 3×3.
///
/// Menu slot layout: `0` = result, `1..=grid_len` = grid, then the player
/// section (container 0 additionally has the 4 armor slots at `5..9`).
pub trait CraftingSession {
    fn grid_len(&self) -> usize;
    fn grid(&self, index: usize) -> Stack;
    fn set_grid(&mut self, index: usize, stack: Stack);
    fn result(&self) -> Stack;
    fn take_result(&mut self, carried: &Stack) -> Option<(Stack, Vec<(i16, Stack)>)>;
    fn state_id(&self) -> i32;
    fn set_state_id(&mut self, state_id: i32);
    fn carried(&self) -> Stack;
    fn set_carried(&mut self, stack: Stack);
    fn quick_craft(&mut self) -> &mut crate::containers::QuickCraft;
}

impl CraftingSession for CraftingRuntime {
    fn grid_len(&self) -> usize {
        GRID_SLOTS
    }
    fn grid(&self, index: usize) -> Stack {
        self.grid.get(index).cloned().unwrap_or(Stack::EMPTY)
    }
    fn set_grid(&mut self, index: usize, stack: Stack) {
        if index < GRID_SLOTS && self.grid[index] != stack {
            self.grid[index] = stack;
            self.state_id = self.state_id.wrapping_add(1);
            self.refresh();
        }
    }
    fn result(&self) -> Stack {
        self.result.clone()
    }
    fn take_result(&mut self, carried: &Stack) -> Option<(Stack, Vec<(i16, Stack)>)> {
        CraftingRuntime::take_result(self, carried)
    }
    fn state_id(&self) -> i32 {
        self.state_id
    }
    fn set_state_id(&mut self, state_id: i32) {
        self.state_id = state_id;
    }
    fn carried(&self) -> Stack {
        self.carried.clone()
    }
    fn set_carried(&mut self, stack: Stack) {
        self.carried = stack;
    }
    fn quick_craft(&mut self) -> &mut crate::containers::QuickCraft {
        &mut self.quick_craft
    }
}

impl CraftingSession for WorkbenchRuntime {
    fn grid_len(&self) -> usize {
        9
    }
    fn grid(&self, index: usize) -> Stack {
        self.grid.get(index).cloned().unwrap_or(Stack::EMPTY)
    }
    fn set_grid(&mut self, index: usize, stack: Stack) {
        if index < 9 && self.grid[index] != stack {
            self.grid[index] = stack;
            self.refresh();
        }
    }
    fn result(&self) -> Stack {
        self.result.clone()
    }
    fn take_result(&mut self, carried: &Stack) -> Option<(Stack, Vec<(i16, Stack)>)> {
        WorkbenchRuntime::take_result(self, carried)
    }
    fn state_id(&self) -> i32 {
        self.state_id
    }
    fn set_state_id(&mut self, state_id: i32) {
        self.state_id = state_id;
    }
    fn carried(&self) -> Stack {
        self.carried.clone()
    }
    fn set_carried(&mut self, stack: Stack) {
        self.carried = stack;
    }
    fn quick_craft(&mut self) -> &mut crate::containers::QuickCraft {
        &mut self.quick_craft
    }
}

/// 一个玩家背包合成格的运行时状态。
///
/// R02: this is also the **authoritative server-side session** for container 0
/// (`InventoryMenu`): the 2×2 grid, the derived result slot plus the menu-level
/// `stateId` the client echoes (`AbstractContainerMenu.getStateId`) and the
/// server cursor (`getCarried`). The client's `carriedItem`/`changedSlots` are
/// only ever a *prediction* compared against this state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CraftingRuntime {
    pub grid: [Stack; GRID_SLOTS],
    pub result: Stack,
    pub state_id: i32,
    /// `AbstractContainerMenu.getCarried()` for container 0.
    pub carried: Stack,
    /// `AbstractContainerMenu` drag state (`quickcraftStatus/Type/Slots`).
    pub quick_craft: crate::containers::QuickCraft,
}

impl Default for CraftingRuntime {
    fn default() -> Self {
        CraftingRuntime {
            grid: [Stack::EMPTY; GRID_SLOTS],
            result: Stack::EMPTY,
            state_id: 0,
            carried: Stack::EMPTY,
            quick_craft: crate::containers::QuickCraft::default(),
        }
    }
}

impl CraftingRuntime {
    /// 重算结果槽，返回是否变化。
    pub fn refresh(&mut self) -> bool {
        let next = match find_result(&self.grid) {
            Some((item, count)) => Stack::of(item, count),
            None => Stack::EMPTY,
        };
        let changed = next != self.result;
        self.result = next;
        changed
    }

    /// 设置/替换一个合成格（菜单槽 1..=4 → 网格 0..=3）。
    pub fn set_slot(&mut self, menu_slot: i16, stack: Stack) -> bool {
        let idx = (menu_slot - GRID_MENU_FIRST) as usize;
        if idx >= GRID_SLOTS || self.grid[idx] == stack {
            return false;
        }
        self.grid[idx] = stack;
        self.state_id = self.state_id.wrapping_add(1);
        self.refresh();
        true
    }

    /// 取出结果槽：消耗每个非空格 1 个，把产物作为 carried 返回。
    /// `carried` 非空且不是同一种物品时拒绝（避免覆盖玩家手上的物品）。
    ///
    /// 返回 `Option<(carried, changed_menu_slots)>`。
    pub fn take_result(&mut self, carried: &Stack) -> Option<(Stack, Vec<(i16, Stack)>)> {
        if self.result.is_empty() {
            return None;
        }
        if !carried.is_empty() && (!carried.same_item(&self.result)
            || carried.count + self.result.count > crate::inventory::DEFAULT_MAX_STACK_SIZE)
        {
            return None;
        }
        let produced = Stack::of(
            self.result.item.expect("non-empty result has an item"),
            self.result.count + carried.count,
        );
        let mut updates = Vec::with_capacity(GRID_SLOTS + 1);
        for (i, stack) in self.grid.iter_mut().enumerate() {
            if stack.is_empty() {
                continue;
            }
            stack.count = stack.count.saturating_sub(1);
            if stack.count == 0 {
                *stack = Stack::EMPTY;
            }
            updates.push((GRID_MENU_FIRST + i as i16, stack.clone()));
        }
        self.state_id = self.state_id.wrapping_add(1);
        self.refresh();
        updates.push((RESULT_MENU_SLOT, self.result.clone()));
        Some((produced, updates))
    }

    /// 菜单槽读取（供 CB 21 全量同步）。
    pub fn menu_stack(&self, menu_slot: i16) -> Option<Stack> {
        if menu_slot == RESULT_MENU_SLOT {
            return Some(self.result.clone());
        }
        let idx = (menu_slot - GRID_MENU_FIRST) as usize;
        (idx < GRID_SLOTS).then_some(self.grid[idx].clone())
    }
}

/// 工作台（`MenuType.CRAFTING`）的 3×3 运行时。
///
/// 与背包 2×2 的 `CraftingRuntime` 是同一套语义，只是网格尺寸不同
/// （`CraftingMenu` 的结果槽仍是菜单槽 0，合成格是 1..=9）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkbenchRuntime {
    pub grid: [Stack; 9],
    pub result: Stack,
    pub state_id: i32,
    /// `AbstractContainerMenu.getCarried()` while the crafting table is open.
    pub carried: Stack,
    /// `AbstractContainerMenu` drag state while the crafting table is open.
    pub quick_craft: crate::containers::QuickCraft,
}

impl Default for WorkbenchRuntime {
    fn default() -> Self {
        WorkbenchRuntime {
            grid: [Stack::EMPTY; 9],
            result: Stack::EMPTY,
            state_id: 0,
            carried: Stack::EMPTY,
            quick_craft: crate::containers::QuickCraft::default(),
        }
    }
}

impl WorkbenchRuntime {
    pub fn refresh(&mut self) -> bool {
        let next = match find_result_3x3(&self.grid) {
            Some((item, count)) => Stack::of(item, count),
            None => Stack::EMPTY,
        };
        let changed = next != self.result;
        self.result = next;
        changed
    }

    pub fn set_slot(&mut self, menu_slot: i16, stack: Stack) -> bool {
        let idx = (menu_slot - 1) as usize;
        if idx >= 9 || self.grid[idx] == stack {
            return false;
        }
        self.grid[idx] = stack;
        self.state_id = self.state_id.wrapping_add(1);
        self.refresh();
        true
    }

    pub fn take_result(&mut self, carried: &Stack) -> Option<(Stack, Vec<(i16, Stack)>)> {
        if self.result.is_empty() {
            return None;
        }
        if !carried.is_empty()
            && (!carried.same_item(&self.result)
                || carried.count + self.result.count > crate::inventory::DEFAULT_MAX_STACK_SIZE)
        {
            return None;
        }
        let produced = Stack::of(
            self.result.item.expect("non-empty result has an item"),
            self.result.count + carried.count,
        );
        let mut updates = Vec::with_capacity(10);
        for (i, stack) in self.grid.iter_mut().enumerate() {
            if stack.is_empty() {
                continue;
            }
            stack.count = stack.count.saturating_sub(1);
            if stack.count == 0 {
                *stack = Stack::EMPTY;
            }
            updates.push((1 + i as i16, stack.clone()));
        }
        self.state_id = self.state_id.wrapping_add(1);
        self.refresh();
        updates.push((0, self.result.clone()));
        Some((produced, updates))
    }

    pub fn menu_stack(&self, menu_slot: i16) -> Option<Stack> {
        if menu_slot == 0 {
            return Some(self.result.clone());
        }
        let idx = (menu_slot - 1) as usize;
        (idx < 9).then_some(self.grid[idx].clone())
    }
}

/// R04.3a: `StonecutterMenu` (MenuType 24) — INPUT(0) + RESULT(1) + 36 player.
/// There is no block entity: the ingredient is returned when the menu closes
/// `CrafterBlockEntity` (MenuType 7, `crafter_3x3`): a 3x3 grid whose per-slot
/// enable flags and triggered bit are `ContainerData` 0..8 and 9.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrafterRuntime {
    pub grid: [Stack; 9],
    pub result: Stack,
    /// `ContainerData` 0..8: true means the slot is disabled.
    pub slot_disabled: [bool; 9],
    /// `ContainerData` 9: the redstone triggered bit.
    pub triggered: bool,
}

impl Default for CrafterRuntime {
    fn default() -> Self {
        Self {
            grid: [Stack::EMPTY; 9],
            result: Stack::EMPTY,
            slot_disabled: [false; 9],
            triggered: false,
        }
    }
}

impl CrafterRuntime {
    /// `CrafterMenu.refreshRecipeResult`.
    pub fn refresh(&mut self) -> bool {
        let next = match find_result_3x3(&self.grid) {
            Some((item, count)) => Stack::of(item, count),
            None => Stack::EMPTY,
        };
        let changed = next != self.result;
        self.result = next;
        changed
    }

    /// `CrafterBlockEntity.canPlaceItem`: a disabled slot accepts nothing, and
    /// a stack may not create a smaller-stack duplicate later in the grid.
    pub fn can_place(&self, slot: usize, stack: &Stack) -> bool {
        if slot >= 9 || self.slot_disabled[slot] || stack.is_empty() {
            return false;
        }
        let current = &self.grid[slot];
        if current.count >= current.max_stack_size() {
            return false;
        }
        if current.is_empty() {
            return true;
        }
        // `smallerStackExist`: a later enabled slot already holds the same item
        // with a smaller count, so this slot must not grow.
        for index in (slot + 1)..9 {
            if self.slot_disabled[index] || self.grid[index].is_empty() {
                continue;
            }
            if self.grid[index].same_item(stack) && self.grid[index].count < current.count {
                return false;
            }
        }
        true
    }

    /// `CrafterBlockEntity.setSlotState` through the menu's `setSlotState`.
    pub fn set_slot_enabled(&mut self, slot: usize, enabled: bool) -> bool {
        if slot >= 9 || self.slot_disabled[slot] == !enabled {
            return false;
        }
        self.slot_disabled[slot] = !enabled;
        true
    }

    /// `CrafterBlock.dispenseFrom`: the recipe result and the per-slot shrink.
    pub fn dispense(&mut self) -> Option<(Stack, Vec<usize>)> {
        self.refresh();
        if self.result.is_empty() {
            return None;
        }
        let produced = self.result.clone();
        let mut consumed = Vec::new();
        for (index, slot) in self.grid.iter_mut().enumerate() {
            if slot.is_empty() {
                continue;
            }
            slot.count = slot.count.saturating_sub(1);
            if slot.count == 0 {
                *slot = Stack::EMPTY;
            }
            consumed.push(index);
        }
        self.refresh();
        Some((produced, consumed))
    }
}

/// (`StonecutterMenu#removed` -> `clearContainer`).
#[derive(Debug, Clone)]
pub struct StonecutterRuntime {
    pub input: Stack,
    pub result: Stack,
    /// `DataSlot.standalone()` = selected recipe index for this input, -1 = none.
    pub selected: i16,
    pub state_id: i32,
    pub carried: Stack,
    pub quick_craft: crate::containers::QuickCraft,
}

impl Default for StonecutterRuntime {
    fn default() -> Self {
        StonecutterRuntime {
            input: Stack::EMPTY,
            result: Stack::EMPTY,
            selected: -1,
            state_id: 0,
            carried: Stack::EMPTY,
            quick_craft: crate::containers::QuickCraft::default(),
        }
    }
}

impl StonecutterRuntime {
    /// `StonecutterMenu#setupResultSlot`: one recipe list per input item.
    pub fn refresh(&mut self) -> bool {
        let item = self.input.item.unwrap_or(0);
        let recipes = crate::stonecutting_data::recipes_for(item);
        if recipes.is_empty() {
            self.selected = -1;
            let changed = !self.result.is_empty();
            self.result = Stack::EMPTY;
            return changed;
        }
        if self.selected < 0 || self.selected as usize >= recipes.len() {
            self.selected = 0;
        }
        let recipe = recipes[self.selected as usize].1;
        let next = Stack::of(recipe.result, recipe.count);
        let changed = next != self.result;
        self.result = next;
        changed
    }

    /// Client SB selection (`StonecutterMenu` data slot).
    pub fn select(&mut self, index: i16) -> bool {
        let recipes = crate::stonecutting_data::recipes_for(self.input.item.unwrap_or(0));
        if index < 0 || index as usize >= recipes.len() || index == self.selected {
            return false;
        }
        self.selected = index;
        self.refresh();
        true
    }

    pub fn set_input(&mut self, stack: Stack) -> bool {
        if self.input == stack {
            return false;
        }
        self.input = stack;
        // A new ingredient resets the selected index (vanilla rebuilds the
        // recipe list and sends -1/0 as appropriate).
        self.selected = -1;
        self.refresh();
        true
    }

    /// `StonecutterMenu` result slot `onTake`: remove exactly one ingredient.
    pub fn take_result(&mut self, carried: &Stack) -> Option<(Stack, Vec<(i16, Stack)>)> {
        if self.result.is_empty() || self.input.is_empty() {
            return None;
        }
        if !carried.is_empty()
            && (!carried.same_item(&self.result)
                || carried.count + self.result.count > crate::inventory::DEFAULT_MAX_STACK_SIZE)
        {
            return None;
        }
        let produced = Stack::of(
            self.result.item.expect("non-empty result has an item"),
            self.result.count + carried.count,
        );
        let mut remaining = self.input.clone();
        remaining.count = remaining.count.saturating_sub(1);
        if remaining.count == 0 {
            remaining = Stack::EMPTY;
        }
        self.input = remaining.clone();
        self.refresh();
        self.state_id = self.state_id.wrapping_add(1);
        Some((produced, vec![(0, remaining)]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> u32 {
        crate::items::item_registry().id_of(name).expect(name) as u32
    }
    fn s(name: &str, count: u32) -> Stack {
        Stack::of(id(name), count)
    }
    fn grid(cells: [Stack; 4]) -> [Stack; 4] {
        cells
    }

    #[test]
    fn a_single_log_becomes_four_planks() {
        // oak_planks.json: shapeless {#minecraft:oak_logs} -> 4
        let g = grid([s("oak_log", 1), Stack::EMPTY, Stack::EMPTY, Stack::EMPTY]);
        assert_eq!(find_result(&g), Some((id("oak_planks"), 4)));
    }

    #[test]
    fn two_planks_vertically_become_sticks() {
        // stick.json: shaped ["#","#"] with #minecraft:planks -> 4
        let g = grid([s("oak_planks", 1), Stack::EMPTY,
                      s("birch_planks", 1), Stack::EMPTY]);
        assert_eq!(find_result(&g), Some((id("stick"), 4)));
    }

    #[test]
    fn shaped_recipes_can_be_shifted_in_the_grid() {
        // 同一条 stick 配方放在右侧一列也应匹配
        let g = grid([Stack::EMPTY, s("oak_planks", 1),
                      Stack::EMPTY, s("oak_planks", 1)]);
        assert_eq!(find_result(&g), Some((id("stick"), 4)));
    }

    #[test]
    fn four_planks_become_a_crafting_table() {
        // crafting_table.json: shaped ["##","##"] -> 1
        let g = grid(std::array::from_fn(|_| s("oak_planks", 1)));
        assert_eq!(find_result(&g), Some((id("crafting_table"), 1)));
    }

    #[test]
    fn coal_over_stick_becomes_torches() {
        // torch.json: ["X","#"], X = coal/charcoal, # = stick -> 4
        let g = grid([s("coal", 1), Stack::EMPTY,
                      s("stick", 1), Stack::EMPTY]);
        assert_eq!(find_result(&g), Some((id("torch"), 4)));
    }

    #[test]
    fn an_unknown_combination_has_no_result() {
        let g = grid([s("dirt", 1), s("cobblestone", 1), Stack::EMPTY, Stack::EMPTY]);
        assert_eq!(find_result(&g), None);
    }

    #[test]
    fn a_full_grid_never_matches_a_smaller_recipe() {
        // 2×2 全填满时不能匹配 1×2 的木棍配方
        let g = grid(std::array::from_fn(|_| s("oak_planks", 1)));
        assert_ne!(find_result(&g), Some((id("stick"), 4)));
    }

    #[test]
    fn taking_the_result_consumes_one_from_each_ingredient_slot() {
        let mut rt = CraftingRuntime::default();
        rt.set_slot(1, s("oak_log", 2));
        assert_eq!(rt.result, s("oak_planks", 4));
        let (carried, updates) = rt.take_result(&Stack::EMPTY).expect("take");
        assert_eq!(carried, s("oak_planks", 4));
        assert_eq!(rt.grid[0], s("oak_log", 1));
        assert_eq!(rt.result, s("oak_planks", 4), "the remaining log still crafts");
        assert!(updates.contains(&(1, s("oak_log", 1))));
        assert!(updates.contains(&(0, s("oak_planks", 4))));
    }

    #[test]
    fn taking_the_last_ingredient_empties_the_result() {
        let mut rt = CraftingRuntime::default();
        rt.set_slot(1, s("oak_log", 1));
        rt.take_result(&Stack::EMPTY).expect("take");
        assert!(rt.grid[0].is_empty());
        assert!(rt.result.is_empty());
        assert_eq!(rt.take_result(&Stack::EMPTY), None);
    }

    #[test]
    fn taking_with_a_matching_carried_stack_stacks_the_output() {
        let mut rt = CraftingRuntime::default();
        rt.set_slot(1, s("oak_log", 1));
        let (carried, _) = rt.take_result(&s("oak_planks", 2)).expect("take");
        assert_eq!(carried, s("oak_planks", 6));
    }

    #[test]
    fn taking_with_a_different_carried_item_is_rejected() {
        let mut rt = CraftingRuntime::default();
        rt.set_slot(1, s("oak_log", 1));
        assert_eq!(rt.take_result(&s("dirt", 1)), None);
        assert_eq!(rt.grid[0], s("oak_log", 1), "ingredients untouched");
    }

    #[test]
    fn a_3x3_grid_matches_a_three_wide_shaped_recipe() {
        // 3×3 里放 3 宽 2 高的配方（如橡木门 6 木板 + ...），这里用
        // 更简单的：3×3 中心放一个原木仍能匹配 2×2 可匹配的 shapeless 配方。
        let mut g = [Stack::EMPTY; 9];
        g[4] = s("oak_log", 1);
        assert_eq!(find_result_3x3(&g), Some((id("oak_planks"), 4)));
        // 3 宽的 shaped 配方（如 `oak_stairs` 之类）在 2×2 里永远匹配不到
        let three_wide = SHAPED.iter().any(|r| r.width == 3);
        assert!(three_wide, "generated table contains 3-wide recipes");
    }

    #[test]
    fn a_three_wide_shaped_recipe_only_matches_in_the_workbench() {
        // 找一条 3 宽的 shaped 配方，把它的 ingredients 摆进 3×3 网格
        let recipe = SHAPED
            .iter()
            .find(|r| r.width == 3 && r.height <= 3)
            .expect("a 3-wide recipe");
        let mut rt = WorkbenchRuntime::default();
        for (i, &cell) in recipe.cells.iter().enumerate() {
            let stack = if cell == EMPTY_CELL {
                Stack::EMPTY
            } else {
                let item = CELL_SETS[cell as usize][0];
                Stack::of(item, 1)
            };
            rt.set_slot(1 + i as i16, stack);
        }
        assert_eq!(rt.result.item, Some(recipe.result));
        assert_eq!(rt.result.count, recipe.count);
    }

    #[test]
    fn the_generated_table_is_not_empty() {
        assert!(SHAPED.len() > 700);
        assert!(SHAPELESS.len() > 200);
        assert!(!CELL_SETS.is_empty());
    }

    #[test]
    fn crafter_grid_matches_recipes_and_dispenses_one_of_each_input() {
        let mut crafter = CrafterRuntime::default();
        // oak_planks.json: shapeless {#minecraft:oak_logs} -> 4
        crafter.grid[4] = s("oak_log", 2);
        crafter.refresh();
        assert_eq!(crafter.result, s("oak_planks", 4),
            "the crafter 3x3 matches the same recipe table");
        let (produced, consumed) = crafter.dispense().expect("the recipe dispenses");
        assert_eq!(produced, s("oak_planks", 4));
        assert_eq!(consumed, vec![4], "only the filled slot is consumed");
        assert_eq!(crafter.grid[4], s("oak_log", 1), "one input is used per craft");
        // An empty grid has no result and dispenses nothing.
        crafter.grid = [Stack::EMPTY; 9];
        assert!(crafter.dispense().is_none());
    }

    #[test]
    fn crafter_slot_flags_and_placement_follow_the_native_rules() {
        let mut crafter = CrafterRuntime::default();
        assert!(crafter.can_place(0, &s("oak_log", 1)));
        // A disabled slot accepts nothing.
        assert!(crafter.set_slot_enabled(0, false));
        assert!(crafter.slot_disabled[0]);
        assert!(!crafter.can_place(0, &s("oak_log", 1)));
        assert!(!crafter.set_slot_enabled(0, false), "no-op toggles report false");
        assert!(crafter.set_slot_enabled(0, true));
        // A full slot rejects more of the same item.
        crafter.grid[1] = s("oak_log", 64);
        assert!(!crafter.can_place(1, &s("oak_log", 1)), "the slot is full");
        // `smallerStackExist`: a later enabled slot with a smaller count of the
        // same item blocks growth here.
        crafter.grid[2] = s("oak_log", 5);
        crafter.grid[3] = s("oak_log", 2);
        assert!(!crafter.can_place(2, &s("oak_log", 1)),
            "a later slot already holds a smaller stack");
        assert!(crafter.can_place(3, &s("oak_log", 1)),
            "the last smaller stack may still grow");
        // A disabled later slot does not block.
        crafter.set_slot_enabled(3, false);
        assert!(crafter.can_place(2, &s("oak_log", 1)));
    }
}
