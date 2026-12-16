//! Local-only snapshot of visible app instances for native consent.
//! Never choose an app by name again after consent.

use freefall_client_core::privacy::{CaptureScope, TargetBinding};

use crate::win::probe;

#[derive(Clone)]
pub struct PrivateApp {
    binding: TargetBinding,
    image: String,
    name: String,
}

fn safe_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 1024
        && !s.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl PrivateApp {
    pub fn pid(&self) -> u32 {
        self.binding.pid
    }

    pub fn label(&self) -> String {
        format!("{} (PID {})", self.name, self.pid())
    }

    pub fn disclosure(&self) -> String {
        format!(
            "Share only windows owned by {} (PID {}) on the primary display, with the local offline brain?\nExecutable: {}\nOther windows are excluded; visible secrets within this app can still be captured. No cloud provider, real input or microphone. If this app exits, is minimized, or is no longer capturable, sharing stops. Stop or Close ends the session; Esc twice may not reach elevated windows. Start private sharing?",
            self.name,
            self.pid(),
            self.image
        )
    }

    pub fn cloud_disclosure(&self, provider: &crate::desktop_provider::PreparedProvider) -> String {
        format!(
            "{} Share ONLY windows directly owned by {} (PID {}) on the primary display.\nExecutable: {}\nOther applications and shared-host windows are excluded. Visible secrets in this app may be sent with your request. OpenRouter may route data downstream. No microphone or real input. Stop or Close ends sharing; Esc twice may not reach elevated windows. Charges and retention apply; sent data cannot be recalled. Start private cloud sharing?",
            provider.disclosure(),
            self.name,
            self.pid(),
            self.image
        )
    }

    /// Fail closed if the approved process disappeared or its PID was reused.
    pub(crate) fn scope(&self) -> Result<CaptureScope, String> {
        if probe::start_time(self.pid()) != Some(self.binding.start_time) {
            return Err("selected application exited; reopen the picker".into());
        }
        if !probe::windows()
            .iter()
            .any(|(_, w)| w.owner == self.binding && w.on_screen)
        {
            return Err("selected application has no visible window".into());
        }
        Ok(CaptureScope::Private {
            display: 1,
            binding: self.binding,
            name: self.name.clone(),
        })
    }
}

/// Return one entry per live process instance with a visible top-level
/// window. No window titles are read and this list is never sent to a brain.
/// The picker must not preselect an entry.
pub fn snapshot() -> Vec<PrivateApp> {
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for (_, window) in probe::windows() {
        let binding = window.owner;
        if !window.on_screen || binding.pid == std::process::id() || !seen.insert(binding) {
            continue;
        }
        let Some(image) = probe::image_path(binding.pid) else {
            continue;
        };
        let Some(name) = image.rsplit(['\\', '/']).next() else {
            continue;
        };
        if !safe_label(&image) || !safe_label(name) || name.len() > 128 {
            continue;
        }
        if probe::start_time(binding.pid) != Some(binding.start_time) {
            continue;
        }
        apps.push(PrivateApp {
            binding,
            name: name.to_owned(),
            image,
        });
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.pid().cmp(&b.pid()))
    });
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_ambiguous_and_control_labels() {
        for value in ["", "a\n", "a\u{202e}exe", "a\0"] {
            assert!(!safe_label(value));
        }
        assert!(safe_label("notepad.exe"));
    }

    #[test]
    fn stale_binding_cannot_be_resolved_again() {
        let app = PrivateApp {
            binding: TargetBinding {
                pid: std::process::id(),
                start_time: 0,
            },
            name: "test.exe".into(),
            image: "test.exe".into(),
        };
        assert!(app.scope().is_err());
    }
}
