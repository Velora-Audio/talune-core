use serde_json::Value;
use talune_api::{size_for_quality, VideoService};
use talune_protocol::payloads::VideoGetParams;
use talune_protocol::{error_codes, ProtocolError};

use crate::images::failure;

pub async fn dispatch(
    service: &VideoService,
    quality: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    let params: VideoGetParams = serde_json::from_value(params.clone())
        .map_err(|_| ProtocolError::new(error_codes::INVALID_REQUEST, "params inválido"))?;
    let result = service
        .get(&params, size_for_quality(quality))
        .await
        .map_err(failure)?;
    serde_json::to_value(result)
        .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "vídeo inválido"))
}
