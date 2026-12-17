//! Pure, allowlisted native launcher plan. No shell or credentials in arguments.
use std::ffi::OsString;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchMode {
    Simulated,
    OfflineBrain,
    OfflineCapture,
    OfflinePrivate,
    LocalAudio,
    LocalSpeech,
    LocalDuplex,
    CloudSynthetic,
    CloudCapture,
    CloudPrivate,
    CloudPrivateMcp,
    CloudBackgroundMcp,
    CloudBackground,
    CloudDrive,
    CloudGuide,
    CloudLive,
    CloudLiveScreen,
}

pub const MODES: [(LaunchMode, &str); 17] = [
    (LaunchMode::Simulated, "Simulation (no devices or provider)"),
    (LaunchMode::OfflineBrain, "Offline brain test"),
    (LaunchMode::OfflineCapture, "Offline screen capture"),
    (LaunchMode::OfflinePrivate, "Offline private-app capture"),
    (LaunchMode::LocalAudio, "Local audio recording and playback"),
    (LaunchMode::LocalSpeech, "Local speech recognition"),
    (LaunchMode::LocalDuplex, "Local duplex audio test"),
    (LaunchMode::CloudSynthetic, "AI with synthetic screen"),
    (LaunchMode::CloudCapture, "AI with primary screen"),
    (LaunchMode::CloudPrivate, "AI with private application"),
    (LaunchMode::CloudPrivateMcp, "Private AI + local MCP"),
    (LaunchMode::CloudBackgroundMcp, "Private actions + local MCP"),
    (LaunchMode::CloudBackground, "Private background actions"),
    (LaunchMode::CloudDrive, "Private foreground Drive"),
    (LaunchMode::CloudGuide, "Visual Guide"),
    (LaunchMode::CloudLive, "Live voice"),
    (LaunchMode::CloudLiveScreen, "Live voice and screen"),
];

pub struct LaunchPlan {
    pub binary: &'static str,
    pub args: Vec<OsString>,
}

impl LaunchMode {
    /// Scope and behavior explained before a session can be opened.
    pub fn description(self) -> &'static str {
        match self {
            Self::Simulated => "Try the interface without a model, microphone, or screen capture.",
            Self::OfflineBrain => "Verify the local brain with synthetic data only.",
            Self::OfflineCapture => "Check approved primary-display capture locally, without AI billing.",
            Self::OfflinePrivate => "Check selected-application capture locally, without AI billing.",
            Self::LocalAudio => "Record and play local audio. No provider connection.",
            Self::LocalSpeech => "Transcribe locally using the installed speech model.",
            Self::LocalDuplex => "Exercise the local microphone and speaker with synthetic audio.",
            Self::CloudSynthetic => "Send synthetic test images to the selected model.",
            Self::CloudCapture => "Ask questions about your approved primary display. No computer actions.",
            Self::CloudPrivate => "Ask questions about one approved application. No computer actions.",
            Self::CloudPrivateMcp => "Share the approved private application with a local MCP client, read-only.",
            Self::CloudBackgroundMcp => "Allow an approved local MCP client to submit private UI Automation tasks.",
            Self::CloudBackground => "Operate supported controls in one approved application using UI Automation.",
            Self::CloudDrive => "Perform limited input in the approved foreground application.",
            Self::CloudGuide => "Receive read-only visual guidance and temporary highlights.",
            Self::CloudLive => "Talk to the Realtime model. Microphone and speaker approval required.",
            Self::CloudLiveScreen => "Talk about the approved primary display. Separate screen consent required.",
        }
    }

    pub fn needs_python(self) -> bool {
        !matches!(self, Self::Simulated | Self::LocalAudio)
    }

    pub fn cloud(self) -> bool {
        matches!(
            self,
            Self::CloudSynthetic
                | Self::CloudCapture
                | Self::CloudPrivate
                | Self::CloudPrivateMcp
                | Self::CloudBackgroundMcp
                | Self::CloudBackground
                | Self::CloudDrive
                | Self::CloudGuide
                | Self::CloudLive
                | Self::CloudLiveScreen
        )
    }

    pub fn realtime(self) -> bool {
        matches!(self, Self::CloudLive | Self::CloudLiveScreen)
    }

    pub fn plan(self, python: Option<&Path>, provider: &str) -> Result<LaunchPlan, String> {
        if self.cloud() {
            if self.realtime() {
                crate::desktop_provider::live_endpoint(provider)?;
            } else {
                crate::desktop_provider::validate_desktop_route(provider)?;
            }
        } else if !provider.is_empty() {
            return Err("offline modes do not accept a cloud provider".into());
        }
        let (binary, flag) = match self {
            Self::Simulated => ("freefall-native-preview.exe", None),
            Self::OfflineBrain => ("freefall-native-preview.exe", Some("--offline-brain")),
            Self::OfflineCapture => ("freefall-native-preview.exe", Some("--offline-capture")),
            Self::OfflinePrivate => ("freefall-native-preview.exe", Some("--offline-private")),
            Self::LocalAudio => ("freefall-audio-preview.exe", None),
            Self::LocalSpeech => ("freefall-audio-preview.exe", Some("--local-stt")),
            Self::LocalDuplex => ("freefall-live-window.exe", Some("--local-device")),
            Self::CloudSynthetic => ("freefall-native-preview.exe", Some("--cloud-vault-synthetic")),
            Self::CloudCapture => ("freefall-native-preview.exe", Some("--cloud-vault-capture")),
            Self::CloudPrivate => ("freefall-native-preview.exe", Some("--cloud-vault-private")),
            Self::CloudPrivateMcp => ("freefall-native-preview.exe", Some("--cloud-vault-private-mcp")),
            Self::CloudBackgroundMcp => ("freefall-native-preview.exe", Some("--cloud-vault-background-mcp")),
            Self::CloudBackground => ("freefall-native-preview.exe", Some("--cloud-vault-background")),
            Self::CloudDrive => ("freefall-native-preview.exe", Some("--cloud-vault-drive")),
            Self::CloudGuide => ("freefall-native-preview.exe", Some("--cloud-vault-guide")),
            Self::CloudLive => ("freefall-live-window.exe", Some("--cloud-vault")),
            Self::CloudLiveScreen => ("freefall-live-window.exe", Some("--cloud-vault-screen")),
        };
        let mut args = Vec::new();
        if let Some(flag) = flag {
            let path = python
                .filter(|p| p.is_absolute() && p.is_file())
                .ok_or("select a trusted absolute Python executable with Freefall installed")?;
            args.push(flag.into());
            args.push(path.as_os_str().to_owned());
        }
        if self.cloud() {
            args.push(provider.into());
        }
        Ok(LaunchPlan { binary, args })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_modes_use_fixed_binaries_and_exact_argument_boundaries() {
        let python = std::env::current_exe().unwrap();
        for (mode, _) in MODES {
            let provider = if mode.realtime() {
                "openai-realtime:test-model"
            } else if mode.cloud() {
                "openai:test-model"
            } else {
                ""
            };
            let plan = mode.plan(Some(&python), provider).unwrap();
            assert!(matches!(
                plan.binary,
                "freefall-native-preview.exe" | "freefall-audio-preview.exe" | "freefall-live-window.exe"
            ));
            assert_eq!(
                plan.args.len(),
                if mode.cloud() {
                    3
                } else if mode.needs_python() {
                    2
                } else {
                    0
                }
            );
            if mode.needs_python() {
                assert_eq!(plan.args[1], python.as_os_str());
                assert!(mode.plan(None, provider).is_err());
            }
        }
    }

    #[test]
    fn rejects_unapproved_routes_and_shell_fragments() {
        let python = std::env::current_exe().unwrap();
        for bad in [
            "openai-realtime:a?redirect",
            "gemini-live:test",
            "openai-realtime:../a",
            "openai-realtime:a;whoami",
        ] {
            assert!(LaunchMode::CloudLiveScreen.plan(Some(&python), bad).is_err());
        }
        assert!(LaunchMode::CloudGuide.plan(Some(&python), "http://other.test").is_err());
        assert!(LaunchMode::Simulated.plan(None, "openai:test-model").is_err());
    }
}
