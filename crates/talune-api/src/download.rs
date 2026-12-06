//! Download por Range do TIDAL (faixas para offline), portado do crate
//! `tidal` do TIDALGPUI (`download.rs`): lê em pedaços com `Range`,
//! retomando do que já chegou. O armazenamento permanente (cache/jobs)
//! fica em talune-playback/talune-library; aqui é o transporte.

use crate::v1::WriteTarget;
use anyhow::{anyhow, Result};

/// Um pedaço baixado: os bytes e se o arquivo acabou (206 parcial ou 200).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeChunk {
    pub bytes: Vec<u8>,
    pub done: bool,
}

impl crate::v1::V1Client {
    /// GET com `Range: bytes=<start>-<end>` numa URL (absoluta ou relativa
    /// ao v1). 206 = parcial, 200 = corpo inteiro (fim).
    pub async fn download_range(
        &self,
        url: &str,
        start: u64,
        end: Option<u64>,
    ) -> Result<RangeChunk> {
        let range = match end {
            Some(end) => format!("bytes={start}-{end}"),
            None => format!("bytes={start}-"),
        };
        let (status, bytes, _etag) = self.get_bytes(WriteTarget::V1, url, Some(&range)).await?;
        match status {
            206 => Ok(RangeChunk { bytes, done: false }),
            200 => Ok(RangeChunk { bytes, done: true }),
            416 => Ok(RangeChunk {
                bytes: Vec::new(),
                done: true,
            }),
            _ => Err(anyhow!("{status} em download")),
        }
    }

    /// Baixa a URL inteira em pedaços de `chunk` bytes, chamando
    /// `progress(bytes_baixados)` a cada pedaço. Para no primeiro pedaço
    /// curto ou quando o servidor responde 200/416.
    pub async fn download_full(
        &self,
        url: &str,
        chunk: u64,
        mut progress: impl FnMut(u64),
    ) -> Result<Vec<u8>> {
        if chunk == 0 {
            return Err(anyhow!("chunk de download inválido"));
        }
        let mut out = Vec::new();
        loop {
            let start = out.len() as u64;
            let part = self
                .download_range(url, start, Some(start + chunk - 1))
                .await?;
            let got = part.bytes.len() as u64;
            out.extend_from_slice(&part.bytes);
            progress(out.len() as u64);
            if part.done || got < chunk {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn range_chunk_done_flags() {
        // Só a forma do tipo; o transporte é coberto pelos testes de
        // integração do v1 (get_bytes) e pelo test_server do TIDALGPUI.
        let chunk = super::RangeChunk {
            bytes: vec![1, 2],
            done: true,
        };
        assert!(chunk.done);
        assert_eq!(chunk.bytes.len(), 2);
    }
}
