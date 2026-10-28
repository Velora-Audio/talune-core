use crate::audio::Decoded;
use std::future::Future;
use std::pin::Pin;

pub type LoadFuture = Pin<Box<dyn Future<Output = anyhow::Result<Decoded>> + Send>>;
pub type RadioFuture = Pin<Box<dyn Future<Output = anyhow::Result<Vec<i64>>> + Send>>;

pub trait Resolver: Send + Sync + 'static {
    fn load(&self, track_id: i64, quality: &str) -> LoadFuture;

    fn radio(&self, seed: i64) -> RadioFuture {
        let _ = seed;
        Box::pin(async { Ok(Vec::new()) })
    }
}
