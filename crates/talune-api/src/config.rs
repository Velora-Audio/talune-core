use anyhow::Result;
use std::env;

pub const DEFAULT_REDIRECT_URI: &str = "https://tidal.com/android/login/auth";
pub const DEFAULT_COUNTRY: &str = "BR";
pub const DEFAULT_CLIENT_ID: &str = "6BDSRdpK9hqEBTgU";
pub const DEFAULT_SCOPES: &str = "r_usr w_usr w_sub";

// Ids publicos dos clientes abertos do TIDAL, em base64 duplo como no
// python-tidal e no crate tidal do TidalGPUI. Nunca logar nem imprimir.
const BUILTIN_DEVICE_ID: [&str; 2] = ["WmxneVNuaGtiVzUw", "V2xkTE1HbDRWQT09"];
const BUILTIN_DEVICE_SECRET: [&str; 2] = [
    "TVU1dU9VRm1SRUZxZUhKblNrWktZa3RPVjB4bFFY",
    "bExSMVpIYlVsT2RWaFFVRXhJVmxoQmRuaEJaejA9",
];

fn builtin_decode(parts: [&str; 2]) -> String {
    use base64::Engine;
    let mut inner = Vec::new();
    for part in parts {
        inner.extend(
            base64::engine::general_purpose::STANDARD
                .decode(part)
                .unwrap_or_default(),
        );
    }
    base64::engine::general_purpose::STANDARD
        .decode(inner)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

/// Cliente do fluxo device code embutido (id + secret).
pub fn builtin_device_client() -> (String, String) {
    (
        builtin_decode(BUILTIN_DEVICE_ID),
        builtin_decode(BUILTIN_DEVICE_SECRET),
    )
}

#[derive(Clone, Debug)]
pub struct Config {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub scopes: String,
    pub country: String,
    pub client_unique_key: Option<String>,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let client_id =
            env::var("TIDAL_CLIENT_ID").unwrap_or_else(|_| DEFAULT_CLIENT_ID.to_string());
        let client_secret = env::var("TIDAL_CLIENT_SECRET")
            .ok()
            .filter(|value| !value.is_empty());
        let redirect_uri =
            env::var("TIDAL_REDIRECT_URI").unwrap_or_else(|_| DEFAULT_REDIRECT_URI.to_string());
        let scopes = env::var("TIDAL_SCOPES").unwrap_or_else(|_| DEFAULT_SCOPES.to_string());
        let country = env::var("TIDAL_COUNTRY").unwrap_or_else(|_| DEFAULT_COUNTRY.to_string());
        let client_unique_key = env::var("TIDAL_CLIENT_UNIQUE_KEY")
            .ok()
            .filter(|value| !value.is_empty());

        Ok(Self {
            client_id,
            client_secret,
            redirect_uri,
            scopes,
            country,
            client_unique_key,
        })
    }

    /// Cliente efetivo do fluxo device: override por env, config customizada
    /// (testes/credenciais proprias) ou o cliente device embutido. O cliente
    /// PKCE (`client_id`) NAO serve para o grant de device.
    pub fn device_client(&self) -> (String, Option<String>) {
        if let Ok(id) = env::var("TIDAL_DEVICE_CLIENT_ID") {
            if !id.trim().is_empty() {
                return (
                    id,
                    env::var("TIDAL_DEVICE_CLIENT_SECRET")
                        .ok()
                        .filter(|value| !value.is_empty()),
                );
            }
        }
        if self.client_id != DEFAULT_CLIENT_ID || self.client_secret.is_some() {
            return (self.client_id.clone(), self.client_secret.clone());
        }
        let (id, secret) = builtin_device_client();
        (id, Some(secret))
    }

    pub fn is_public_client(&self) -> bool {
        self.client_secret.is_none()
    }

    pub fn masked_secret(&self) -> String {
        let Some(secret) = self.client_secret.as_deref() else {
            return "public".to_string();
        };
        let chars: Vec<char> = secret.chars().collect();
        if chars.len() <= 6 {
            return "***".to_string();
        }
        format!(
            "{}...{}",
            chars[..3].iter().collect::<String>(),
            chars[chars.len() - 3..].iter().collect::<String>()
        )
    }
}
