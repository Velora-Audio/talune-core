# Spec: core da wire 1.17, shuffle sem pivô, tiers e capas

Data: 2026-11-08. Status: implementada. Contrato em
`talune-protocol/docs/specs/2026-11-08-v1-17-player-links-shuffle-quality.md`
(§1.5). Regra de camada: ADR 0005 da raiz (R1, R2, R6).

## 1. Shuffle sem pivô

- `queue.shuffle` com `pivot: null` explícito embaralha a fila inteira, sem
  âncora, mesmo com `is_playing`. A primeira faixa depende da seed.
- `pivot` ausente: ancora na faixa atual quando há reprodução (comportamento
  anterior). `pivot` numérico: ancora na faixa pedida.
- Testes em `talune-engine-dispatch/src/queue.rs`: seeds diferentes mudam a
  primeira faixa com `is_playing` verdadeiro e `pivot: null`.

## 2. Tier e rótulo de qualidade

- `resolved_tier` devolve `hi_res_192` quando o tier resolvido é `hi_res` e o
  formato negociado tem 24 bits ou mais e 176,4 kHz ou mais.
- `HIGH` ou `LOW` pedido, sem código servido, classifica como `lossy`.
- `resolved_label`: `AAC 320 kbps` para `HIGH`, `AAC 96 kbps` para `LOW`
  (código servido vence o pedido). Demais casos mantêm o rótulo do formato
  (`16-BIT 44.1KHZ`).
- `CatalogItem.quality_tier`: `Low`/`High` viram `lossy`, `Lossless` vira
  `lossless`, `HiResLossless` vira `hi_res`. A API não informa taxa no item,
  então `hi_res_192` só existe no tier da faixa em reprodução.

## 3. Capas de mix e rádio

- `mix_image` aceita `images`/`detailImages`/`mixImages` (mapa ou lista),
  `imageLinks[].href` e `graphic.images[]`, com URL pública de
  `resources.tidal.com` em qualquer proporção. Id `dummy` é ignorado. URL
  assinada, com query ou fora do host continua recusada.

## 4. Contagem de faixas do mix

- `item_count` do detalhe do mix: `totalNumberOfItems` da lista; sem total, o
  número de faixas entregues quando a lista cabe no limite; sem isso,
  `numberOfTracks` do cabeçalho; por último, as entregues.
