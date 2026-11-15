//! Persisted client options that affect the renderer.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientOptions {
    pub fov_degrees: f32,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self { fov_degrees: 70.0 }
    }
}

impl ClientOptions {
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .map(|mut options| {
                options.fov_degrees = options.fov_degrees.clamp(30.0, 110.0);
                options
            })
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|e| format!("create options directory: {e}"))?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| format!("encode options: {e}"))?;
        fs::write(path, bytes).map_err(|e| format!("write options: {e}"))
    }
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
    use super::ClientOptions;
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
        let options = ClientOptions { fov_degrees: 95.0 };
        options.save(&path).unwrap();
        assert_eq!(ClientOptions::load(&path), options);
        std::fs::write(&path, br#"{"fov_degrees":999}"#).unwrap();
        assert_eq!(ClientOptions::load(&path).fov_degrees, 110.0);
        let _ = std::fs::remove_file(&path);
    }
}
