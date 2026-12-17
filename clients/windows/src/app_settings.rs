//! Persist non-secret launcher choices only; never persist capture approval,
//! credentials, interpreter paths, screen content or automatic execution.
use crate::app_launcher::{LaunchMode, MODES};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MAX_SETTINGS_BYTES: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preferences {
    pub mode: LaunchMode,
    pub provider: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mode: LaunchMode::Simulated,
            provider: String::new(),
        }
    }
}

impl Preferences {
    pub fn new(mode: LaunchMode, provider: &str) -> Result<Self, String> {
        if mode.cloud() {
            if mode.realtime() {
                crate::desktop_provider::live_endpoint(provider)?;
            } else {
                crate::desktop_provider::validate_desktop_route(provider)?;
            }
        }
        Ok(Self {
            mode,
            provider: if mode.cloud() { provider.into() } else { String::new() },
        })
    }

    pub fn decode(raw: &[u8]) -> Result<Self, String> {
        if raw.len() as u64 > MAX_SETTINGS_BYTES {
            return Err("settings exceed size limit".into());
        }
        let value: Value = serde_json::from_slice(raw).map_err(|_| "invalid settings")?;
        let object = value.as_object().ok_or("invalid settings")?;
        if object.len() != 3 || value["version"] != 1 {
            return Err("unsupported settings format".into());
        }
        let name = value["mode"].as_str().ok_or("invalid settings mode")?;
        let mode = MODES
            .iter()
            .find(|(mode, _)| format!("{mode:?}") == name)
            .map(|(mode, _)| *mode)
            .ok_or("unknown settings mode")?;
        Self::new(mode, value["provider"].as_str().ok_or("invalid model")?)
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let valid = Self::new(self.mode, &self.provider)?;
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "mode": format!("{:?}", valid.mode),
            "provider": valid.provider
        }))
        .map_err(|_| "cannot encode settings".into())
    }
}

pub fn path() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    root.is_absolute()
        .then(|| root.join("SaiVaAI").join("preferences.json"))
}

pub fn load(path: &Path) -> Result<Preferences, String> {
    let file = std::fs::File::open(path).map_err(|_| "settings unavailable")?;
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read settings")?;
    Preferences::decode(&bytes)
}

pub fn save(path: &Path, preferences: &Preferences) -> Result<(), String> {
    let bytes = preferences.encode()?;
    let parent = path.parent().ok_or("settings directory unavailable")?;
    std::fs::create_dir_all(parent).map_err(|_| "cannot create settings directory")?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "system clock unavailable")?
        .as_nanos();
    let tmp = parent.join(format!("preferences-{}-{nonce}.tmp", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .map_err(|_| "cannot create temporary settings")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| "cannot write settings")?;
        drop(file);
        std::fs::rename(&tmp, path).map_err(|_| "cannot replace settings")
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result.map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_valid_model_and_mode_are_saved() {
        let preferences = Preferences::new(LaunchMode::CloudCapture, "openai:test-model").unwrap();
        let bytes = preferences.encode().unwrap();
        assert_eq!(Preferences::decode(&bytes).unwrap(), preferences);
        assert!(Preferences::new(LaunchMode::CloudLive, "openai:test-model").is_err());
        assert!(Preferences::new(LaunchMode::CloudCapture, "openai:https://example.org").is_err());
        assert_eq!(
            Preferences::new(LaunchMode::Simulated, "ignored").unwrap(),
            Preferences::default()
        );
        assert!(Preferences::decode(br#"{"version":1,"mode":"Simulated","provider":"","consent":true}"#).is_err());
        assert!(Preferences::decode(&vec![0; 4097]).is_err());
    }
}
