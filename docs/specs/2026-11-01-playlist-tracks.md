# Faixas por playlist na biblioteca local

Data: 2026-11-01. Branch: `feat/library-query`. Repositório: `talune-core`.

> **Status: planejado, não implementado.** Esta spec só desenha o contrato.
> Nenhum código muda por causa dela. Sem token, segredo ou URL assinada.

## 1. Problema e impacto

A biblioteca espelha metadados de playlists favoritas, mas não suas
faixas: não há tabela de faixas por playlist. Consequências diretas:
filtros `baixado` e `Hi-Res` em playlist devolvem vazio na busca local; o
detalhe de playlist sempre chama a API, mesmo offline com tudo baixado;
qualquer recurso "offline por playlist" é impossível. É a lacuna que
trava a playlist como coleção de verdade no modo local.

## 2. Evidência

Core, código e specs:

- `crates/talune-library/src/lib.rs:15-64`: schema só com `favorites`,
  `downloads`, `play_history`, `queue_state` e `sync_meta`.
- `crates/talune-library/src/lib.rs:316-330`: `playlists()` devolve só
  `(entity_id, title)` dos favoritos.
- `docs/specs/library.md:88-91`: `downloaded` em playlist devolve vazio
  porque não existe tabela de faixas por playlist.
- `docs/specs/library.md:180`: pendência explícita da tabela para o
  detalhe da playlist.
- `docs/specs/search.md:123-134`: filtros `downloaded`/`hires` em playlist
  vazios; `genre` ignorado.
- `crates/talune-api/src/catalog.rs:615-662`: detalhe via
  `playlists/{id}` + `playlists/{id}/tracks`; `:701-714` pagina o mesmo no
  `more`; `:1474-1505` ordena por disco/faixa.
- `crates/talune-api/src/catalog.rs:565-579`: id de 30 hex usa `pages/mix`
  com fallback `playlists/{id}` (mix não entra nesta tabela).
- App (lê sem mudar): `app/src/detail_view.rs:343-388` monta faixas do
  detalhe vindo da API; `:451-457` filtra ids numéricos para tocar.

Refs canônicos:

- `CIoudGuy__tidalfast/src/api/tidal/mod.rs:1497-1499`:
  `playlist_tracks(id, offset, limit)` pagina a playlist.
- `CIoudGuy__tidalfast/src/api/tidal/mod.rs:1590`: total soma
  `number_of_tracks` + `number_of_videos`.
- `CIoudGuy__tidalfast/src/api/tidal/mod.rs:1729`: relação `tracks` da
  playlist; `:1753` relê via `playlist_tracks`.
- `CIoudGuy__tidalfast/src/api/tidal/mod.rs:3366-3381`:
  `playlist_tracks_page` + forma com a entrada da playlist.
- `CIoudGuy__tidalfast/src/api/tidal/mod.rs:3447`: itens por relação,
  `kind` em `tracks`/`videos`.
- `CIoudGuy__tidalfast/src/api/tidal/tests.rs:94` e
  `src/api/tidal/tests/playlist_video.rs:105`: paginação exercitada.
- `tomkoid__tidlers/src/client/models/playlist.rs:12-17`:
  `PlaylistItemsResponse { limit, offset, total_number_of_items, items }`.
- `tomkoid__tidlers/src/client/models/playlist.rs:26-46`:
  `PlaylistItemsOrder` (`INDEX|DATE|NAME|ALBUM|ARTIST`).
- `tomkoid__tidlers/src/client/models/playlist.rs:62-75`: `PlaylistItem`
  com `type` + `item` (`track` ou `video`); `:137-172`:
  `PlaylistResponse` com `uuid`, `number_of_tracks`,
  `number_of_videos`, `square_image`, `last_item_added_at`.
- `tomkoid__tidlers/src/client/api/collection/playlist.rs:137-196`:
  `get_playlist_items` com `order` e ETag; invalidação por ETag.
- `TidalSwift/.../Codables/Playlists.swift:27-43`: `Playlist` por `uuid`,
  com `numberOfTracks`, `numberOfVideos`, `squareImage`/`image`.
- `phayes__tidalrs/src/playlist.rs:225-247`: `playlist_tracks` em
  `playlists/{id}/tracks` com `offset`/`limit`.
- `phayes__tidalrs/src/playlist.rs:271-286`: `playlist_items` em
  `playlists/{id}/items` (faixas e vídeos juntos).
- `phayes__tidalrs/src/playlist.rs:137-161`: `PlaylistItemKind`
  (`Track|Video|Other`) com `track_id()` só para faixa.

## 3. Opções e decisão recomendada

| Opção | Ideia | Custo |
| --- | --- | --- |
| A. Tabela `playlist_tracks` + sync | Ordem e ids no SQLite; filtros por join | Sync por playlist; forma nova migra o banco |
| B. Só cache em memória do detalhe | Guarda o que abriu | Some ao fechar; filtros offline continuam vazios |
| C. Join em `favorites` | Só faixas favoritadas | Playlist com faixa não favorita some |
| D. Sempre API | Nada local | Offline nunca cobre playlist |

Decisão recomendada: **A, só leitura**. Sync pagina `playlists/{id}/tracks`
(ordem `INDEX`, limite 100) para playlists favoritas e para a playlist
aberta; guarda posição + ids; remoção por diff; vídeos entram com
`kind=video` (contam no total, como tidalfast `:1590`) mas filtros de
áudio os ignoram. Edição de playlist (adicionar/remover/mover) fica fora:
só leitura nesta fatia.

## 4. Contrato, schema e medidas propostos

Migração SQLite v4 (schema atual v3, `lib.rs:74`):

```sql
CREATE TABLE IF NOT EXISTS playlist_tracks (
  playlist_uuid TEXT NOT NULL,
  position      INTEGER NOT NULL,
  track_id      TEXT NOT NULL,
  kind          TEXT NOT NULL DEFAULT 'track',
  item_uuid     TEXT,
  added_at      TEXT,
  synced_at     INTEGER NOT NULL,
  PRIMARY KEY (playlist_uuid, position)
);
CREATE INDEX IF NOT EXISTS idx_ptrack_track
  ON playlist_tracks (track_id);
CREATE INDEX IF NOT EXISTS idx_ptrack_playlist
  ON playlist_tracks (playlist_uuid, synced_at);
```

Regras:

- Chave `(playlist_uuid, position)`: espelha a ordem `INDEX` da TIDAL.
  `item_uuid` (estável, tidlers `:325`) serve ao diff, não à chave.
- Sem duplicar metadado de faixa: título, capa e qualidade vêm de
  `favorites`/`downloads` por join. A tabela guarda ordem e ids.
- `kind` em `track|video`; `video` nunca responde filtro de áudio.
- Sync: pagina até `totalNumberOfItems`; reescreve posições em transação;
  remove o que sumiu (diff por `item_uuid`, fallback `track_id`+posição);
  grava `sync_meta` por playlist (`playlist-tracks:{uuid}` → `synced_at` +
  total). Playlist desfavoritada apaga as linhas.
- Escopo do sync: favoritas no `library sync` (hoje 11, barato) +
  on-demand ao abrir o detalhe. Sem ETag nesta fatia; `lastItemAddedAt`
  (tidlers `:170-171`) vira invalidação futura.
- Filtros passam a funcionar por join, mesma forma de `Filter`
  (`lib.rs:137-148`): `downloaded` exige linha em `downloads`;
  `quality`/`hires` via `COALESCE(downloads.quality,
  favorites.audio_quality)`; playlist sem faixa mapeada continua vazia
  (forma válida, não erro).
- Protocolo: nenhum método novo. `library.query`/`search` existentes
  passam a responder; detalhe segue `catalog.playlist`. Mix (`30 hex`)
  não entra na tabela.

## 5. UI e comportamento esperado

- Detalhe de playlist: lê a tabela primeiro (abre instantâneo), atualiza
  em segundo plano pela API; indicador discreto de sincronização.
- Filtros Baixados/Hi-Res em playlist deixam de ser vazios: mostram as
  faixas mapeadas e baixadas.
- Playlist com vídeo: vídeo aparece na lista do detalhe, fora dos filtros
  de áudio; contagem soma faixas + vídeos (forma tidalfast `:1590`).
- Offline total: playlist sincronizada abre com o que há; faixa sem
  metadado local mostra id como último recurso, sem inventar título.

## 6. Testes e critérios de aceite

- Sync pagina 250 faixas em 3 chamadas; ordem `INDEX` preservada.
- Remoção: faixa saída da playlist some da tabela; playlist desfavoritada
  limpa tudo.
- Reordenação externa: posições reescritas, sem duplicar.
- Vídeo: `kind=video` guardado, fora do filtro `hires`, dentro da
  contagem.
- Filtros: `downloaded`/`hires` em playlist com joins, com fixtures de
  `favorites` + `downloads`.
- Migração v3→v4 com banco antigo íntegro; `user_version = 4`.
- `cargo test -p talune-library` verde; sem rede com sessão.

## 7. Rollout, fases e riscos

- Fase 1 (core): schema v4 + sync + leitura; sem UI.
- Fase 2 (core): filtros de `library`/`search` usam a tabela.
- Fase 3 (engine/app): detalhe offline-first + indicador de sync.
- Riscos: playlist gigante (paginar com limite 100, sem carregar tudo de
  uma vez); edição externa entre syncs (reescrita transacional resolve;
  ETag fica para depois); 429 no sync completo (mesmo `Retry-After` do
  catálogo); vídeos sem áudio (kind separa).

## 8. Decisões em aberto

1. Vídeos na tabela? Recomendação: sim, com `kind`; sairiam da contagem
   e da ordem se ficassem fora.
2. Chave por `position` ou `item_uuid`? Recomendação: `(playlist_uuid,
   position)` — ordem é o dado; `item_uuid` é apoio do diff.
3. Sync incremental por ETag já? Recomendação: não; completo por
   playlist é barato no volume atual; ETag (forma tidlers) entra quando
   o sync doer.
4. Edição de playlist (criar/adicionar/remover)? Fora desta spec, só
   leitura. Formas de escrita existem nos refs (phayes, tidlers,
   TidalSwift) para spec futura.
5. Depende de protocolo/FFI? Não. Usa `library.query`, `search` e
   `catalog.playlist` existentes.
