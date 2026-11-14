# Catálogo guest no core (v1.6)

Data: 2026-10-31. Branch: `feat/core-catalog-guest`. Protocolo: v1.6 (`talune-protocol` 0.4.0). Código: `crates/talune-api/src/catalog.rs`, `crates/talune-cli/src/main.rs` (`catalog-home`).

> Atualização 2026-11-01: a home de usuário passou a usar `pages/for_you` antes de `pages/home`, com fallback `pages/my_collection_my_mixes`. Ver [2026-11-01-home-personalized.md](2026-11-01-home-personalized.md). O mapeamento de mix mudou: `MIX_LIST` continua `mix_list`, mas o item usa `playlist` com `subtype=mix` para o app exibir; o detalhe do mix segue pendente.

## 1. Objetivo

Entregar no core os cinco métodos do protocolo v1.6 (`catalog.home`, `catalog.artist`, `catalog.album`, `catalog.playlist`, `catalog.more`) com os tipos de `talune-protocol` (`CatalogPage`, `CatalogSection`, `CatalogItem`, `ImageTemplate`, params). O engine roteia; o app desenha a home deslogada. Sem segredo em doc, teste ou log. Sem `unwrap()`/`panic!` em produção.

## 2. Caminho que funciona (observado em 2026-10-31)

Fonte primária: legado v1 `GET https://api.tidal.com/v1/pages/home` com `deviceType=DESKTOP`, `countryCode` e `locale`. Sem `limit`/`offset` na primeira página; paginação por seção usa `dataApiPath` com `limit`/`offset`.

Evidência real com sessão de usuário (cofre existente, `mixes` já funcionava):

- `fonte: v1 pages/home`, `http: 200`, `audiencia: user`, `pais: BR`, `locale: pt-BR`.
- 3 seções: `New Tracks` (`track_list`, 5 itens, total 240), `New Albums` (`album_list`, 20 itens, total 204), `Spotlighted Uploads` (`track_list`, 5 itens, total 5).
- Sem seção de artistas populares nesta resposta. Lacuna registrada, sem endpoint inventado.

Fallback v2 investigado: `GET https://openapi.tidal.com/v2/dynamicPages` com `countryCode`, `locale`, `deviceType=DESKTOP`, `systemType=DESKTOP`, `clientVersion`, `include=modules`, `filter[pageType]=HOME_FREE` (depois `HOME_STATIC`). Observado:

- `include=dynamicModules` e `dynamicModules.items` devolvem 400 (`Invalid include path`, disponíveis: `modules`, `subject`).
- Com `include=modules`, `HOME_FREE` devolve 200 com 1 página e 5 módulos (`dynamicModules`), mas cada módulo traz só `title`, `previewLayout`, `headerActions`, `viewAllLayout`, sem itens inline e sem `relationships`. Itens exigem `GET /dynamicModules/{id}/relationships/items` por módulo (N+1), fora desta fatia.
- Por isso o `Auto` tenta v1 primeiro e só usa v2 quando v1 responde 404. Com v1 saudável, a home vem do legado.

Nenhum token, URL assinada ou host de API com query foi impresso. O diagnóstico do CLI imprime só fonte, http, audiência, país, locale, títulos de seção, contagens, `kind`, `id` de seção e `type`/`id`/`title` de item.

## 3. Sessão e guest

- `token()`: tenta `Auth::valid_tokens()` primeiro (sessão de usuário, `audience=user`). Sem sessão válida e com `Config.client_secret` presente, usa `Auth::client_credentials()` em memória, sem persistir (`audience=guest`). Sem segredo, devolve `unauthorized` sem inventar guest.
- `guest_available()` expõe `client_secret.is_some()` para o engine anunciar `catalog.guest` só quando o guest funciona de fato.
- `valid_tokens()` nunca cai em `client_credentials` (regra de `auth.md`); o fallback guest vive só no `Catalog`, não na sessão.

## 4. Mapeamento

- v1 `pages/home`: `ALBUM_LIST` → `album_list`, `ARTIST_LIST` → `artist_list`, `PLAYLIST_LIST` → `playlist_list`, `MIX_LIST` → `mix_list`, `TRACK_LIST` → `track_list`, `VIDEO_LIST` → `video_list`, `MIXED_TYPES_LIST` → `unknown` (itens conhecidos preservados, `kind=unknown`), demais tipos → omitidos. Item de mix usa `playlist` com `subtype=mix` desde 2026-11-01; `video` continua não navegável e o cliente trata tipo desconhecido sem ação de abrir.
- v1 detalhe: `artist` usa `artists/{id}` + `toptracks` + `albums` com filtros `ALBUMS`/`EPSANDSINGLETS`/`COMPILATIONS`; `album` usa `albums/{id}` + `albums/{id}/tracks`; `playlist` usa `playlists/{id}` + `playlists/{id}/tracks`. Ordem de seções de artista: `top_tracks`, `albums`, `singles`, `compilations`, omitindo vazias. `similar_artists` omitido: endpoint v1 não confirmado, sem invenção.
- v2: módulos com `type` contendo `module` (ex.: `dynamicModules`); `moduleType` mapeado para `track_list`/`artist_list`/`playlist_list`/`shortcut`/grade; tipo inferido dos itens quando `unknown`. Tipos de relação no plural normalizados (`artists` → `ARTIST`, `albums` → `ALBUM`, etc.) e `id` do recurso injetado nos atributos antes do mapeamento.
- Dedupe: `dedupe_items` por `(type, id)` em toda seção; `dedupe_albums` por `(título normalizado, subtype)` preferindo explícito, maior `item_count` e menor `id`.
- Ordenação: álbuns do mais novo para o mais antigo por `release_date`; faixas de álbum/playlist por `(volume_number, track_number)`.
- Imagem: `image_id` opaco; `-` vira `/`; URL assinada ou fora de `https://resources.tidal.com/images/{id}/{size}x{size}.jpg` é descartada (item fica sem `image_id`). Template por página: home `[160, 320]`, artista `[160, 320, 480, 750]`, álbum `[80, 160, 320, 640, 1280]`, playlist `[160, 320, 480, 640, 750, 1080]`, em ordem crescente.
- Biografia: limpeza de marcação (`<...>` removido, espaços colapsados) e teto de 2000 caracteres em `description`.
- `seed`: ecoado em `CatalogPage.seed`; ordem é a do servidor. `ttl_seconds`: 300 na home e no `more`, 600 nos detalhes. `requires_session` nunca é fabricado; seção pessoal ausente é omitida (forma válida pela spec do protocolo).
- Dono da playlist (`item_from_v1` `PLAYLIST` → `subtitle`, mesma regra em `search.rs` `playlist_entry`): nome de `creator.name` (ou `creators[0].name`) aparado quando presente; senão por `type`: `USER`/`PUBLIC` → ausente (o payload real traz só `creator.id`, sem endpoint de perfil no normalizador síncrono; nunca inventar `"TIDAL"`), `ARTIST` → `promotedArtists[0].name` (ausente sem ele), `EDITORIAL` → `"TIDAL"`, demais/ausente → ausente. Vale para cartão (home, busca, coleção, `more`) e detalhe (`playlists/{id}`), que passam pelo mesmo `playlist_owner`.

## 5. Paginação

Cursor opaco por seção (base64url de JSON, máximo 2048 caracteres): carrega `path` (`pages/data/...`) ou `detail` (`album`/`playlist`) + `id`, `section`, `kind`, `title`, `offset`, `country`, `locale`. `catalog.more` continua a seção com o mesmo `id`. Sem total ou sem resto, `next_cursor` é omitido. Cursor inválido, `limit` fora de 1–100 ou `id` vazio → `invalid_request`.

## 6. Erros e teto

401 → `unauthorized`, 404 → `not_found`, 429 → `rate_limited` (respeita `Retry-After`, teto de 30 s), resto → `internal`. Teto de 8 s por chamada (`CALL_TIMEOUT`); HTTP com 8 s. Mensagens curtas, sem dado sensível, sem URL assinada no erro.

## 7. Superfície pública para o engine

- `Catalog::new(auth)`, `with_source(CatalogSource)`, `guest_available()`, `last_source()`, `last_status()`.
- `home(&CatalogHomeParams)`, `artist(&CatalogDetailParams)`, `album(&CatalogDetailParams)`, `playlist(&CatalogDetailParams)`, `more(&CatalogMoreParams)` → `CatalogPage`.
- `CatalogSource::{Auto, Legacy, OpenApi}`; `CatalogError::{Unauthorized, NotFound, RateLimited(Option<u64>), InvalidRequest(&str), Internal(&str)}` com `code()`, `message()`, `retryable()`, `retry_after_seconds()`.
- CLI: `talune catalog-home [--limit N] [--country BR] [--locale pt-BR] [--source auto|v1|v2]`.

## 8. Verificação

- `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test -p talune-api` (82 testes, inclui mapeamento, dedupe, ordenação, imagem, seção desconhecida, cursor e erro), `cargo test --workspace` (205 testes).
- Fetch real: v1 200 com 3 seções acima; v2 `HOME_FREE` 200 com 0 seções (módulos sem itens inline); `track` de controle OK.

## 9. Limitações do guest

- Sem `client_secret`, não há guest: `catalog.*` sem sessão responde `unauthorized`.
- `client_credentials` não serve para playback (401/6004); guest é só catálogo.
- Home guest real ainda não medida sem segredo; com sessão de usuário a home vem sem `popular_artists` nesta amostra.
- `similar_artists`, capa não quadrada, `catalog.mix`/`video`, offline e `requires_session` sinalizado ficam fora desta fatia.

## 10. Decisões em aberto

1. Fonte de `popular_artists` sem login: usar módulo de artistas da home gratuita quando existir; sem módulo, omitir. Recomendação: não curar lista local nem inventar endpoint; medir home guest com segredo antes de prometer a seção.
2. N+1 da v2 (`/dynamicModules/{id}/relationships/items` por módulo): implementar só se o legado falhar de forma persistente. Recomendação: manter v1 como primário enquanto responder 200.
3. `similar_artists`: só implementar com endpoint confirmado em captura ou OAS v1. Recomendação: continuar omitindo.
4. `seed` estável por sessão do cliente: hoje só ecoado. Recomendação: o engine guardar `seed` e reenviar; ordenação estável avaliada na v1.7.
5. `requires_session` sinalizado vs omitido: hoje omitido. Recomendação: sinalizar quando o produto quiser convite de login no lugar certo.
