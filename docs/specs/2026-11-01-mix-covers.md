# Capas de mix na home e no detalhe

Data: 2026-11-01. Branch: `feat/library-query`. Repositório: `talune-core`.

> **Status: planejado, não implementado.** Esta spec só desenha o contrato.
> Nenhum código muda por causa dela. Nenhum token, segredo ou URL assinada
> aparece aqui; só nomes de campos e formato de resposta.

## 1. Problema e impacto

A home personalizada lista mixes (`My Daily Discovery`, `My Mix 1..6`,
rádios de artista) mas os cards saem sem capa: o payload real de
`pages/for_you` só traz `images.{SMALL,MEDIUM,LARGE}.url` assinada no host
de imagens, e o contrato recusa URL assinada. O Windows cobre com
placeholder de iniciais. O detalhe do mix já deriva a capa da primeira
faixa, mas a home não tem faixas. Impacto: a seção mais pessoal da home é
a que parece quebrada; usuário lê como dado ausente, não como estilo.

## 2. Evidência

Core, código e specs:

- `docs/specs/2026-11-01-home-personalized.md:27`: mix traz `id`, `title`,
  `subTitle`, `mixType` e `images.{SMALL,MEDIUM,LARGE}.url`.
- `docs/specs/2026-11-01-home-personalized.md:48`: `image_id` segue a regra
  existente; sem imagem pública, sem `image_id`.
- `docs/specs/2026-11-01-home-personalized.md:88`: o payload real só traz
  as URLs assinadas e `graphic.images` com placeholder; o core não põe URL
  assinada no fio; o detalhe deriva a capa da primeira faixa; a home usa
  placeholder com iniciais.
- `docs/specs/2026-10-31-catalog-guest.md:42`: URL assinada ou fora de
  `resources.tidal.com` é descartada, item fica sem `image_id`.
- `crates/talune-api/src/catalog.rs:19`: template da home `[160, 320]`.
- `crates/talune-api/src/catalog.rs:27`: teto de 12 seções por home.
- `crates/talune-api/src/catalog.rs:29`: personalizada com teto próprio de
  3 s; ao estourar, a home sai só com `pages/home`.
- `crates/talune-api/src/catalog.rs:33`: TTL da home 300 s.
- `crates/talune-api/src/catalog.rs:402-426`: `for_you` (BROWSER, fallback
  DESKTOP) antes de `pages/home`; fallback `my_collection_my_mixes`.
- `crates/talune-api/src/catalog.rs:581-613`: `mix_inner` serve
  `pages/mix?mixId=...` com `MIX_HEADER`/`TRACK_LIST`, fallback
  `playlists/{id}` em 404.
- `crates/talune-api/src/catalog.rs:1002-1035`: `image_id` recusa vazio,
  query, fragmento, userinfo e host fora de `resources.tidal.com`;
  `a-b` vira `a/b`.
- `crates/talune-api/src/catalog.rs:1289-1318`: `mix_image` aceita
  `images`, `detailImages`, `mixImages` e campos públicos; `image_map`
  prefere `MEDIUM`, depois `SMALL`, depois `LARGE`.
- `crates/talune-api/src/catalog.rs:1368-1370`: sem imagem no `MIX_HEADER`,
  o detalhe deriva a capa da primeira faixa.
- `docs/specs/2026-11-01-home-personalized.md:56-59`: testes de capa
  pública, capa derivada da primeira faixa e URL assinada recusada.

Refs canônicos (só forma, sem copiar carga):

- `CIoudGuy__tidalfast/src/api/tidal/mod.rs:2583`: busca `pages/mix`.
- `CIoudGuy__tidalfast/src/api/tidal/mod.rs:2595`: detalhe sai do módulo
  `MIX_HEADER` (`module["mix"]`).
- `CIoudGuy__tidalfast/src/api/tidal/fixtures/favorites_mixes.json:15,20,25`
  e `src/api/tidal/fixtures/page_home.json:51,56,61`: forma
  `images.{small,medium,large}.url` por mix (fixtures locais).
- `CIoudGuy__tidalfast/src/api/tidal/feed.rs:135`: mesma forma
  `images.SMALL.url` em fixture de teste.
- `TidalSwift/.../Codables/Mixes.swift:44-49`: `MixesItem` com `graphic`.
- `TidalSwift/.../Codables/Mixes.swift:61-65`: `MixesGraphic` com
  `images[]` de `id` + cor vibrante.
- `TidalSwift/.../Codables/Mixes.swift:71-79`: imagem resolvida por
  `session.imageUrl(imageId,resolution)`, nunca URL colada no modelo.

App Windows (efeito visível):

- `app/src/home_view.rs:365-369`, `:495-499`, `:852`: card usa
  `cover_with_label(image_url, ..., Some(title))`.
- `app/src/components.rs:22-37`: sem arte, placeholder com iniciais.
- `docs/status.md:199-201` (windows): pendência registrada, sem cache.

## 3. Opções e decisão recomendada

| Opção | Ideia | Custo |
| --- | --- | --- |
| 1. N+1 bloqueante | `pages/mix` por card antes de responder a home | Estoura os 3 s; N chamadas por home; 429 fácil |
| 2. Prefetch com cache | Home sai com placeholder; core busca detalhes em paralelo, com cache | Home rápida; capa chega depois; precisa de cache e invalidação |
| 3. Campo público alternativo | `graphic.images[].id` (estilo TidalSwift) ou primeira faixa | Sem chamada extra quando o id é público; `for_you` hoje só traz placeholder |
| 4. Placeholder definitivo | Iniciais para sempre | Zero rede; home pessoal sem capa para sempre |

Decisão recomendada: **2 com 3 quando der, 4 como piso**. A home nunca
espera capa de mix: responde no orçamento atual (base + 3 s da
personalizada) com placeholder de iniciais. Em seguida, o core resolve as
capas dos mixes visíveis via `pages/mix`, em concorrência limitada, com
cache em memória de 300 s (mesmo TTL da home). Quando o payload trouxer
`graphic.images[].id` público válido, ele vence sem chamada extra. O
detalhe (`MIX_HEADER` → primeira faixa) continua como está. Critério de
aceite do orçamento: p95 da home inalterado; prefetch nunca atrasa a
primeira tinta.

## 4. Contrato, schema e medidas propostos

Nenhum campo novo no protocolo: `image_id` opaco e `subtype=mix` já
existem. Proposta só interna ao core:

- Cache em memória no `Catalog`: `mix_id (30 hex)` → `{ image_id,
  item_count, duration_ms, fetched_at_ms }`. TTL 300 s, igual a
  `HOME_TTL_SECONDS` (`catalog.rs:33`).
- Concorrência máxima 4; cada `pages/mix` mantém o teto de 8 s
  (`CALL_TIMEOUT`, `catalog.rs:31`), mas o conjunto nunca bloqueia a home;
  quem estourar fica com placeholder nesta rodada.
- Invalidação: TTL expirado; 404 limpa a entrada; logout ou troca de
  usuário limpa o mapa inteiro. Sem disco: evita stale entre sessões e
  dispensa limpeza.
- `graphic.images[].id` só vale quando passa no mesmo `image_id`
  (`catalog.rs:1002-1035`); placeholder (`dummy`) é ignorado como hoje.
- Tamanhos: home mantém `[160, 320]`; detalhe mantém a lista de playlist.
  Nada de pedir tamanho novo por capa de mix.

## 5. UI e comportamento esperado

- Card de mix sem capa: iniciais do título, como hoje. Quando a capa
  chegar, crossfade de `motion.cover`; sem spinner, sem rearranjo.
- Tooltip e nome acessível continuam sendo o título do mix; capa nunca é
  a única informação.
- Falha de prefetch é silenciosa: mantém placeholder, sem toast, sem
  retry visível. `catalog.more` e seções não-mix não mudam.
- Guia de plataforma: Windows busca só os cards visíveis; macOS segue o
  mesmo mapa (contrato de port, sem comportamento próprio).

## 6. Testes e critérios de aceite

Sem rede real com sessão; fixtures sintéticas:

- Mix sem imagem pública → placeholder; após `pages/mix` sintético com
  faixa de capa pública → `image_id` resolvido.
- `images.*.url` assinada recusada; `graphic` placeholder ignorado.
- Cache: segunda home com os mesmos mixes não chama `pages/mix`; após
  300 s chama de novo; 404 limpa a entrada.
- Orçamento: home com 8 mixes responde sem esperar o prefetch; teste
  mede que `home()` resolve antes do prefetch terminar.
- Concorrência: fixture conta chamadas simultâneas; teto 4 respeitado.
- Dedupe com seções de `pages/home` inalterado; `subtype=mix` preservado.

Aceite: home com mixes rende placeholder imediato; capas chegam sem nova
navegação; nenhuma URL assinada no fio; `cargo test -p talune-api` verde.

## 7. Rollout, fases e riscos

- Fase 1 (core): cache + resolução via `pages/mix` fora do caminho da
  home; testes de fixture. Sem mudança visível.
- Fase 2 (engine/app): app pede capas dos mixes visíveis após renderizar;
  Windows primeiro, macOS segue o mapa.
- Fase 3 (medir): TTFS e taxa de acerto do cache com sessão real; se o
  acerto passar de ~80%, avaliar lote ansioso dentro dos 3 s; senão,
  manter lazy.
- Riscos: N+1 gera 429 (respeitar `Retry-After`, teto 30 s, como
  `catalog.rs:86-98`); mixes privados somem em 404 (limpar, não insistir);
  `pages/mix` sem `TRACK_LIST` mantém placeholder (forma válida).

## 8. Decisões em aberto

1. Cache em disco? Recomendação: não. TTL curto + home recarregada a
   cada visita tornam o ganho pequeno e a limpeza obrigatória.
2. `graphic.images[].id` é confiável em `my_collection_my_mixes`?
   Recomendação: medir antes de usar; só vale o que passa no `image_id`.
3. Prefetch no core ou no app? Recomendação: core expõe resolução com
   cache; app agenda (sabe o que está visível).
4. Vale pedir 320 em vez de 160 nos cards? Recomendação: manter
   `[160, 320]`; card não justifica peso novo.
