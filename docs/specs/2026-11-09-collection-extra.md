# Coleção extra (collection-extra)

Data: 2026-11-09. Branch: `docs/specs-fase-10`. Repo: `talune-core`.
Contrato atual: wire 1.22. Skill: `spec-driven-development`.

## 1. Problema

A coleção do usuário vai além de faixas/álbuns/artistas/playlists: mixes e
rádios salvos, vídeos, compras, "salvar para depois" e baixados. Hoje
`library.query` cobre 5 kinds (`talune-protocol/src/lib.rs:606-624`) e o sync
só espelha favoritos v1. Esta spec separa o que tem endpoint do que é WIP.

## 2. Endpoints TIDAL (v1/v2) com evidência

| Necessidade | Endpoint | Evidência |
| --- | --- | --- |
| Mixes salvos (lista) | `GET v2 favorites/mixes?limit=&offset=&order=DATE&orderDirection=DESC` | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:1210-1222` |
| Mix salvo (add/remove) | `PUT v2 favorites/mixes/add?mixIds=` / `.../remove?...`, resposta com `addedItems`/`deletedItems` | `docs/_reference/tidal-api.md:245` |
| Vídeos salvos | `POST v1 users/{id}/favorites/videos` corpo `videoIds=` (200) / `DELETE .../videos/{videoId}`; leitura em `favorites/videos` e `favorites/ids` (`VIDEO`) | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:1235-1237`; `docs/_reference/tidal-api.md:243` (singular `videoId` não foi preciso; forma JSON:API alternativa existe mas não é necessária) |
| Vídeos de artista | `GET v1 artists/{id}/videos` | `docs/_reference/tidal-api.md:208` |
| Compras | `GET v2 marketplace/v1/user-purchases` → `{"albums": [...], "tracks": [...]}` (só a resposta vazia foi vista) | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/save_later.rs:192-204`; `docs/_reference/tidal-api.md:366` |
| Salvar para depois | openapi `userCollectionSaveForLaters/me/relationships/items` (GET com `include=items`; POST/DELETE com `{"data":[{"id","type"}]}`, tipos `albums|tracks|artists|playlists|videos`, mixes não cabem) | `docs/_reference/tidal-api.md:362-365` (POST/DELETE verificados ao vivo com 1 faixa; 2ª página não vista) |
| Rádios salvos | sem endpoint: rádio (`tracks/{id}/radio`, `artists/{id}/radio`) é gerado on-demand, não é entidade salva | `docs/_reference/tidal-api.md:196,210`; `crates/talune-api/src/v1.rs:335-346` |
| Baixados | sem endpoint: disco local é a verdade (`docs/specs/library.md` §5, tabela `downloads`) | — |

## 3. Mudança de contrato proposta (MINOR, wire 1.19, sem bump nesta spec)

- `library_kinds` ganha `mixes` e `videos` (strings; `item_type()` mapeia
  `mixes→playlist`, `videos→video`). Sync passa a espelhar `favorites/mixes`
  e `favorites/videos` na tabela `favorites` (`entity_type` novo, aditivo).
- `library.save`/`library.remove` (mesmos da spec de artista) cobrem vídeos
  e mixes salvos no servidor.
- Novo método `collection.savedLater { limit?, cursor? }` + `savedLater.add`
  / `savedLater.remove`? Decisão: um método `collection.saveLater` com
  `{ action: "list"|"add"|"remove" }`? Não: wire prefere métodos explícitos.
  Proposta: `collection.saveLater` (lista), `collection.saveLaterAdd`,
  `collection.saveLaterRemove`. Capability `collection.extras`.
- Novo método `collection.purchases` (só leitura; entradas ilegíveis
  contadas em `unreadable`, sem falhar — mesmo padrão da referência,
  `save_later.rs:129-190`).
- `LibraryQueryParams.downloaded?: bool` (filtro local, sem rede).
- Rádios salvos: sem wire (WIP, §7).

## 4. Regra no core

- Mix salvo = `playlist` com `subtype=mix` (convenção vigente desde 2026-11-01);
  capa segue a regra de ticket vigente (wire 1.18).
- Vídeo salvo = item `video` (`catalog.rs:1407-1413`); sem `imageId` de vídeo
  nesta fatia (tamanhos 16:9 não padronizados no `image_limits`).
- Purchases: parse defensivo (nu ou sob `item`/`album`/`track`), entrada
  ilegível conta `unreadable`, nunca erro.
- Save-for-later: `links.next` com `page[cursor]` para 2ª página (não vista;
  seguir cursor quando existir, sem assumir forma).
- Escrita sempre API primeiro, SQLite depois.

## 5. Fixtures e testes

- Fixtures: `favorites-mixes` (página v2), `favorites-videos` + `ids` com
  `VIDEO`, `purchases` vazia e com 1 álbum + 1 ilegível, `save-later`
  com `next` cursor.
- Testes: mapeamento mix→`playlist/mix`, vídeo→`video`, purchases com
  `unreadable: 1`, cursor seguido uma vez, add/remove com corpo JSON:API
  exato, `downloaded` filtrando no SQL.

## 6. Riscos/ToS

- Purchases e save-for-later usam token de sessão comum, sem escopo extra
  medido (`docs/_reference/tidal-api.md:362-366`); 401/403 viram
  `unauthorized`, sem fallback.
- Uploads próprios (`filter[owners.id]=me`, `docs/_reference/tidal-api.md:369-472`)
  são leitura pública do catálogo, não escrita: nenhum upload nesta spec.
- `videos/{uuid}/tracks` (playlist com vídeo) já respondeu 500 no v1
  (`docs/_reference/tidal-api.md:271`): lista com vídeo usa leitura
  openapi `relationships/items`, nunca v1 `items`.

## 7. WIP

- Rádios salvos: sem entidade no TIDAL; proposta futura é "fixar mix/rádio"
  local (linha de Recentes), não favoritar no servidor.
- Vídeos baixados offline: HLS com segmentos TS não cabe no `downloads`
  atual; playback de vídeo é tema de `videos-lastfm-explore`.
- Pastas de playlist v2 (`my-collection/playlists/folders`): leitura em
  árvore, sem forma confirmada para `FOLDER` (`docs/_reference/tidal-api.md:262-266`);
  WIP até captura real.
- `filter[owners.id]=me` (uploads próprios) e mixes de chegada
  (`userDailyMixes`, `docs/_reference/tidal-api.md:367`): WIP.

## 8. Estado no core (2026-11-09)

`collection.saveLater`, `collection.saveLaterAdd`, `collection.saveLaterRemove`
e `collection.purchases` respondem `unsupported_method` com o motivo "sem fonte
na API do core para save-for-later e compras". A capability
`collection.extras` não é anunciada (R8). Motivo: `talune-api` ainda não tem
cliente para `userCollectionSaveForLaters/me/relationships/items` nem para
`marketplace/v1/user-purchases`; a forma da 2ª página de save-for-later e o
corpo de compras com item real não foram medidos. Implementar exige fonte e
fixture reais antes de anunciar a capability.
