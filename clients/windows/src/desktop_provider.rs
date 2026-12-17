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
    private_mcp: bool,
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
    if vendor == "gemini" {
        let model = model.strip_prefix("models/").unwrap_or(model);
        if !valid_model(model) || !model.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
            return Err("invalid Gemini model identifier".into());
        }
        return Ok((endpoint.replace("{model}", model), key.into()));
    }
    Ok((endpoint.into(), key.into()))
}

/// Validate the bundled HTTP route without reading credentials.
pub fn validate_desktop_route(spec: &str) -> Result<(), String> {
    route(spec).map(|_| ())
}

/// The initial Windows Live route is deliberately distinct from the HTTP
/// provider catalog. Only a bare model identifier is allowed in the query.
pub fn live_endpoint(spec: &str) -> Result<String, String> {
    let (vendor, model) = spec.split_once(':').ok_or("use openai-realtime:model")?;
    if vendor != "openai-realtime"
        || !valid_model(model)
        || !model.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err("unsupported Live provider or invalid model".into());
    }
    Ok(format!("wss://api.openai.com/v1/realtime?model={model}"))
}

impl PreparedProvider {
    /// Only the OpenAI credential, no environment fallback and no proxy
    /// or endpoint override. This selection does not launch a session.
    #[cfg(windows)]
    pub fn from_live_windows_vault(spec: &str) -> Result<Self, String> {
        let endpoint = live_endpoint(spec)?;
        let credential = crate::credential_store::read("openai")?;
        Self::new(spec, endpoint, "OPENAI_API_KEY".into(), credential)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn test_live_selection() -> Self {
        let spec = "openai-realtime:test-model";
        Self::new(
            spec,
            live_endpoint(spec).unwrap(),
            "OPENAI_API_KEY".into(),
            "test-only-key".into(),
        )
        .unwrap()
    }

    pub fn live_disclosure(&self) -> Result<String, String> {
        if live_endpoint(&self.spec)? != self.endpoint {
            return Err("selection is not an approved Live route".into());
        }
        Ok(format!(
            "Model: {}. Destination: {}. Microphone audio and transcription are processed by OpenAI; charges and provider retention may apply. Screen sharing requires separate approval. Computer actions are disabled in Live.",
            self.spec, self.endpoint
        ))
    }

    /// Snapshot only the approved vendor's environment credential. This is a
    /// developer-stage mechanism, not a production credential store.
    pub fn from_environment(spec: &str) -> Result<Self, String> {
        let (endpoint, credential_env) = route(spec)?;
        let credential = if credential_env.is_empty() {
            OsString::new()
        } else {
            std::env::var_os(&credential_env).ok_or("selected provider credential is missing")?
        };
        Self::new(spec, endpoint, credential_env, credential)
    }

    /// Read only this vendor's named Windows Generic Credential. No fallback
    /// to the environment when the stored credential is absent or invalid.
    #[cfg(windows)]
    pub fn from_windows_vault(spec: &str) -> Result<Self, String> {
        let (endpoint, credential_env) = route(spec)?;
        let vendor = spec.split_once(':').ok_or("use vendor:model")?.0;
        let credential = if credential_env.is_empty() {
            OsString::new()
        } else {
            crate::credential_store::read(vendor)?
        };
        Self::new(spec, endpoint, credential_env, credential)
    }

    fn new(spec: &str, endpoint: String, credential_env: String, credential: OsString) -> Result<Self, String> {
        if credential_env.is_empty() {
            if !credential.is_empty() {
                return Err("local provider must not receive a cloud credential".into());
            }
        } else if !credential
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
            private_mcp: false,
        })
    }

    #[cfg(all(test, windows))]
    pub(crate) fn test_selection() -> Self {
        let spec = "openai:test-model";
        let (endpoint, name) = route(spec).unwrap();
        Self::new(spec, endpoint, name, "test-only-credential".into()).unwrap()
    }

    /// Call only after the separate private MCP sharing disclosure.
    pub fn approve_private_mcp(mut self) -> Self {
        self.private_mcp = true;
        self
    }

    #[cfg(windows)]
    pub(crate) fn private_mcp(&self) -> bool {
        self.private_mcp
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
        if self.credential_env.is_empty() {
            return format!(
                "Model: {}. Destination: {}. SaiVa AI sends no cloud key. Use a trusted locally installed vision model; the local server controls any forwarding.",
                self.spec, self.endpoint
            );
        }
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
        if !self.credential_env.is_empty() {
            command.env(&self.credential_env, &self.credential);
        }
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
    fn additional_model_routes_are_exact_and_local_has_no_key() {
        assert_eq!(
            route("anthropic:claude-test").unwrap().0,
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            route("gemini:models/gemini-test").unwrap().0,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-test:streamGenerateContent?alt=sse"
        );
        for spec in ["gemini:a/b", "gemini:a:b", "gemini:models/../x", "gemini:models/"] {
            assert!(route(spec).is_err());
        }
        let local = prepared("ollama:vision-test", "").unwrap();
        assert_eq!(local.endpoint(), "http://127.0.0.1:11434/v1/chat/completions");
        assert!(prepared("ollama:vision-test", "test-only-key").is_err());
        let mut command = Command::new("python");
        local.apply_environment(&mut command);
        assert!(
            command
                .get_envs()
                .all(|(name, _)| RUNTIME_ENV.iter().any(|allowed| name == *allowed))
        );
    }

    #[test]
    fn live_selection_is_fixed_and_separate_from_http_routes() {
        let spec = "openai-realtime:test-model";
        let endpoint = live_endpoint(spec).unwrap();
        assert_eq!(endpoint, "wss://api.openai.com/v1/realtime?model=test-model");
        for invalid in [
            "openai:test-model",
            "gemini-live:test-model",
            "openai-realtime:",
            "openai-realtime:../model",
            "openai-realtime:a/b",
            "openai-realtime:a?x",
            "openai-realtime:a%26x",
            "openai-realtime:a:b",
            "openai-realtime:a..b",
            "openai-realtime:a\n",
        ] {
            assert!(live_endpoint(invalid).is_err());
        }
        let p = PreparedProvider::new(spec, endpoint, "OPENAI_API_KEY".into(), "test-only-key".into()).unwrap();
        let disclosure = p.live_disclosure().unwrap();
        assert!(disclosure.contains("Microphone audio"));
        assert!(!disclosure.contains("test-only-key"));
        assert!(
            prepared("openai:test-model", "test-only-key")
                .unwrap()
                .live_disclosure()
                .is_err()
        );
        let mut command = Command::new("python");
        p.apply_environment(&mut command);
        assert!(
            command
                .get_envs()
                .all(|(name, _)| { name == "OPENAI_API_KEY" || RUNTIME_ENV.iter().any(|allowed| name == *allowed) })
        );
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
