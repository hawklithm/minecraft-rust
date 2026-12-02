//! Reusable screen and widget state for the in-game menus.
//!
//! This module owns input semantics (focus, navigation, hit testing, slider
//! capture and text editing). Rendering remains in `hud.rs` so widgets can be
//! migrated without changing the Vulkan HUD pipeline in one step.

use super::options::ClientOptions;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenId {
    Pause,
    Title,
    Options,
    Controls,
    Servers,
    Statistics,
    LocalWorlds,
    CreateWorld,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(self, point: (f32, f32)) -> bool {
        point.0 >= self.x && point.0 <= self.x + self.width
            && point.1 >= self.y && point.1 <= self.y + self.height
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum WidgetKind {
    Button,
    Slider { min: f32, max: f32, value: f32 },
    TextField { value: String, max_chars: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Widget {
    pub id: usize,
    pub bounds: Rect,
    pub enabled: bool,
    pub kind: WidgetKind,
}

impl Widget {
    pub fn button(id: usize, bounds: Rect) -> Self {
        Self { id, bounds, enabled: true, kind: WidgetKind::Button }
    }

    pub fn slider(id: usize, bounds: Rect, min: f32, max: f32, value: f32) -> Self {
        Self { id, bounds, enabled: true, kind: WidgetKind::Slider { min, max, value } }
    }

    pub fn text_field(id: usize, bounds: Rect, value: impl Into<String>, max_chars: usize) -> Self {
        Self { id, bounds, enabled: true, kind: WidgetKind::TextField { value: value.into(), max_chars } }
    }
}

/// Build widgets aligned with the existing pause-menu panel. This lets the
/// shared input model drive current menu rows before the renderer migration.
pub fn pause_menu_widgets(width: u32, height: u32, page: u8, options: &ClientOptions) -> Vec<Widget> {
    pause_menu_widgets_scrolled(width, height, page, options, 0)
}

pub fn title_menu_widgets(width: u32, height: u32) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let x = cx - 158.0;
    let y = height as f32 / 2.0 - 76.0;
    (0..4).map(|id| Widget::button(id, Rect { x, y: y + id as f32 * 34.0, width: 316.0, height: 28.0 })).collect()
}

pub fn quit_confirm_widgets(width: u32, height: u32) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let x = cx - 158.0;
    let y = height as f32 / 2.0 - 76.0;
    (0..2).map(|id| Widget::button(id, Rect { x, y: y + id as f32 * 34.0, width: 316.0, height: 28.0 })).collect()
}

/// Death-screen widgets: RESPAWN (0) and TITLE (1), laid out to match the
/// rendered death overlay in `hud.rs`.
pub fn death_widgets(width: u32, height: u32) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let panel_w = 340.0;
    let panel_x = cx - panel_w / 2.0;
    let panel_y = height as f32 / 2.0 - 110.0;
    (0..2).map(|id| Widget::button(id, Rect {
        x: panel_x + 30.0 + id as f32 * 140.0,
        y: panel_y + 150.0,
        width: 120.0,
        height: 34.0,
    })).collect()
}

pub fn pause_menu_widgets_scrolled(width: u32, height: u32, page: u8, options: &ClientOptions, controls_page: usize) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let row_x = cx - 158.0;
    let row_y = height as f32 / 2.0 - if matches!(page, 1 | 3) { 146.0 } else { 76.0 };
    let count = match page { 1 => 12, 3 => 10, 2 => 3, _ => 5 };
    let controls_rows = 6;
    let controls_count = 7 + super::options::ACTION_BINDING_COUNT;
    let max_controls_page = controls_count.saturating_sub(1) / 6;
    let controls_page = controls_page.min(max_controls_page);
    (0..count).map(|id| {
        let bounds = Rect { x: row_x, y: row_y + id as f32 * if page == 3 { 32.0 } else { 34.0 }, width: 316.0, height: 28.0 };
        let mut widget = if page == 1 && id == 0 {
            Widget::slider(id, bounds, 30.0, 110.0, options.fov_degrees)
        } else if page == 1 && id == 5 {
            Widget::slider(id, bounds, 0.0, 1.0, options.sensitivity)
        } else if page == 1 && id == 6 {
            Widget::slider(id, bounds, 0.0, 1.0, options.master_volume)
        } else if page == 2 && id == 0 {
            Widget::text_field(id, bounds, "", 255)
        } else if page == 3 && id < controls_rows {
            Widget::button(id, bounds)
        } else {
            Widget::button(id, bounds)
        };
        if page == 3 && id < 6 {
            widget.enabled = controls_page * 6 + id < controls_count;
        } else if page == 3 && id == 6 {
            widget.enabled = controls_page > 0;
        } else if page == 3 && id == 7 {
            widget.enabled = controls_page < max_controls_page;
        }
        widget
    }).collect()
}

#[derive(Debug, Clone)]
pub struct StatisticsLayout {
    pub panel: Rect,
    pub tabs: [Rect; 3],
    pub done: Rect,
    pub columns: [Rect; 6],
    pub rows_y: f32,
    pub row_height: f32,
    pub visible_rows: usize,
}

pub fn statistics_layout(width: u32, height: u32, tab: usize) -> StatisticsLayout {
    let panel_width = (width as f32 - 32.0).clamp(160.0, 1024.0);
    let panel = Rect { x: (width as f32 - panel_width) * 0.5, y: 16.0,
        width: panel_width, height: (height as f32 - 32.0).max(140.0) };
    let tabs = std::array::from_fn(|i| Rect { x: panel.x + i as f32 * panel.width / 3.0,
        y: panel.y + 38.0, width: panel.width / 3.0 - 2.0, height: 28.0 });
    let done = Rect { x: width as f32 * 0.5 - 80.0, y: panel.y + panel.height - 34.0, width: 160.0, height: 26.0 };
    let columns = std::array::from_fn(|i| Rect { x: panel.x + panel.width * (0.25 + i as f32 * 0.125),
        y: panel.y + 74.0, width: panel.width * 0.125, height: 26.0 });
    let rows_y = panel.y + if tab == 1 { 106.0 } else { 76.0 };
    let row_height = if tab == 2 { 44.0 } else { 26.0 };
    let visible_rows = ((done.y - 8.0 - rows_y) / row_height).floor().max(1.0) as usize;
    StatisticsLayout { panel, tabs, done, columns, rows_y, row_height, visible_rows }
}

pub fn statistics_widgets(width: u32, height: u32, tab: usize, loading: bool) -> Vec<Widget> {
    let layout = statistics_layout(width, height, tab);
    let mut widgets: Vec<_> = layout.tabs.into_iter().enumerate().map(|(id, rect)| {
        let mut widget = Widget::button(id, rect); widget.enabled = !loading; widget
    }).collect();
    widgets.push(Widget::button(3, layout.done));
    if tab == 1 && !loading {
        widgets.extend(layout.columns.into_iter().enumerate().map(|(i, rect)| Widget::button(i + 4, rect)));
    }
    widgets
}

pub fn server_list_widgets(width: u32, height: u32, server_count: usize) -> Vec<Widget> {
    server_list_widgets_scrolled(width, height, server_count, 0)
}

pub fn server_list_widgets_scrolled(width: u32, height: u32, server_count: usize, offset: usize) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let cy = height as f32 / 2.0;
    let x = cx - 260.0;
    let offset = offset.min(server_count.saturating_sub(6));
    let mut widgets = vec![
        Widget::text_field(0, Rect { x, y: cy - 158.0, width: 520.0, height: 28.0 }, "", 64),
        Widget::text_field(1, Rect { x, y: cy - 124.0, width: 520.0, height: 28.0 }, "", 255),
    ];
    widgets.extend((offset..server_count.min(offset + 6)).enumerate().map(|(visible, index)| {
        Widget::button(1000 + index, Rect { x, y: cy - 84.0 + visible as f32 * 28.0, width: 520.0, height: 26.0 })
    }));
    widgets.extend((0..5).map(|index| Widget::button(2 + index, Rect {
        x: x + index as f32 * 104.0, y: cy + 92.0, width: 98.0, height: 28.0,
    })));
    widgets.extend((0..4).map(|index| Widget::button(7 + index, Rect {
        x: x + index as f32 * 131.0, y: cy + 126.0, width: 125.0, height: 28.0,
    })));
    widgets
}

pub fn local_world_list_widgets(width: u32, height: u32, world_count: usize, offset: usize) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let cy = height as f32 / 2.0;
    let x = cx - 260.0;
    let offset = offset.min(world_count.saturating_sub(6));
    let mut widgets: Vec<_> = (offset..world_count.min(offset + 6)).enumerate().map(|(visible, index)| {
        Widget::button(1000 + index, Rect { x, y: cy - 112.0 + visible as f32 * 32.0, width: 520.0, height: 28.0 })
    }).collect();
    widgets.extend((0..3).map(|index| Widget::button(index, Rect {
        x: x + index as f32 * 174.0, y: cy + 100.0, width: 166.0, height: 30.0,
    })));
    widgets.extend((3..6).map(|index| Widget::button(index, Rect {
        x: x + (index - 3) as f32 * 174.0, y: cy + 138.0, width: 166.0, height: 30.0,
    })));
    widgets
}

pub fn local_shutdown_recovery_widgets(width: u32, height: u32, confirming_force: bool, force_pending: bool) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let cy = height as f32 / 2.0;
    let x = cx - 240.0;
    let mut widgets = vec![
        Widget::button(0, Rect { x, y: cy - 28.0, width: 480.0, height: 34.0 }),
        Widget::button(1, Rect { x, y: cy + 18.0, width: 480.0, height: 34.0 }),
    ];
    if force_pending {
        for widget in &mut widgets { widget.enabled = false; }
    } else if !confirming_force {
        widgets[1].enabled = true;
    }
    widgets
}

pub const CREATE_WORLD_WORLD_TYPE_WIDGET_ID: usize = 6;

pub fn create_world_widgets(width: u32, height: u32) -> Vec<Widget> {
    let cx = width as f32 / 2.0;
    let cy = height as f32 / 2.0;
    let x = cx - 220.0;
    vec![
        Widget::text_field(0, Rect { x, y: cy - 112.0, width: 440.0, height: 30.0 }, "", 128),
        Widget::text_field(1, Rect { x, y: cy - 72.0, width: 440.0, height: 30.0 }, "", 128),
        Widget::button(2, Rect { x, y: cy - 22.0, width: 440.0, height: 30.0 }),
        Widget::button(3, Rect { x, y: cy + 18.0, width: 440.0, height: 30.0 }),
        Widget::button(CREATE_WORLD_WORLD_TYPE_WIDGET_ID, Rect { x, y: cy + 56.0, width: 440.0, height: 30.0 }),
        Widget::button(4, Rect { x, y: cy + 94.0, width: 214.0, height: 30.0 }),
        Widget::button(5, Rect { x: x + 226.0, y: cy + 94.0, width: 214.0, height: 30.0 }),
    ]
}

#[cfg(test)]
mod local_world_layout_tests {
    use super::*;

    #[test]
    fn local_world_rows_scroll_without_reusing_indices_for_other_rows() {
        let widgets = local_world_list_widgets(1024, 768, 11, 4);
        assert!(widgets.iter().any(|widget| widget.id == 1004));
        assert!(widgets.iter().any(|widget| widget.id == 1009));
        assert!(!widgets.iter().any(|widget| widget.id == 1003 || widget.id == 1010));
        assert!(widgets.iter().any(|widget| widget.id == 0));
        assert!(widgets.iter().any(|widget| widget.id == 2));
    }

    #[test]
    fn create_world_layout_exposes_fields_world_type_and_existing_action_ids() {
        let widgets = create_world_widgets(1024, 768);
        assert!(matches!(widgets.iter().find(|widget| widget.id == 0).unwrap().kind, WidgetKind::TextField { .. }));
        assert!(matches!(widgets.iter().find(|widget| widget.id == 1).unwrap().kind, WidgetKind::TextField { .. }));
        assert_eq!(widgets.iter().map(|widget| widget.id).collect::<Vec<_>>(), vec![0, 1, 2, 3, CREATE_WORLD_WORLD_TYPE_WIDGET_ID, 4, 5]);
        assert!(matches!(widgets.iter().find(|widget| widget.id == CREATE_WORLD_WORLD_TYPE_WIDGET_ID).unwrap().kind, WidgetKind::Button));
        assert!(matches!(widgets.iter().find(|widget| widget.id == 4).unwrap().kind, WidgetKind::Button));
        assert!(matches!(widgets.iter().find(|widget| widget.id == 5).unwrap().kind, WidgetKind::Button));

        let mut ui = ScreenManager::default();
        let world_type = widgets.iter().find(|widget| widget.id == CREATE_WORLD_WORLD_TYPE_WIDGET_ID).unwrap().clone();
        assert_eq!(ui.pointer_down((world_type.bounds.x + 1.0, world_type.bounds.y + 1.0)), None);
        ui.set_widgets(widgets.clone());
        assert_eq!(ui.pointer_down((world_type.bounds.x + 1.0, world_type.bounds.y + 1.0)), Some(WidgetAction::Activate(CREATE_WORLD_WORLD_TYPE_WIDGET_ID)));
        ui.set_text_value(0, "Kept while rebuilding");
        ui.set_widgets(widgets);
        assert_eq!(ui.text_value(0), Some("Kept while rebuilding"));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetAction {
    Activate(usize),
    Submit(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenManager {
    stack: Vec<ScreenId>,
    widgets: Vec<Widget>,
    focus: Option<usize>,
    hover: Option<usize>,
    captured_slider: Option<usize>,
    window_focused: bool,
}

impl Default for ScreenManager {
    fn default() -> Self {
        Self { stack: vec![ScreenId::Pause], widgets: Vec::new(), focus: None,
            hover: None, captured_slider: None, window_focused: true }
    }
}

impl ScreenManager {
    pub fn current(&self) -> ScreenId { *self.stack.last().unwrap_or(&ScreenId::Pause) }
    pub fn parent(&self) -> Option<ScreenId> { (self.stack.len() >= 2).then(|| self.stack[self.stack.len() - 2]) }
    pub fn depth(&self) -> usize { self.stack.len() }
    pub fn focus(&self) -> Option<usize> { self.focus }
    pub fn hover(&self) -> Option<usize> { self.hover }
    pub fn widgets(&self) -> &[Widget] { &self.widgets }

    pub fn text_value(&self, id: usize) -> Option<&str> {
        self.widget(id).and_then(|widget| match &widget.kind {
            WidgetKind::TextField { value, .. } => Some(value.as_str()),
            _ => None,
        })
    }

    pub fn set_text_value(&mut self, id: usize, next: impl Into<String>) -> bool {
        let Some(widget) = self.widgets.iter_mut().find(|widget| widget.id == id && widget.enabled) else { return false };
        let WidgetKind::TextField { value, max_chars } = &mut widget.kind else { return false };
        let mut next = next.into();
        if next.chars().count() > *max_chars { next = next.chars().take(*max_chars).collect(); }
        *value = next;
        true
    }

    pub fn set_focus(&mut self, id: usize) {
        if self.focusable(id) { self.focus = Some(id); }
    }

    pub fn reset(&mut self, screen: ScreenId) {
        self.stack.clear();
        self.stack.push(screen);
        self.focus = None;
        self.hover = None;
        self.captured_slider = None;
    }

    pub fn set_widgets(&mut self, widgets: Vec<Widget>) {
        let mut widgets = widgets;
        for next in &mut widgets {
            let Some(previous) = self.widgets.iter().find(|old| old.id == next.id) else { continue };
            if let (WidgetKind::TextField { value: old_value, .. }, WidgetKind::TextField { value, .. }) = (&previous.kind, &mut next.kind) {
                *value = old_value.clone();
            }
        }
        self.widgets = widgets;
        if !self.focus.is_some_and(|id| self.focusable(id)) { self.focus = None; }
        if !self.hover.is_some_and(|id| self.widget(id).is_some()) { self.hover = None; }
        if !self.captured_slider.is_some_and(|id| self.widget(id).is_some()) { self.captured_slider = None; }
    }

    pub fn push(&mut self, screen: ScreenId) {
        self.stack.push(screen);
        self.focus = None;
        self.hover = None;
        self.captured_slider = None;
    }

    pub fn pop(&mut self) -> Option<ScreenId> {
        if self.stack.len() <= 1 { return None; }
        self.focus = None;
        self.hover = None;
        self.captured_slider = None;
        self.stack.pop()
    }

    pub fn pointer_move(&mut self, point: (f32, f32)) {
        self.hover = self.widgets.iter().find(|w| w.enabled && w.bounds.contains(point)).map(|w| w.id);
        if let Some(id) = self.captured_slider { self.set_slider_from_pointer(id, point.0); }
    }

    pub fn pointer_down(&mut self, point: (f32, f32)) -> Option<WidgetAction> {
        if !self.window_focused { return None; }
        self.pointer_move(point);
        let id = self.hover?;
        self.focus = Some(id);
        match self.widget(id).map(|w| &w.kind) {
            Some(WidgetKind::Button) => Some(WidgetAction::Activate(id)),
            Some(WidgetKind::Slider { .. }) => {
                self.captured_slider = Some(id);
                self.set_slider_from_pointer(id, point.0);
                None
            }
            Some(WidgetKind::TextField { .. }) => None,
            None => None,
        }
    }

    pub fn pointer_up(&mut self) { self.captured_slider = None; }

    pub fn focus_next(&mut self, reverse: bool) {
        let ids: Vec<usize> = self.widgets.iter().filter(|w| w.enabled).map(|w| w.id).collect();
        if ids.is_empty() { self.focus = None; return; }
        let current = self.focus.and_then(|id| ids.iter().position(|candidate| *candidate == id));
        let index = match (current, reverse) {
            (Some(0), true) => ids.len() - 1,
            (Some(i), true) => i - 1,
            (Some(i), false) => (i + 1) % ids.len(),
            (None, true) => ids.len() - 1,
            (None, false) => 0,
        };
        self.focus = Some(ids[index]);
    }

    pub fn activate_focused(&self) -> Option<WidgetAction> {
        let id = self.focus?;
        match self.widget(id).map(|w| &w.kind) {
            Some(WidgetKind::Button) => Some(WidgetAction::Activate(id)),
            Some(WidgetKind::TextField { .. }) => Some(WidgetAction::Submit(id)),
            _ => None,
        }
    }

    pub fn insert_text(&mut self, text: &str) {
        let Some(id) = self.focus else { return };
        let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id && w.enabled) else { return };
        if let WidgetKind::TextField { value, max_chars } = &mut widget.kind {
            for ch in text.chars().filter(|ch| !ch.is_control()) {
                if value.chars().count() >= *max_chars { break; }
                value.push(ch);
            }
        }
    }

    pub fn backspace(&mut self) {
        let Some(id) = self.focus else { return };
        if let Some(Widget { kind: WidgetKind::TextField { value, .. }, .. }) = self.widgets.iter_mut().find(|w| w.id == id && w.enabled) {
            value.pop();
        }
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
        if !focused { self.captured_slider = None; self.hover = None; }
    }

    fn widget(&self, id: usize) -> Option<&Widget> { self.widgets.iter().find(|w| w.id == id) }
    fn focusable(&self, id: usize) -> bool { self.widget(id).is_some_and(|w| w.enabled) }

    fn set_slider_from_pointer(&mut self, id: usize, x: f32) {
        let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id && w.enabled) else { return };
        if let WidgetKind::Slider { min, max, value } = &mut widget.kind {
            let width = widget.bounds.width.max(f32::EPSILON);
            let t = ((x - widget.bounds.x) / width).clamp(0.0, 1.0);
            *value = *min + (*max - *min) * t;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect { Rect { x, y, width, height } }

    #[test]
    fn stack_push_and_back_restore_parent_screen() {
        let mut ui = ScreenManager::default();
        ui.push(ScreenId::Options);
        assert_eq!(ui.current(), ScreenId::Options);
        assert_eq!(ui.depth(), 2);
        assert_eq!(ui.pop(), Some(ScreenId::Options));
        assert_eq!(ui.current(), ScreenId::Pause);
        assert_eq!(ui.pop(), None);
    }

    #[test]
    fn pointer_hit_test_button_and_keyboard_focus_activate_widgets() {
        let mut ui = ScreenManager::default();
        ui.set_widgets(vec![Widget::button(4, rect(10.0, 10.0, 40.0, 20.0)), Widget::button(8, rect(60.0, 10.0, 40.0, 20.0))]);
        assert_eq!(ui.pointer_down((20.0, 15.0)), Some(WidgetAction::Activate(4)));
        ui.focus_next(false);
        assert_eq!(ui.focus(), Some(8));
        assert_eq!(ui.activate_focused(), Some(WidgetAction::Activate(8)));
    }

    #[test]
    fn slider_drag_text_input_and_focus_loss_are_stateful() {
        let mut ui = ScreenManager::default();
        ui.set_widgets(vec![Widget::slider(1, rect(0.0, 0.0, 100.0, 10.0), 30.0, 110.0, 70.0), Widget::text_field(2, rect(0.0, 20.0, 100.0, 20.0), "", 5)]);
        ui.pointer_down((100.0, 5.0));
        assert!(matches!(ui.widgets()[0].kind, WidgetKind::Slider { value: 110.0, .. }));
        ui.pointer_move((50.0, 5.0));
        assert!(matches!(ui.widgets()[0].kind, WidgetKind::Slider { value: 70.0, .. }));
        ui.pointer_up();
        ui.pointer_down((10.0, 25.0));
        ui.insert_text("ab\ncdef");
        ui.backspace();
        assert!(matches!(&ui.widgets()[1].kind, WidgetKind::TextField { value, .. } if value == "abcd"));
        ui.set_window_focused(false);
        assert_eq!(ui.pointer_down((10.0, 25.0)), None);
    }

    #[test]
    fn menu_layout_drives_hitboxes_and_preserves_server_address_text() {
        let options = pause_menu_widgets(800, 600, 1, &ClientOptions::default());
        assert_eq!(options.len(), 12);
        assert!(matches!(options[0].kind, WidgetKind::Slider { .. }));
        assert!(options[1].bounds.contains((400.0, 196.0)));
        let controls = pause_menu_widgets(800, 600, 3, &ClientOptions::default());
        assert_eq!(controls.len(), 10);
        assert!(controls[0].bounds.contains((400.0, 154.0)));

        let mut ui = ScreenManager::default();
        let widgets = pause_menu_widgets(800, 600, 2, &ClientOptions::default());
        ui.set_widgets(widgets.clone());
        ui.set_focus(0);
        ui.insert_text("localhost:25565");
        ui.set_widgets(widgets);
        assert!(matches!(&ui.widgets()[0].kind, WidgetKind::TextField { value, .. } if value == "localhost:25565"));
    }

    #[test]
    fn server_page_layout_exposes_name_address_actions_and_saved_rows() {
        let widgets = server_list_widgets(1024, 768, 8);
        assert_eq!(widgets.len(), 17); // nine controls + six visible saved rows + two fields
        assert!(matches!(widgets[0].kind, WidgetKind::TextField { .. }));
        assert!(matches!(widgets[1].kind, WidgetKind::TextField { .. }));
        assert!(widgets.iter().any(|widget| widget.id == 1005));
        assert!(!widgets.iter().any(|widget| widget.id == 1006));
        assert!(widgets.iter().any(|widget| widget.id == 10));
        let mut manager = ScreenManager::default();
        manager.set_widgets(widgets);
        manager.set_focus(0);
        manager.insert_text("Server name");
        assert_eq!(manager.text_value(0), Some("Server name"));
        manager.set_text_value(0, "Edited");
        assert_eq!(manager.text_value(0), Some("Edited"));
        let scrolled = server_list_widgets_scrolled(1024, 768, 10, 4);
        assert!(scrolled.iter().any(|widget| widget.id == 1004));
        assert!(scrolled.iter().any(|widget| widget.id == 1009));
        assert!(!scrolled.iter().any(|widget| widget.id == 1003));
    }
}
