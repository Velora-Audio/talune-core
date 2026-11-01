use crate::audio::Decoded;
use std::future::Future;
use std::pin::Pin;

pub type LoadFuture = Pin<Box<dyn Future<Output = anyhow::Result<Decoded>> + Send>>;
pub type OpenFuture =
    Pin<Box<dyn Future<Output = anyhow::Result<Box<dyn crate::source::Source>>> + Send>>;
pub type RadioFuture = Pin<Box<dyn Future<Output = anyhow::Result<Vec<i64>>> + Send>>;

pub trait Resolver: Send + Sync + 'static {
    fn load(&self, track_id: i64, quality: &str) -> LoadFuture;

    fn open(&self, track_id: i64, quality: &str) -> OpenFuture {
        let future = self.load(track_id, quality);
        Box::pin(async move {
            let decoded = future.await?;
            Ok(
                Box::new(crate::source::DecodedSource::new(std::sync::Arc::new(
                    decoded,
                ))) as Box<dyn crate::source::Source>,
            )
        })
    }

    fn open_buffered(&self, track_id: i64, quality: &str) -> OpenFuture {
        self.open(track_id, quality)
    }

    fn radio(&self, seed: i64) -> RadioFuture {
        let _ = seed;
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Pull;

    struct FakeResolver;

    impl Resolver for FakeResolver {
        fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
            Box::pin(async {
                Ok(Decoded {
                    sample_rate: 44_100,
                    channels: 2,
                    bits: 16,
                    valid_bits: 16,
                    pcm: vec![0; 40],
                })
            })
        }
    }

    #[tokio::test]
    async fn resolver_open_default_wraps_load() {
        let resolver = FakeResolver;
        let mut source = resolver.open(1, "LOSSLESS").await.expect("open");
        assert_eq!(source.format().sample_rate, 44_100);
        assert!(matches!(source.pull(&mut [0u8; 8], 2), Pull::Frames(2)));
    }
}
