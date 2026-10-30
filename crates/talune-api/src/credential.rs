use crate::config::Config;
use anyhow::{anyhow, Result};
use serde::Deserialize;
use std::env;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Pkce,
    Device,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub id: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub flow: Flow,
    pub ceiling: Option<String>,
}

impl Credential {
    pub fn from_config(config: &Config) -> Self {
        Self {
            id: "env".to_string(),
            client_id: config.client_id.clone(),
            client_secret: config.client_secret.clone(),
            flow: Flow::Pkce,
            ceiling: None,
        }
    }

    pub fn is_public(&self) -> bool {
        self.client_secret.is_none()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Candidates {
    entries: Vec<Credential>,
}

const ENV_CANDIDATES: &str = "TALUNE_CREDENTIALS";

#[derive(Debug, Deserialize)]
struct RawCandidate {
    id: String,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    flow: Option<String>,
    #[serde(default)]
    ceiling: Option<String>,
}

impl Candidates {
    pub fn resolve(config: &Config) -> Result<Self> {
        let from_env = Self::from_env_json()?;
        if !from_env.entries.is_empty() {
            return Ok(from_env);
        }
        Ok(Self {
            entries: vec![Credential::from_config(config)],
        })
    }

    fn from_env_json() -> Result<Self> {
        let raw = match env::var(ENV_CANDIDATES) {
            Ok(value) if !value.trim().is_empty() => value,
            _ => return Ok(Self::default()),
        };
        let parsed: Vec<RawCandidate> = serde_json::from_str(&raw)
            .map_err(|error| anyhow!("{ENV_CANDIDATES} inválido: {error}"))?;
        let entries = parsed
            .into_iter()
            .filter(|item| !item.client_id.trim().is_empty())
            .map(|item| Credential {
                id: if item.id.is_empty() {
                    "candidate".to_string()
                } else {
                    item.id
                },
                client_id: item.client_id,
                client_secret: item.client_secret.filter(|value| !value.is_empty()),
                flow: parse_flow(item.flow.as_deref()),
                ceiling: item.ceiling,
            })
            .collect();
        Ok(Self { entries })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn first(&self) -> Option<&Credential> {
        self.entries.first()
    }

    pub fn get(&self, index: usize) -> Option<&Credential> {
        self.entries.get(index)
    }

    pub fn rotated(&self, failed: usize) -> Option<&Credential> {
        self.entries.get(failed + 1)
    }

    pub fn config_for(&self, credential: &Credential, base: &Config) -> Config {
        Config {
            client_id: credential.client_id.clone(),
            client_secret: credential.client_secret.clone(),
            redirect_uri: base.redirect_uri.clone(),
            scopes: base.scopes.clone(),
            country: base.country.clone(),
            client_unique_key: base.client_unique_key.clone(),
        }
    }
}

fn parse_flow(value: Option<&str>) -> Flow {
    match value.unwrap_or("pkce").trim().to_ascii_lowercase().as_str() {
        "device" => Flow::Device,
        "session" => Flow::Session,
        _ => Flow::Pkce,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(secret: Option<&str>) -> Config {
        Config {
            client_id: "client".into(),
            client_secret: secret.map(str::to_string),
            redirect_uri: "http://127.0.0.1:8788/callback".into(),
            scopes: "playback".into(),
            country: "BR".into(),
            client_unique_key: None,
        }
    }

    #[test]
    fn public_client_has_no_secret() {
        let credential = Credential::from_config(&config(None));
        assert!(credential.is_public());
        assert_eq!(credential.flow, Flow::Pkce);
    }

    #[test]
    fn confidential_client_keeps_secret() {
        let credential = Credential::from_config(&config(Some("secret")));
        assert!(!credential.is_public());
    }

    #[test]
    fn falls_back_to_single_env_candidate() {
        let candidates = Candidates {
            entries: vec![Credential::from_config(&config(None))],
        };
        assert_eq!(candidates.len(), 1);
        assert!(candidates.rotated(0).is_none());
    }

    #[test]
    fn rotation_walks_the_list() {
        let candidates = Candidates {
            entries: vec![
                Credential::from_config(&config(None)),
                Credential {
                    id: "second".into(),
                    client_id: "other".into(),
                    client_secret: None,
                    flow: Flow::Pkce,
                    ceiling: None,
                },
            ],
        };
        assert_eq!(
            candidates.rotated(0).map(|item| item.id.as_str()),
            Some("second")
        );
        assert!(candidates.rotated(1).is_none());
    }

    #[test]
    fn overrides_client_fields_only() {
        let base = config(None);
        let credential = Credential {
            id: "x".into(),
            client_id: "other".into(),
            client_secret: Some("s".into()),
            flow: Flow::Pkce,
            ceiling: None,
        };
        let resolved = Candidates::default().config_for(&credential, &base);
        assert_eq!(resolved.client_id, "other");
        assert_eq!(resolved.country, base.country);
        assert_eq!(resolved.redirect_uri, base.redirect_uri);
    }
}
