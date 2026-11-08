use serde_json::{json, Value};
use talune_api::{ImageError, ImageService};
use talune_protocol::payloads::ImageGetParams;
use talune_protocol::{error_codes, ProtocolError};

pub async fn dispatch(service: &ImageService, params: &Value) -> Result<Value, ProtocolError> {
    let params: ImageGetParams = serde_json::from_value(params.clone())
        .map_err(|_| ProtocolError::new(error_codes::INVALID_REQUEST, "params inválido"))?;
    let result = service.get(&params).await.map_err(failure)?;
    serde_json::to_value(result)
        .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "imagem inválida"))
}

pub fn failure(error: ImageError) -> ProtocolError {
    let mut protocol = ProtocolError::new(error.code(), error.message());
    if error.retryable() {
        protocol = protocol.retryable();
    }
    if error == ImageError::TicketExpired {
        protocol.details = json!({ "reason": "ticket_expired" });
    }
    if let Some(seconds) = error.retry_after_seconds() {
        protocol.details = json!({ "retry_after_seconds": seconds });
    }
    protocol
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_ticket_is_a_typed_not_found_with_reason() {
        let protocol = failure(ImageError::TicketExpired);
        assert_eq!(protocol.code, error_codes::NOT_FOUND);
        assert!(!protocol.retryable);
        assert_eq!(protocol.details["reason"], "ticket_expired");
    }

    #[test]
    fn errors_map_to_protocol_codes_without_leaking_sources() {
        let cases = [
            (
                ImageError::InvalidRequest("size inválido"),
                error_codes::INVALID_REQUEST,
                false,
            ),
            (ImageError::NotFound, error_codes::NOT_FOUND, false),
            (
                ImageError::RateLimited(Some(5)),
                error_codes::RATE_LIMITED,
                true,
            ),
            (
                ImageError::Upstream("falha de rede na imagem"),
                error_codes::INTERNAL,
                true,
            ),
            (
                ImageError::Invalid("imagem acima do limite"),
                error_codes::INTERNAL,
                false,
            ),
        ];
        for (error, code, retryable) in cases {
            let protocol = failure(error);
            assert_eq!(protocol.code, code);
            assert_eq!(protocol.retryable, retryable);
            let text = serde_json::to_string(&protocol).unwrap();
            assert!(!text.contains("http") && !text.contains("token"));
        }
        let limited = failure(ImageError::RateLimited(Some(5)));
        assert_eq!(limited.details["retry_after_seconds"], 5);
    }
}
