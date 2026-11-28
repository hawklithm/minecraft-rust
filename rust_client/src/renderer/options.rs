//! Persisted client options that affect the renderer.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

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
    /// Physical key codes serde-encoded by winit's stable enum variant names.
    #[serde(default = "default_movement_bindings", deserialize_with = "deserialize_movement_bindings")]
    pub movement_key_bindings: [Option<winit::keyboard::KeyCode>; 7],
}

pub const MOVEMENT_ACTION_NAMES: [&str; 7] = ["FORWARD", "LEFT", "BACK", "RIGHT", "JUMP", "SNEAK", "SPRINT"];

pub fn default_movement_bindings() -> [Option<winit::keyboard::KeyCode>; 7] {
    use winit::keyboard::KeyCode::*;
    [Some(KeyW), Some(KeyA), Some(KeyS), Some(KeyD), Some(Space), Some(ShiftLeft), Some(ControlLeft)]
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
            movement_key_bindings: default_movement_bindings(),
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
    use super::{default_movement_bindings, mouse_sensitivity_degrees_per_pixel, ClientOptions};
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
            movement_key_bindings: default_movement_bindings(),
        }.sanitize();
        assert_eq!(options.fov_degrees, 70.0);
        assert_eq!(options.render_distance, 32);
        assert_eq!(options.simulation_distance, 2);
        assert!(!options.vsync);
        assert_eq!(options.gui_scale, 4);
        assert_eq!(options.sensitivity, 0.5);
        assert_eq!(options.master_volume, 0.0);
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
}
