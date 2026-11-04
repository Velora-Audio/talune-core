# ADR 0018 — Seleção de formato pelo `trackManifests`, `playbackinfo` como fallback

Data: 2026-11-02.

## Contexto

O cliente Windows não conseguia trocar o formato entregue (AAC 96, AAC 320,
Max): o `playbackinfopostpaywall?audioquality=` da v1 devolve pelo entitlement
do OAuth client, não pelo parâmetro pedido. Medido em clientes de referência
externos: um pediu `LOSSLESS` e recebeu AAC 320; outro documenta que o teto de
stream vem do client do token, não da assinatura. O `audioquality` não é um
seletor confiável de codec.

O OAS oficial expõe `GET /trackManifests/{id}` como THIRD_PARTY, com o
parâmetro repetido `formats` e enum `HEAACV1, AACLC, FLAC, FLAC_HIRES,
EAC3_JOC` — o seletor real de formato, usado pelo SDK oficial Android.

## Decisão

1. A escolha de formato passa pelo `trackManifests`:
   `manifestType=MPEG_DASH`, `uriScheme=DATA`, `usage=PLAYBACK`,
   `adaptive=false` e `formats` com todos os codecs até o tier pedido
   (`LOW` → HEAACV1; `HIGH` → HEAACV1, AACLC; `LOSSLESS` → + FLAC;
   `HI_RES_LOSSLESS` → + FLAC_HIRES).
2. `V1Client.track_manifests` carrega o documento json:api e o converte em
   `PlaybackInfo`: o data URI vira `manifest_mime_type` + `manifest`
   (base64), o melhor formato servido vira `audio_quality`, `drmData` e
   `trackPresentation` viram os erros tipados de sempre. Todo o maquinário
   existente (BTS/DASH, ladder, cache por qualidade, decode) segue igual.
3. `playback_manifest` (talune-playback) tenta `trackManifests` primeiro e
   cai para o `playbackinfopostpaywall` quando o primeiro recusa, falha ou
   vem protegido — exceto rate limit, que propaga sem segunda chamada.
   `prepare` (buffered), `StreamSource::open` (streaming) e o reload usam a
   mesma estratégia.
4. DRM continua recusa tipada nos dois caminhos; nenhum decifra, nenhum
   opt-in.

## Alternativas rejeitadas

- Trocar de OAuth client para perseguir o teto: o client Android público já
  adotado, com PKCE ([ADR 0011](0011-community-auth-policy.md) e `config.rs`),
  já é o tier alto; o problema era o seletor, não o teto.
- Só v1 com `audioquality`: medido como não confiável para escolher codec.

## Consequências

- `Alta` entrega AAC-LC (AAC 320) e `Baixa` HE-AAC v1 (AAC 96) de verdade,
  porque o formato pedido é o codec pedido.
- HE-AAC no streaming contínuo segue sem trim (limitação já registrada); em
  modo buffered o trim vale.
- Uma chamada a mais por faixa quando o `trackManifests` recusa; nenhuma
  quando ele responde.
