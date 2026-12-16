//! Immutable provider selection and isolated child environment for the
//! synthetic cloud desktop mode. No actual screen sharing.

use std::ffi::OsString;
use std::process::Command;

use serde_json::Value;

const CATALOG: &str = include_str!("../../../src/freefall/desktop_providers.json");
const RUNTIME_ENV: [&str; 7] = [
    "SystemRoot",
    "WINDIR",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

/// No Debug or serialization: this owns a snapshot of a credential.
pub struct PreparedProvider {
    spec: String,
    endpoint: String,
    credential_env: String,
    credential: OsString,
}

fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 128
        && model.as_bytes()[0].is_ascii_alphanumeric()
        && model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/:".contains(&c))
        && !model.contains("..")
        && !model.contains("//")
        && !model.ends_with(['/', ':'])
}

fn route(spec: &str) -> Result<(String, String), String> {
    let (vendor, model) = spec.split_once(':').ok_or("use vendor:model")?;
    if !valid_model(model) {
        return Err("invalid model identifier".into());
    }
    let catalog: Value = serde_json::from_str(CATALOG).map_err(|_| "invalid bundled provider catalog")?;
    let entry = catalog.get(vendor).ok_or("provider not yet enabled for desktop")?;
    let endpoint = entry["endpoint"].as_str().ok_or("invalid provider endpoint")?;
    let key = entry["credential_env"].as_str().ok_or("invalid credential name")?;
    Ok((endpoint.into(), key.into()))
}

impl PreparedProvider {
    /// Snapshot only the approved vendor's environment credential. This is a
    /// developer-stage mechanism, not a production credential store.
    pub fn from_environment(spec: &str) -> Result<Self, String> {
        let (endpoint, credential_env) = route(spec)?;
        let credential = std::env::var_os(&credential_env).ok_or("selected provider credential is missing")?;
        Self::new(spec, endpoint, credential_env, credential)
    }

    /// Read only this vendor's named Windows Generic Credential. No fallback
    /// to the environment when the stored credential is absent or invalid.
    #[cfg(windows)]
    pub fn from_windows_vault(spec: &str) -> Result<Self, String> {
        let (endpoint, credential_env) = route(spec)?;
        let vendor = spec.split_once(':').ok_or("use vendor:model")?.0;
        let credential = crate::credential_store::read(vendor)?;
        Self::new(spec, endpoint, credential_env, credential)
    }

    fn new(spec: &str, endpoint: String, credential_env: String, credential: OsString) -> Result<Self, String> {
        if !credential
            .to_str()
            .is_some_and(|key| !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| (33..=126).contains(&b)))
        {
            return Err("invalid selected provider credential".into());
        }
        Ok(Self {
            spec: spec.into(),
            endpoint,
            credential_env,
            credential,
        })
    }

    #[cfg(all(test, windows))]
    pub(crate) fn test_selection() -> Self {
        let spec = "openai:test-model";
        let (endpoint, name) = route(spec).unwrap();
        Self::new(spec, endpoint, name, "test-only-credential".into()).unwrap()
    }

    pub fn spec(&self) -> &str {
        &self.spec
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Native UI must display this and obtain separate capture consent before
    /// using the selection. This method never exposes the credential.
    pub fn disclosure(&self) -> String {
        format!(
            "Model: {}. Destination: {}. Requests may include screen images and text; provider processing and retention apply.",
            self.spec, self.endpoint
        )
    }

    /// Apply only after approval of this same immutable selection. Does not
    /// start a process, choose an interpreter, or grant capture permission.
    pub fn apply_environment(&self, command: &mut Command) {
        command.env_clear();
        for name in RUNTIME_ENV {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command.env(&self.credential_env, &self.credential);
    }
}

/// A different approved purpose and endpoint from the screen provider.
#[cfg(windows)]
pub struct PreparedRealtime {
    model: String,
    credential: PreparedProvider,
}

#[cfg(windows)]
impl PreparedRealtime {
    pub fn from_windows_vault(model: &str) -> Result<Self, String> {
        if !valid_model(model) || !model.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
            return Err("invalid realtime model identifier".into());
        }
        Ok(Self {
            model: model.to_owned(),
            credential: PreparedProvider::from_windows_vault(&format!("openai:{model}"))?,
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn disclosure(&self) -> String {
        format!(
            "Model: {}. Destination: wss://api.openai.com/v1/realtime. Microphone audio goes to OpenAI; charges and retention apply. Playback may be audible nearby. No screen, tools or computer actions. Up to 15 seconds of input in a 60-second session.",
            self.model
        )
    }

    pub(crate) fn apply_environment(&self, command: &mut Command) {
        self.credential.apply_environment(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(spec: &str, key: &str) -> Result<PreparedProvider, String> {
        let (endpoint, name) = route(spec)?;
        PreparedProvider::new(spec, endpoint, name, key.into())
    }

    #[test]
    fn only_bundled_routes_and_well_formed_models() {
        assert_eq!(
            route("openai:gpt-test").unwrap().0,
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            route("openrouter:vendor/model:free").unwrap().0,
            "https://openrouter.ai/api/v1/chat/completions"
        );
        for spec in [
            "fake:demo",
            "openai-compatible:model",
            "chatgpt:",
            "openai:",
            "openai:../model",
            "openai:model\n",
            "openrouter:vendor//model",
            "openai:https://other.test",
            "openai:model?x",
        ] {
            assert!(route(spec).is_err(), "{spec:?}");
        }
    }

    #[test]
    fn selection_does_not_disclose_credentials_or_forward_other_settings() {
        let p = prepared("openai:gpt-test", "test-only-credential").unwrap();
        assert!(!p.disclosure().contains("test-only-credential"));
        let mut command = Command::new("python");
        command.env("UNAPPROVED_SETTING", "not forwarded");
        p.apply_environment(&mut command);
        let envs: Vec<_> = command.get_envs().collect();
        assert!(
            envs.iter()
                .all(|(name, _)| { *name == "OPENAI_API_KEY" || RUNTIME_ENV.iter().any(|allowed| *name == *allowed) })
        );
        assert!(
            envs.iter().any(|(name, value)| {
                *name == "OPENAI_API_KEY" && value.is_some_and(|v| v == "test-only-credential")
            })
        );
        assert_eq!(command.get_args().count(), 0);
        for key in ["", "contains whitespace", "line\n", "é"] {
            assert!(prepared("openai:gpt-test", key).is_err());
        }
    }
}
