use anyhow::Result;
use std::env;

pub const DEFAULT_REDIRECT_URI: &str = "https://tidal.com/android/login/auth";
pub const DEFAULT_COUNTRY: &str = "BR";
pub const DEFAULT_CLIENT_ID: &str = "6BDSRdpK9hqEBTgU";
pub const DEFAULT_SCOPES: &str = "r_usr w_usr";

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
