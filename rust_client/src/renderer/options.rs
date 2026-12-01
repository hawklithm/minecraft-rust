//! Persisted client options that affect the renderer.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "device", content = "button", rename_all = "snake_case")]
pub enum ActionBinding {
    Keyboard(winit::keyboard::KeyCode),
    Mouse(MouseBinding),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseBinding {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    Other(u16),
}

pub const ACTION_BINDING_COUNT: usize = 19;
pub const SWAP_OFFHAND_ACTION_INDEX: usize = 18;
pub const ACTION_NAMES: [&str; ACTION_BINDING_COUNT] = [
    "INVENTORY", "CHAT", "CONTAINER DROP", "SCREENSHOT",
    "HOTBAR 1", "HOTBAR 2", "HOTBAR 3", "HOTBAR 4", "HOTBAR 5",
    "HOTBAR 6", "HOTBAR 7", "HOTBAR 8", "HOTBAR 9",
    "ATTACK", "USE ITEM", "CREATIVE PICK", "DEBUG OVERLAY", "TOGGLE PERSPECTIVE",
    "SWAP OFFHAND",
];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientOptions {
    pub fov_degrees: f32,
    pub render_distance: u8,
    pub simulation_distance: u8,
    pub vsync: bool,
    /// 0 means automatic GUI scaling; 1–4 are explicit scale levels.
    pub gui_scale: u8,
    /// Vanilla's normalized slider value (0.0–1.0).
    pub sensitivity: f32,
    pub master_volume: f32,
    /// Native mouse inversion toggles; true flips the corresponding axis.
    pub invert_x: bool,
    pub invert_y: bool,
    /// Show `HH:MM` timestamps on incoming chat lines.
    pub chat_timestamps: bool,
    /// Hide in-game HUD elements while keeping debug text and open screens.
    pub hud_hidden: bool,
    /// Physical key codes serde-encoded by winit's stable enum variant names.
    #[serde(default = "default_movement_bindings", deserialize_with = "deserialize_movement_bindings")]
    pub movement_key_bindings: [Option<winit::keyboard::KeyCode>; 7],
    #[serde(default = "default_action_bindings", deserialize_with = "deserialize_action_bindings")]
    pub action_bindings: [Option<ActionBinding>; ACTION_BINDING_COUNT],
}

pub const MOVEMENT_ACTION_NAMES: [&str; 7] = ["FORWARD", "LEFT", "BACK", "RIGHT", "JUMP", "SNEAK", "SPRINT"];

pub fn default_movement_bindings() -> [Option<winit::keyboard::KeyCode>; 7] {
    use winit::keyboard::KeyCode::*;
    [Some(KeyW), Some(KeyA), Some(KeyS), Some(KeyD), Some(Space), Some(ShiftLeft), Some(ControlLeft)]
}

pub fn default_action_bindings() -> [Option<ActionBinding>; ACTION_BINDING_COUNT] {
    use winit::keyboard::KeyCode::*;
    use ActionBinding::{Keyboard as K, Mouse as M};
    use MouseBinding::{Left, Middle, Right};
    [
        Some(K(KeyE)), Some(K(KeyT)), Some(K(KeyQ)), Some(K(F2)),
        Some(K(Digit1)), Some(K(Digit2)), Some(K(Digit3)), Some(K(Digit4)), Some(K(Digit5)),
        Some(K(Digit6)), Some(K(Digit7)), Some(K(Digit8)), Some(K(Digit9)),
        Some(M(Left)), Some(M(Right)), Some(M(Middle)), Some(K(F3)), Some(K(F5)), Some(K(KeyF)),
    ]
}

fn deserialize_action_bindings<'de, D>(deserializer: D) -> Result<[Option<ActionBinding>; ACTION_BINDING_COUNT], D::Error>
where D: serde::Deserializer<'de> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let defaults = default_action_bindings();
    let mut bindings = defaults;
    if let Some(entries) = value.as_array() {
        for (index, entry) in entries.iter().enumerate().take(bindings.len()) {
            bindings[index] = serde_json::from_value(entry.clone()).unwrap_or(defaults[index]);
        }
    }
    Ok(bindings)
}

fn deserialize_movement_bindings<'de, D>(deserializer: D) -> Result<[Option<winit::keyboard::KeyCode>; 7], D::Error>
where D: serde::Deserializer<'de> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let mut bindings = default_movement_bindings();
    if let Some(entries) = value.as_array() {
        for (index, entry) in entries.iter().enumerate().take(bindings.len()) {
            bindings[index] = serde_json::from_value(entry.clone()).unwrap_or(None);
        }
    }
    Ok(bindings)
}

pub fn key_display_name(key: winit::keyboard::KeyCode) -> String {
    use winit::keyboard::KeyCode::*;
    let name = match key {
        KeyA => "A", KeyB => "B", KeyC => "C", KeyD => "D", KeyE => "E", KeyF => "F",
        KeyG => "G", KeyH => "H", KeyI => "I", KeyJ => "J", KeyK => "K", KeyL => "L",
        KeyM => "M", KeyN => "N", KeyO => "O", KeyP => "P", KeyQ => "Q", KeyR => "R",
        KeyS => "S", KeyT => "T", KeyU => "U", KeyV => "V", KeyW => "W", KeyX => "X",
        KeyY => "Y", KeyZ => "Z", Digit0 => "0", Digit1 => "1", Digit2 => "2", Digit3 => "3",
        Digit4 => "4", Digit5 => "5", Digit6 => "6", Digit7 => "7", Digit8 => "8", Digit9 => "9",
        Space => "SPACE", ShiftLeft => "LEFT SHIFT", ShiftRight => "RIGHT SHIFT",
        ControlLeft => "LEFT CTRL", ControlRight => "RIGHT CTRL", AltLeft => "LEFT ALT", AltRight => "RIGHT ALT",
        Enter => "ENTER", NumpadEnter => "NUMPAD ENTER", Escape => "ESCAPE", Tab => "TAB",
        ArrowUp => "UP ARROW", ArrowDown => "DOWN ARROW", ArrowLeft => "LEFT ARROW", ArrowRight => "RIGHT ARROW",
        _ => return format!("{key:?}").to_ascii_uppercase(),
    };
    name.to_owned()
}

pub fn binding_display_name(binding: Option<ActionBinding>) -> String {
    match binding {
        Some(ActionBinding::Keyboard(key)) => key_display_name(key),
        Some(ActionBinding::Mouse(MouseBinding::Left)) => "MOUSE LEFT".into(),
        Some(ActionBinding::Mouse(MouseBinding::Right)) => "MOUSE RIGHT".into(),
        Some(ActionBinding::Mouse(MouseBinding::Middle)) => "MOUSE MIDDLE".into(),
        Some(ActionBinding::Mouse(MouseBinding::Back)) => "MOUSE BACK".into(),
        Some(ActionBinding::Mouse(MouseBinding::Forward)) => "MOUSE FORWARD".into(),
        Some(ActionBinding::Mouse(MouseBinding::Other(index))) => format!("MOUSE {index}"),
        None => "UNBOUND".into(),
    }
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            fov_degrees: 70.0,
            render_distance: 8,
            simulation_distance: 8,
            vsync: true,
            gui_scale: 0,
            sensitivity: 0.5,
            master_volume: 1.0,
            invert_x: false,
            invert_y: false,
            chat_timestamps: false,
            hud_hidden: false,
            movement_key_bindings: default_movement_bindings(),
            action_bindings: default_action_bindings(),
        }
    }
}

impl ClientOptions {
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .map(Self::sanitize)
            .unwrap_or_default()
    }

    pub fn sanitize(mut self) -> Self {
        self.fov_degrees = bounded(self.fov_degrees, 70.0, 30.0, 110.0);
        self.render_distance = self.render_distance.clamp(2, 32);
        self.simulation_distance = self.simulation_distance.clamp(2, 32);
        self.gui_scale = self.gui_scale.min(4);
        self.sensitivity = bounded(self.sensitivity, 0.5, 0.0, 1.0);
        self.master_volume = bounded(self.master_volume, 1.0, 0.0, 1.0);
        self
    }

    pub fn reset_movement_bindings(&mut self) {
        self.movement_key_bindings = default_movement_bindings();
    }

    pub fn reset_action_bindings(&mut self) {
        self.action_bindings = default_action_bindings();
    }

    pub fn reset_all_bindings(&mut self) {
        self.reset_movement_bindings();
        self.reset_action_bindings();
    }

    pub fn binding_conflicts(&self, binding_index: usize) -> bool {
        let Some(binding) = self.binding_at(binding_index) else { return false };
        (0..7 + ACTION_BINDING_COUNT).any(|other| other != binding_index && self.binding_at(other) == Some(binding))
    }

    pub fn binding_at(&self, binding_index: usize) -> Option<ActionBinding> {
        if binding_index < 7 {
            self.movement_key_bindings[binding_index].map(ActionBinding::Keyboard)
        } else {
            self.action_bindings.get(binding_index - 7).copied().flatten()
        }
    }

    pub fn set_binding(&mut self, binding_index: usize, value: Option<ActionBinding>) -> bool {
        if binding_index < 7 {
            match value {
                Some(ActionBinding::Keyboard(key)) => { self.movement_key_bindings[binding_index] = Some(key); true },
                None => { self.movement_key_bindings[binding_index] = None; true },
                Some(ActionBinding::Mouse(_)) => false,
            }
        } else if let Some(binding) = self.action_bindings.get_mut(binding_index - 7) {
            *binding = value;
            true
        } else {
            false
        }
    }

    pub fn action_binding_conflicts(&self, index: usize) -> bool {
        self.binding_conflicts(7 + index)
    }

    pub fn movement_binding_conflicts(&self, index: usize) -> bool {
        let Some(binding) = self.movement_key_bindings.get(index).and_then(Option::as_ref) else { return false };
        self.movement_key_bindings.iter().enumerate().any(|(other, candidate)| other != index && candidate.as_ref() == Some(binding))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|e| format!("create options directory: {e}"))?;
        let bytes = serde_json::to_vec_pretty(&self.sanitize()).map_err(|e| format!("encode options: {e}"))?;
        fs::write(path, bytes).map_err(|e| format!("write options: {e}"))
    }
}

fn bounded(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

pub fn mouse_sensitivity_degrees_per_pixel(sensitivity: f32) -> f32 {
    let normalized = bounded(sensitivity, 0.5, 0.0, 1.0);
    ((0.6 * normalized + 0.2).powi(3)) * 8.0 * 0.15
}

pub fn options_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MC_CLIENT_OPTIONS") {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    base.unwrap_or_else(|| PathBuf::from("."))
        .join("re_minecraft")
        .join("options.json")
}

#[cfg(test)]
mod tests {
    use super::{default_action_bindings, default_movement_bindings, mouse_sensitivity_degrees_per_pixel, ClientOptions};
    use std::fs;
    use std::path::PathBuf;

    fn temp_options_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "re_minecraft_options_{}_{}.json",
            std::process::id(),
            label
        ))
    }

    #[test]
    fn missing_options_use_vanilla_default_fov() {
        let path = temp_options_path("missing");
        let _ = std::fs::remove_file(&path);
        assert_eq!(ClientOptions::load(&path), ClientOptions::default());
    }

    #[test]
    fn options_round_trip_and_clamp_invalid_fov_range() {
        let path = temp_options_path("roundtrip");
        let options = ClientOptions { fov_degrees: 95.0, ..ClientOptions::default() };
        options.save(&path).unwrap();
        assert_eq!(ClientOptions::load(&path), options);
        std::fs::write(&path, br#"{"fov_degrees":999}"#).unwrap();
        assert_eq!(ClientOptions::load(&path).fov_degrees, 110.0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn old_options_json_uses_defaults_for_new_fields() {
        let path = temp_options_path("old-format");
        fs::write(&path, r#"{"fov_degrees":85.0}"#).unwrap();
        let options = ClientOptions::load(&path);
        assert_eq!(options.fov_degrees, 85.0);
        assert_eq!(options.render_distance, 8);
        assert_eq!(options.simulation_distance, 8);
        assert!(options.vsync);
        assert_eq!(options.gui_scale, 0);
        assert_eq!(options.sensitivity, 0.5);
        assert_eq!(options.master_volume, 1.0);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn settings_ranges_and_non_finite_values_are_sanitized() {
        let options = ClientOptions {
            fov_degrees: f32::NAN,
            render_distance: 255,
            simulation_distance: 0,
            vsync: false,
            gui_scale: 255,
            sensitivity: f32::INFINITY,
            master_volume: -1.0,
            invert_x: true,
            invert_y: false,
            chat_timestamps: true,
            hud_hidden: false,
            movement_key_bindings: default_movement_bindings(),
            action_bindings: super::default_action_bindings(),
        }.sanitize();
        assert!(options.invert_x);
        assert!(!options.invert_y);
        assert!(options.chat_timestamps);
        assert_eq!(options.fov_degrees, 70.0);
        assert_eq!(options.render_distance, 32);
        assert_eq!(options.simulation_distance, 2);
        assert!(!options.vsync);
        assert_eq!(options.gui_scale, 4);
        assert_eq!(options.sensitivity, 0.5);
        assert_eq!(options.master_volume, 0.0);
    }

    #[test]
    fn inversion_toggles_persist_and_round_trip() {
        let path = temp_options_path("inversion");
        let options = ClientOptions { invert_x: true, invert_y: true, ..ClientOptions::default() };
        options.save(&path).unwrap();
        assert_eq!(ClientOptions::load(&path).invert_x, true);
        assert_eq!(ClientOptions::load(&path).invert_y, true);
        fs::write(&path, br#"{"invert_x":true}"#).unwrap();
        let loaded = ClientOptions::load(&path);
        assert!(loaded.invert_x);
        assert!(!loaded.invert_y, "missing toggle keeps its default");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn chat_timestamps_toggle_persists_and_round_trips() {
        let path = temp_options_path("chat-timestamps");
        let options = ClientOptions { chat_timestamps: true, ..ClientOptions::default() };
        options.save(&path).unwrap();
        assert_eq!(ClientOptions::load(&path).chat_timestamps, true);
        fs::write(&path, br#"{"chat_timestamps":true}"#).unwrap();
        let loaded = ClientOptions::load(&path);
        assert!(loaded.chat_timestamps);
        assert!(!loaded.invert_x, "missing toggles keep their defaults");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn hud_hidden_defaults_off_and_persists_with_legacy_options() {
        let path = temp_options_path("hud-hidden");
        assert!(!ClientOptions::default().hud_hidden);
        fs::write(&path, br#"{"fov_degrees":85.0}"#).unwrap();
        assert!(!ClientOptions::load(&path).hud_hidden, "legacy options keep HUD visible");

        let options = ClientOptions { hud_hidden: true, ..ClientOptions::default() };
        options.save(&path).unwrap();
        assert!(ClientOptions::load(&path).hud_hidden);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn sensitivity_curve_preserves_the_existing_default_turn_rate() {
        assert!((mouse_sensitivity_degrees_per_pixel(0.5) - 0.15).abs() < 0.00001);
        assert!(mouse_sensitivity_degrees_per_pixel(0.0) < mouse_sensitivity_degrees_per_pixel(0.5));
        assert!(mouse_sensitivity_degrees_per_pixel(1.0) > mouse_sensitivity_degrees_per_pixel(0.5));
        assert_eq!(mouse_sensitivity_degrees_per_pixel(f32::NAN), 0.15);
    }

    #[test]
    fn movement_bindings_have_native_defaults_round_trip_and_keep_legacy_defaults() {
        let path = temp_options_path("movement-bindings");
        let mut options = ClientOptions::default();
        assert_eq!(options.movement_key_bindings, default_movement_bindings());
        options.movement_key_bindings[0] = Some(winit::keyboard::KeyCode::KeyI);
        options.movement_key_bindings[1] = Some(winit::keyboard::KeyCode::KeyI);
        assert!(options.movement_binding_conflicts(0));
        options.save(&path).unwrap();
        assert_eq!(ClientOptions::load(&path), options);
        fs::write(&path, br#"{"fov_degrees":85.0}"#).unwrap();
        assert_eq!(ClientOptions::load(&path).movement_key_bindings, default_movement_bindings());
        fs::write(&path, br#"{"fov_degrees":95.0,"movement_key_bindings":["not-a-key"]}"#).unwrap();
        let invalid = ClientOptions::load(&path);
        assert_eq!(invalid.fov_degrees, 95.0);
        assert_eq!(invalid.movement_key_bindings[0], None);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn action_bindings_preserve_legacy_json_and_round_trip_keyboard_and_mouse() {
        let path = temp_options_path("action-bindings");
        fs::write(&path, br#"{"fov_degrees":85.0,"movement_key_bindings":["KeyW","KeyA","KeyS","KeyD","Space","ShiftLeft","ControlLeft"]}"#).unwrap();
        let mut options = ClientOptions::load(&path);
        assert_eq!(options.fov_degrees, 85.0);
        assert_eq!(options.movement_key_bindings, default_movement_bindings());
        assert_eq!(options.action_bindings, default_action_bindings());
        assert_eq!(options.action_bindings[16], Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::F3)));
        assert_eq!(options.action_bindings[super::SWAP_OFFHAND_ACTION_INDEX], Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyF)));
        assert_eq!(super::ACTION_NAMES[super::SWAP_OFFHAND_ACTION_INDEX], "SWAP OFFHAND");
        options.action_bindings[0] = Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyW));
        options.action_bindings[13] = Some(super::ActionBinding::Mouse(super::MouseBinding::Middle));
        options.action_bindings[14] = Some(super::ActionBinding::Mouse(super::MouseBinding::Other(6)));
        options.action_bindings[super::SWAP_OFFHAND_ACTION_INDEX] = Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyP));
        options.save(&path).unwrap();
        let loaded = ClientOptions::load(&path);
        assert_eq!(loaded.action_bindings, options.action_bindings);
        assert!(loaded.binding_conflicts(7));
        assert_eq!(super::binding_display_name(loaded.binding_at(20)), "MOUSE MIDDLE");
        let mut previous = serde_json::to_value(default_action_bindings()).unwrap();
        previous.as_array_mut().unwrap().truncate(16); // prior schema before DEBUG OVERLAY and TOGGLE PERSPECTIVE
        fs::write(&path, serde_json::json!({"action_bindings": previous}).to_string()).unwrap();
        let migrated = ClientOptions::load(&path);
        assert_eq!(migrated.action_bindings.len(), 19);
        assert_eq!(migrated.action_bindings[16], Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::F3)));
        assert_eq!(migrated.action_bindings[17], Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::F5)));
        assert_eq!(migrated.action_bindings[super::SWAP_OFFHAND_ACTION_INDEX], Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyF)));

        let mut previous_current = serde_json::to_value(default_action_bindings()).unwrap();
        previous_current.as_array_mut().unwrap()[17] = serde_json::to_value(Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyP))).unwrap();
        previous_current.as_array_mut().unwrap().truncate(18); // 18-action options file from before offhand binding
        fs::write(&path, serde_json::json!({"action_bindings": previous_current}).to_string()).unwrap();
        let migrated = ClientOptions::load(&path);
        assert_eq!(migrated.action_bindings.len(), 19);
        assert_eq!(migrated.action_bindings[17], Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyP)));
        assert_eq!(migrated.action_bindings[super::SWAP_OFFHAND_ACTION_INDEX], Some(super::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyF)));
        let movement_before = migrated.movement_key_bindings[0];
        let mut movement_only = migrated;
        assert!(!movement_only.set_binding(0, Some(super::ActionBinding::Mouse(super::MouseBinding::Other(6)))));
        assert_eq!(movement_only.movement_key_bindings[0], movement_before);
        let _ = fs::remove_file(path);
    }
}
