//! Conta do TIDAL: sessão (`v1/sessions`), usuário logado e assinatura,
//! portados do crate `tidal` do TIDALGPUI (`account.rs` + `dto/account.rs`).

use crate::v1::{WriteTarget, WriteTarget as Base};
use anyhow::{anyhow, Result};
use reqwest::Method;
use serde::Deserialize;

/// Quem está logado, segundo o `v1/sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub user_id: u64,
    pub country_code: String,
}

/// O usuário logado: nome, foto e país da conta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountUser {
    pub id: u64,
    pub name: String,
    pub email: Option<String>,
    pub picture: Option<String>,
    pub country_code: String,
}

/// A assinatura do usuário logado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub kind: String,
    pub status: String,
    pub valid_until: Option<String>,
    pub highest_quality: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SessionDto {
    user_id: u64,
    country_code: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct UserDto {
    id: u64,
    username: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    country_code: Option<String>,
    picture: Option<String>,
}

fn text(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

impl UserDto {
    /// Nome para mostrar: primeiro + último, senão username, senão o
    /// e-mail antes do `@`.
    fn display_name(&self) -> String {
        let first = text(&self.first_name);
        let last = text(&self.last_name);
        let named = match (first, last) {
            (Some(first), Some(last)) => Some(format!("{first} {last}")),
            (Some(one), None) | (None, Some(one)) => Some(one.to_string()),
            (None, None) => None,
        };
        named
            .or_else(|| text(&self.username).map(str::to_string))
            .or_else(|| {
                text(&self.email)
                    .and_then(|email| email.split('@').next())
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SubscriptionDto {
    status: Option<String>,
    valid_until: Option<String>,
    subscription: Option<PlanDto>,
    highest_sound_quality: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PlanDto {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(serde::Deserialize)]
struct ProfilePictureDto {
    picture: Option<ProfilePictureUrl>,
}

#[derive(serde::Deserialize)]
struct ProfilePictureUrl {
    url: Option<String>,
}

fn profile_picture_uuid(profile: &ProfilePictureDto) -> Option<String> {
    profile
        .picture
        .as_ref()
        .and_then(|p| p.url.as_deref())
        .filter(|url| !url.starts_with("http"))
        .map(str::to_string)
}

impl crate::v1::V1Client {
    async fn get_typed<T: serde::de::DeserializeOwned>(
        &self,
        target: Base,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T> {
        let reply = self
            .write_request(target, Method::GET, path, query, &[], None)
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(anyhow!("{} em {path}", reply.status));
        }
        serde_json::from_value(reply.body).map_err(|error| anyhow!("parse {path}: {error}"))
    }

    /// A sessão do token: usuário e país da loja.
    pub async fn account_session(&self) -> Result<SessionInfo> {
        let dto: SessionDto = self.get_typed(WriteTarget::V1, "sessions", &[]).await?;
        Ok(SessionInfo {
            user_id: dto.user_id,
            country_code: text(&dto.country_code).unwrap_or_default().to_string(),
        })
    }

    /// O usuário logado (id vem do token/sessão).
    pub async fn account_me(&self) -> Result<AccountUser> {
        let user = self
            .session_user_id()
            .ok_or_else(|| anyhow!("sessão necessária"))?;
        let dto: UserDto = self
            .get_typed(WriteTarget::V1, &format!("users/{user}"), &[])
            .await?;
        let session_country = self
            .account_session()
            .await
            .map(|session| session.country_code)
            .unwrap_or_default();
        let mut picture = text(&dto.picture).map(str::to_string);
        if picture.is_none() {
            if let Ok(profile) = self
                .get_typed::<ProfilePictureDto>(WriteTarget::V2, &format!("profiles/{user}"), &[])
                .await
            {
                picture = profile_picture_uuid(&profile);
            }
        }
        Ok(AccountUser {
            id: dto.id,
            name: dto.display_name(),
            email: text(&dto.email).map(str::to_string),
            picture,
            country_code: text(&dto.country_code)
                .map(str::to_string)
                .unwrap_or(session_country),
        })
    }

    /// A assinatura do usuário logado.
    pub async fn account_subscription(&self) -> Result<Subscription> {
        let user = self
            .session_user_id()
            .ok_or_else(|| anyhow!("sessão necessária"))?;
        let dto: SubscriptionDto = self
            .get_typed(WriteTarget::V1, &format!("users/{user}/subscription"), &[])
            .await?;
        Ok(Subscription {
            kind: dto
                .subscription
                .as_ref()
                .and_then(|plan| text(&plan.kind))
                .unwrap_or_default()
                .to_string(),
            status: text(&dto.status).unwrap_or_default().to_string(),
            valid_until: text(&dto.valid_until).map(str::to_string),
            highest_quality: text(&dto.highest_sound_quality).map(str::to_string),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_prefers_full_name() {
        let dto = UserDto {
            first_name: Some("Ada".into()),
            last_name: Some("Lovelace".into()),
            ..Default::default()
        };
        assert_eq!(dto.display_name(), "Ada Lovelace");
        let dto = UserDto {
            email: Some("ada@example.com".into()),
            ..Default::default()
        };
        assert_eq!(dto.display_name(), "ada");
    }

    #[test]
    fn profile_picture_uuid_aceita_uuid_e_recusa_url() {
        let dto: ProfilePictureDto =
            serde_json::from_str(r#"{"picture":{"url":"aa-bb-cc"}}"#).expect("dto");
        assert_eq!(profile_picture_uuid(&dto).as_deref(), Some("aa-bb-cc"));
        let dto: ProfilePictureDto =
            serde_json::from_str(r#"{"picture":{"url":"https://exemplo.invalid/x.jpg"}}"#)
                .expect("dto");
        assert_eq!(profile_picture_uuid(&dto), None);
    }
}
