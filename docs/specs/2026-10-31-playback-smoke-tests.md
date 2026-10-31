# Smoke tests de playback — 2026-10-31

Teste manual de playback ponta a ponta em macOS, com o exemplo
`talune-apple/native/examples/tidal_track.rs`, sessão do desktop, streaming
DASH em claro e saída CoreAudio shared. Nenhum token, URL assinada ou URL de
segmento foi registrado.

## 1. Faixas

| Faixa | Manifesto observado | Resultado |
| --- | --- | --- |
| `387665420` | DASH FLAC, 44.1 kHz, 16 bits, 54 segmentos, `licenseUrl` vazio | tocou 10,6 s em shared |
| `504953581` | DASH FLAC, 44.1 kHz, 16 bits, 54 segmentos, `licenseUrl` vazio | tocou 10,6 s em shared |

Nos dois casos:

- O MPD foi aceito sem `ContentProtection`.
- `licenseUrl` estava vazio e não houve `drmData`.
- O manifesto era DASH FLAC em claro; não houve BTS cifrado nem `OLD_AES`.
- O formato negociado e o formato decodificado foram 44.1 kHz/16 bits.
- A saída abriu em `shared`; não houve `output.fallback` para o modo
  exclusivo.
- A reprodução foi interrompida por limite de tempo, não por erro.

## 2. Limitações

- Saída `shared`, sem hog mode e sem DAC USB.
- Sem prova de bit-perfect; o critério exige saída exclusiva em DAC real.
- Sem validação de WASAPI; o smoke é macOS/CoreAudio.
- Sem medição de gapless, seek, troca de formato ou remoção de device.
- Sem validação de 24 bits, 96 kHz ou 192 kHz neste smoke.
- Não é teste de conformidade automatizado; é evidência manual de playback.

## 3. Reprodução

No crate `talune-apple/native`, com uma sessão válida no cofre do sistema:

```sh
cargo run --example tidal_track -- <track_id>
```

O exemplo lê `TALUNE_TEST_SECONDS` para limitar a duração e
`TALUNE_TEST_EXCLUSIVE=1` para pedir exclusivo; este smoke usou o default
shared.

## 4. Referências

- [ADR 0012 — política de playback e DRM](../adr/0012-community-playback-drm-policy.md)
- [Status do core](../status.md)
- [Auditoria Apple 2026-10-31](../../../talune-apple/docs/specs/2026-10-31-apple-audit.md)
