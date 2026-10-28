# Changelog

Todas as mudanças relevantes deste repositório.

Formato: [Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/).
Versionamento: [SemVer](https://semver.org/lang/pt-BR/).

## [Unreleased]

### Changed

- Symphonia 0.5.5 para 0.6.1, com features mínimas (`flac`, `aac`, `isomp4`,
  `opt-simd`) e API de decode adaptada.
- Decode mantém PCM little-endian e store 16/32 com valid bits separados.

### Added

- Spec de [decoding](docs/specs/decoding.md).
- ADR 0006: Symphonia 0.6 no decode portátil.
- Benchmark `decode_bench` e teste com fixture FLAC versionada.

### Fixed

- FLAC 16/44.1 e 24/96 preservam o hash PCM após a migração.
- AAC-LC preserva duração; diferença máxima de 1 LSB.

## [0.1.0] - 2026-10-27

### Added

- Núcleo portátil, CLI, biblioteca SQLite, playback e contrato inicial.
