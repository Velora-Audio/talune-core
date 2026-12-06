//! Play-report do TIDAL: o coletor `ec.tidal.com` fala SQS
//! `SendMessageBatch` como form POST (até 10 eventos por lote). O token
//! vai DENTRO de cada evento (atributo `Headers` do form), montado pela
//! closure `build` na hora do envio; um 401 de token vencido renova uma
//! vez e remonta o form. Portado do crate `tidal` do TIDALGPUI
//! (`events.rs`, sem o `PlayReporter` da UI, que é do app).

use crate::v1::{WritePayload, WriteTarget};
use anyhow::Result;
use reqwest::Method;

const EVENT_BATCH_PATH: &str = "api/event-batch";
const EVENT_BASE: &str = "https://ec.tidal.com";

/// O que o coletor respondeu: qualquer status vira resposta para o
/// chamador julgar (o corpo é XML SQS); só erro de rede é erro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventReply {
    pub status: u16,
    pub body: String,
}

/// O 401 é de token (venceu ou não vale) e não de disponibilidade.
fn token_rejected(body: &str) -> bool {
    #[derive(Default, serde::Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Rejection {
        sub_status: Option<u32>,
        user_message: Option<String>,
    }
    let rejection: Rejection = serde_json::from_str(body).unwrap_or_default();
    matches!(
        rejection.sub_status,
        Some(11001 | 11002 | 11003 | 11004 | 11005 | 1001)
    ) || rejection
        .user_message
        .as_deref()
        .is_some_and(|message| message.starts_with("The token has expired"))
}

impl crate::v1::V1Client {
    /// Posta um lote de eventos no coletor. `build` recebe o access token
    /// atual e devolve os campos do form — é ela que coloca o token no
    /// atributo `Headers` de cada entrada. O `user_id`/`client_id` da
    /// sessão ficam para a closure montar os eventos.
    pub async fn post_event_batch(
        &self,
        build: impl Fn(&str) -> Vec<(String, String)> + Send,
    ) -> Result<EventReply> {
        let url = format!("{EVENT_BASE}/{EVENT_BATCH_PATH}");
        let mut refreshed = false;
        loop {
            // O form só existe dentro deste laço: o token nunca sai dele.
            let token = self.token_snapshot();
            let form = build(&token);
            let reply = self
                .write_request(
                    WriteTarget::OpenApi,
                    Method::POST,
                    &url,
                    &[],
                    &[],
                    Some(WritePayload::Form(form)),
                )
                .await?;
            if reply.status == 401 && !refreshed && token_rejected(&reply.raw) {
                refreshed = true;
                if self.refresh_from_source().await {
                    continue;
                }
            }
            return Ok(EventReply {
                status: reply.status,
                body: reply.raw,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_rejected_reconhece_expirado() {
        assert!(token_rejected(
            r#"{"status":401,"subStatus":11002,"userMessage":"The token has expired. (Expired on time)"}"#
        ));
        assert!(!token_rejected(r#"{"status":401,"subStatus":4005}"#));
    }
}
