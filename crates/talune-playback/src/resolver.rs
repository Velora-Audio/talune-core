use crate::{decode_cached, prepare, prepare_legacy};
use anyhow::anyhow;
use talune_api::V1Client;
use talune_player::{LoadFuture, RadioFuture, Resolver};

const RADIO_LIMIT: u32 = 20;

pub struct TidalResolver {
    client: V1Client,
    legacy: bool,
}

impl TidalResolver {
    pub fn new(client: V1Client, legacy: bool) -> Self {
        Self { client, legacy }
    }
}

impl Resolver for TidalResolver {
    fn load(&self, track_id: i64, quality: &str) -> LoadFuture {
        let client = self.client.clone();
        let quality = quality.to_string();
        let legacy = self.legacy;
        Box::pin(async move {
            let path = if legacy {
                prepare_legacy(&client, track_id, &quality).await?
            } else {
                prepare(&client, track_id, &quality).await?
            };
            tokio::task::spawn_blocking(move || decode_cached(&path))
                .await
                .map_err(|error| anyhow!("decode: {error}"))?
        })
    }

    fn radio(&self, seed: i64) -> RadioFuture {
        let client = self.client.clone();
        Box::pin(async move { client.track_radio(seed, RADIO_LIMIT).await })
    }
}
