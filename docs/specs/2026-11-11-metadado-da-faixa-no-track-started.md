# Metadado da faixa no `track.started` gravado

Data: 2026-11-11. Repo: `talune-core` (branch `release/v1`). Wire: 1.23, sem
mudança de contrato. Base: `2026-11-09-recents-by-origin.md` e
`2026-11-09-historico-faixas.md`. Skills: `spec-driven-development`,
`rust-testing`.

## 1. Problema

`PlayTracker` grava `recent_origins` e `play_history` com título, artista,
álbum, `image_id` e duração do `track.started`. O `Player` só preenche esses
campos quando há um `TrackMetadata` instalado (`Player::set_track_metadata`), e
nenhum composition root instalava um. Em produção o evento saía sem metadado:

- `recent_origins.image_id` ficava nulo e o cliente mostrava Recentes sem capa;
- `play_history.title` ficava nulo e `library.history` descarta linha sem título
  (`h.title IS NOT NULL`), então o histórico saía vazio;
- o agregado não tinha artista para o subtítulo.

Os testes de despacho montavam o evento já com metadado e não pegavam o elo.

## 2. Decisão

O `TrackMetadata` do player é síncrono e a fonte (`tracks/{id}` do TIDAL) é
assíncrona, então o despacho completa depois, sem bloquear:

- `Dispatcher::observe_player_event`, ao ver `TrackStarted` sem `title` e sem
  `image_id`, chama `fill_track_metadata`;
- com cliente de API e runtime Tokio corrente, `fill_track_metadata` faz
  `spawn` de uma tarefa que busca `client.track(id)` (timeout de 5 s), monta o
  `TrackDetail` por `talune_api::catalog::track_detail` (o `image_id` já sai no
  molde do contrato) e chama `PlayTracker::complete_metadata`;
- `complete_metadata` só preenche o que está ausente, só se a faixa em curso
  ainda for a mesma, e refaz o `touch` do agregado de Recentes (soma 0 play, o
  `image_id` e o subtítulo entram por `COALESCE`); o despacho publica
  `library.recentsChanged` quando o `touch` aplica;
- o histórico é gravado no fim da execução com o `StartedPlay` já completo.

Sem cliente de API, sem runtime corrente (chamada de teste síncrona), timeout,
erro HTTP ou corpo sem faixa, nada muda: o item de Recentes fica sem capa e o
histórico, como antes. `PlayerEvent::TrackStarted` não é alterado: o evento
publicado ao cliente segue sem metadado, e o cliente busca `track` por conta
própria.

## 3. Limites

- A capa gravada é a do álbum da faixa que iniciou o item. Para `playlist`
  (mix incluído) ela é só o fallback: a capa da coleção vem da memória do
  catálogo e prevalece (`2026-11-11-capa-da-colecao-nos-recentes.md`). Para
  artista segue a capa do álbum da faixa.
- Uma execução que termina antes da resposta é gravada sem metadado; execução
  não concluída com menos de 30 s (`PLAY_SECONDS_THRESHOLD`) não entra no
  histórico de qualquer forma.
- Linhas já gravadas sem metadado não são corrigidas retroativamente.
- O caminho depende de rede e de sessão válida; offline o comportamento é o
  anterior.

## 4. Testes

`crates/talune-engine-dispatch/tests/dispatch.rs`, com servidor HTTP local e
banco temporário (sem rede real):

- `track_started_without_metadata_fills_recents_cover_and_history_title_from_the_track_endpoint`
- `track_started_metadata_fill_announces_the_recents_change`
- `track_started_metadata_fetch_failure_keeps_the_recent_without_cover`
- `track_started_with_metadata_does_not_hit_the_track_endpoint`

Não validado: app com sessão e TIDAL reais.
