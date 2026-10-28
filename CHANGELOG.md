# Changelog

Todas as mudanças relevantes deste repositório.

Formato: [Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/).
Versionamento: [SemVer](https://semver.org/lang/pt-BR/).

## [Unreleased]

### Changed

- Symphonia 0.5.5 para 0.6.1, com features mínimas (`flac`, `aac`, `isomp4`,
  `opt-simd`) e API de decode adaptada.
- Decode mantém PCM little-endian e store 16/32 com valid bits separados.
- Engine Windows, WASAPI, controller e daemon movidos para
  `talune-windows/engine` como `talune-windows-engine` e `taluned-win`.
- CoreAudio movido para `talune-apple/native`.
- CLI de playback envia comandos para `taluned-win`; o player interativo saiu
  do core.

### Removed

- `crates/taluned`, `talune-playback/src/player.rs`, `win.rs` e `mac.rs`.

### Added

- Spec de [decoding](docs/specs/decoding.md).
- ADR 0006: Symphonia 0.6 no decode portátil.
- Benchmark `decode_bench` e teste com fixture FLAC versionada.

### Fixed

- FLAC 16/44.1 e 24/96 preservam o hash PCM após a migração.
- AAC-LC preserva duração; diferença máxima de 1 LSB.
- `PREVIEW` de 30 s é recusado antes do cache.
- Qualidade devolvida pela API é usada na chave de cache.
- DASH compara MIME exato e desfaz escape XML.
- Cache e tokens não removem o destino antes do rename.
- OAuth resolve host, aplica timeout no callback e valida `state` antes do 200.
- `QueueState` não guarda mais nome de device.
- `OLD_AES` exige opt-in (`prepare_legacy`/`TALUNE_LEGACY=1`).
- `prepare` consulta o cache antes de `playbackinfo`; faixa em cache não
  chama a API.
- Faixa criptografada sem modo legado é recusada antes do download.
- Redirect OAuth aceita `[::1]`; `localhost` faz bind em `127.0.0.1` sem DNS.

## [0.1.0] - 2026-10-27

### Added

- Núcleo portátil, CLI, biblioteca SQLite, playback e contrato inicial.
