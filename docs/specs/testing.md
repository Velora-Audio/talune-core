# Testing spec

Última atualização: 2026-10-25.

## 1. Estado atual

Testes existentes (rodam via `cargo test`):

| Teste | Arquivo | Cobre |
| --- | --- | --- |
| `decodes_bts_manifest` | `crates/talune-api/src/manifest_tests.rs` | BTS claro: parse, `encrypted() == false`, urls |
| `detects_encryption_key` | idem | BTS com `encryptionKey`: `encrypted() == true` |
| `rejects_license_url_and_drm_data` | idem | `licenseUrl`/`drmData` → `DrmUnavailable` |
| `encrypted_bts_is_refused_without_a_legacy_path` | idem | `keyId`/`OLD_AES`/`AES` → `Encrypted` |
| `playback_info_rejects_a_drm_license` | `crates/talune-api/src/v1.rs` | playbackinfo DRM recusa sem retry |
| `rejects_content_protection` | `crates/talune-playback/src/dash.rs` | MPD protegido → `DrmUnavailable` |
| `legacy_flag_is_refused` | `crates/talune-playback/src/resolver.rs` | `legacy=true` → `Encrypted` |
| `drm_refusal_does_not_walk_the_quality_ladder` | idem | DRM não tenta outro tier |
| `decodes_flac_fixture` | `crates/talune-playback/tests/decode.rs` | FLAC 16/44.1, hash PCM |

CI (`.github/workflows/ci.yml`): `cargo fmt --all --check`,
`cargo clippy --all-targets -- -D warnings`, `cargo test`,
`cargo build --release`, matriz ubuntu + windows + macos, mais
`cargo check --target aarch64-apple-darwin` (job `targets` em macos,
target instalado no job;
`x86_64-apple-darwin` omitido, fora dos alvos).

## 2. Unitários obrigatórios (cobrir)

- PKCE: challenge/verifier determinísticos.
- Parser de `playbackinfo` (campos ausentes).
- Parser BTS: vazio, múltiplas URLs, `keyId`, `encryptionType`.
- Máquina de estados do player (quando a trait existir).
- Fila: prefetch e reabertura por formato no engine; corte por `max_seconds`
  no `play`.
- Redaction: nenhum formatter imprime token/URL assinada.

## 3. Integração

- Mock server local para OAuth e v1.
- Fixtures em `protocol/fixtures/` (hoje vazias).
- Teste de contrato: request esperado vs fixture.
- Token expirado → refresh → retry.
- 401/6004 → erro claro.
- `licenseUrl` presente → recusa.
- `drmData` presente → recusa.
- BTS com `keyId`/`encryptionType != NONE` → recusa.
- MPD com `ContentProtection` → recusa.

## 4. Áudio Windows (manual, device real)

| Cenário | Esperado |
| --- | --- |
| Faixa 44.1/16 | saída 44.1/16, linha `BIT-PERFECT` |
| Faixa 96/24 | saída 96/24, reabre dispositivo |
| Fila mesmo formato | dispositivo não é reaberto entre faixas |
| Fila formato diferente | drain + reabertura |
| `--device` inválido | erro `dispositivo não encontrado: <nome>` |
| DAC removido no meio | erro/pausa, sem crash |
| Debug build | decode lento; **não** validar áudio em debug |

Loopback virtual (VB-Cable/Equalizer APO) para medir formato efetivo.

## 5. Matriz manual

| Cenário | Windows | PipeWire | macOS |
| --- | --- | --- | --- |
| Login | x | — | — |
| Busca | x | — | — |
| FLAC 44.1 | x | — | — |
| FLAC 96 | — | — | — |
| Fila/troca de faixa | x | — | — |
| DAC removido | — | — | — |
| DRM | x (recusa) | — | — |

`—` = plataforma não implementada. Completar colunas quando os backends
entrarem.

## 6. CI gates

- `cargo fmt --all --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test` (ubuntu + windows + macos)
- `cargo build --release` (ubuntu + windows + macos)
- `cargo check --target aarch64-apple-darwin` (job `targets` em macos; sem
  `x86_64-apple-darwin`, fora dos alvos)
- pendências: secret scan, build GNU release, fixtures check

## 7. Definição de pronto

- Teste novo cobre o comportamento.
- Fixture atualizada quando protocolo muda.
- Nenhum `unwrap()` em caminho de produção sem justificativa.
- Logs sem segredo.
- Documento afetado atualizado.
- `cargo fmt`, `clippy -D warnings` e `cargo test` verdes localmente.

## 8. Faixas fixas de teste

Toda validação de playback, busca e fila usa Bob Dylan. IDs reais da API v1:

| ID | Faixa | Álbum |
| --- | --- | --- |
| `11343638` | Like a Rolling Stone | Highway 61 Revisited |
| `16807176` | Blowin' in the Wind | The Freewheelin' Bob Dylan |
| `14219098` | Tangled up in Blue | Blood On The Tracks |
| `14234195` | Hurricane | Desire |
| `14230281` | The Times They Are A-Changin' | The Times They Are A-Changin' |

Expectativa para `11343638`:

| Qualidade | Resultado |
| --- | --- |
| `LOW` | DASH HE-AAC 44.1 kHz, ~97 kbps |
| `HIGH` | DASH AAC-LC 44.1 kHz, ~322 kbps |
| `LOSSLESS` | BTS FLAC 16/44.1 em claro, magic `fLaC` |
| `HI_RES_LOSSLESS` | BTS FLAC 24/96 em claro; cifra/DRM recusa |

Comandos:

```powershell
.\target\release\talune.exe search "bob dylan" --limit 5
.\target\release\talune.exe playback 11343638 --quality LOSSLESS
.\target\release\talune.exe play 11343638 --seconds 10 --device "<DAC>"
```

O CLI envia `max_seconds` no `play`; o engine encerra após N segundos.

O Realtek onboard recusa 24/96 exclusivo com `UnsupportedFormat`; use um DAC
para o teste hi-res.

## 9. Decode

O decode tem teste de regressão com fixture versionada em
`crates/talune-playback/tests/fixtures/tone.flac` e benchmark reproduzível:

```powershell
cargo run --release -p talune-playback --example decode_bench -- "<arquivo>" 5
```

O relatório imprime mediana, mínimo, máximo, tamanho do PCM, sample rate,
canais, store bits, valid bits e hash FNV do PCM. Use o mesmo arquivo e a mesma
máquina para comparar versões. Detalhes e limites em [decoding](decoding.md).

## 10. Pendências

- Mock server local.
- Fixtures reais de playbackinfo/playback (redigidos).
- Teste de fila com corte de `--seconds`.
- Medir latência/buffer do WASAPI.
- Teste de gapless com álbum contínuo real (release build).
- Corrigir indicador para usar o formato negociado (ver
  [audio-engine](audio-engine.md)).

## 11. Teste manual de playback

Objetivo: provar manifesto, download, decode e saída. Requer conta com
assinatura e `TIDAL_CLIENT_ID` válido.

| Passo | Comando | Esperado |
| --- | --- | --- |
| 1 | `talune login` | navegador abre; callback grava token |
| 2 | `talune status` | `logged_in: true`, validade futura |
| 3 | `talune probe <id> --quality LOSSLESS` | manifesto BTS/DASH baixado; URL responde |
| 4 | `talune cache stats` | arquivo `<id>-LOSSLESS` no cache |
| 5 | `talune playback <id>` | `audioQuality` devolvido igual ao pedido |
| 6 | pedir `HI_RES_LOSSLESS` em conta sem plano | `PlaybackError::TierTooLow` ou qualidade rebaixada |

Critérios:

- Nunca aceitar `PREVIEW` como faixa completa.
- Nunca tratar `ContentProtection` como áudio tocável.
- Registrar a qualidade devolvida, não a pedida.
- Download é a faixa inteira; não existe teste de streaming contínuo ainda.
