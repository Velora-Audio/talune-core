# Spec — Seleção de formato pelo trackManifests

Data: 2026-11-02. Status: implementado nesta branch. Decisão em
[ADR 0018](../adr/0018-track-manifests-format-selection.md).

## 1. Problema

O `playbackinfopostpaywall?audioquality=` (v1) devolve o stream pelo
entitlement do OAuth client, não pelo valor pedido. O usuário escolhe Baixa,
Alta ou Max e o formato entregue não muda.

## 2. Contrato do endpoint

`GET https://openapi.tidal.com/v2/trackManifests/{id}` (OAS, THIRD_PARTY):

| Param | Valor |
| --- | --- |
| `manifestType` | `MPEG_DASH` |
| `uriScheme` | `DATA` |
| `usage` | `PLAYBACK` |
| `adaptive` | `false` |
| `formats` | repetido, um por codec até o tier |

`formats` por tier pedido (`talune-playback/src/quality.rs`):

| Tier | Codecs |
| --- | --- |
| `LOW` | `HEAACV1` |
| `HIGH` | `HEAACV1`, `AACLC` |
| `LOSSLESS` | `HEAACV1`, `AACLC`, `FLAC` |
| `HI_RES_LOSSLESS` | `HEAACV1`, `AACLC`, `FLAC`, `FLAC_HIRES` |

Resposta json:api em `data.attributes`: `uri` (data URL
`data:<mime>;base64,<manifest>`), `formats` servidos, `trackPresentation`,
`drmData`, `hash`.

## 3. Conversão e erros

`ManifestDocument::into_playback_info` (talune-api/src/v2.rs):

- `uri` → `manifest_mime_type` + `manifest` (payload base64); sem data URL,
  `PlaybackError::Other`.
- melhor formato servido → `audio_quality` (`FLAC_HIRES` →
  `HI_RES_LOSSLESS`, `FLAC` → `LOSSLESS`, `AACLC` → `HIGH`, `HEAACV1` →
  `LOW`; desconhecido → `LOSSLESS`).
- `trackPresentation` ≠ `FULL` → `PlaybackError::Preview`.
- `drmData` → carregado em `drm_data`/`license_url`; `ensure_clear` recusa
  com `DrmUnavailable`. Sem decifra, sem opt-in.

## 4. Estratégia e fallback

`playback_manifest` (talune-playback/src/lib.rs): `trackManifests` primeiro;
qualquer falha que não seja rate limit cai para
`playbackinfopostpaywall` com o mesmo tier (aí vale a ladder existente e o
walk-down por negação). Rate limit propaga sem segunda chamada. Usado por
`prepare` (buffered), `StreamSource::open` (streaming) e o reload de
segmento — os três buscam manifesto pelo mesmo caminho.

O ceiling (`TALUNE_MAX_QUALITY`) continua clampando o tier antes de montar
os `formats`.

## 5. Testes

- talune-api: conversão (data URL, tiers servidos, preview, DRM, sem data
  URL), `tier_for_formats`.
- talune-playback: `manifest_formats` por tier; estratégia com servidor
  local (trackManifests preferido; 403 cai para v1; rate limit não cai);
  resolver e stream testam com openapi recusado localmente (nenhum teste
  toca a rede).

## 6. Fora desta fatia

- Troca de qualidade ao vivo (`quality.set`).
- EAC3_JOC (Atmos): não pedido, não mapeado; se vier, decode recusa com
  erro tipado.
- Trim de HE-AAC no streaming contínuo (limitação pré-existente).
