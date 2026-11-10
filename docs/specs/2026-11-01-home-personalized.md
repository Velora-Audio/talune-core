# Home personalizada do TIDAL no core

Data: 2026-11-01. Branch: `feat/library-query`. Código: `crates/talune-api/src/catalog.rs`, `crates/talune-cli/src/main.rs`.

## 1. Objetivo

Fazer `Catalog::home` usar a home personalizada do TIDAL quando a sessão for de usuário. O caminho atual (`pages/home`) devolve módulos editoriais genéricos, mesmo com `audience=user`. A home personalizada vem de `pages/for_you`; `pages/home` continua como base e fallback.

## 2. Evidência real (2026-11-01)

Sessão existente, país `BR`, locale `pt-BR`. Nenhum token ou URL assinada foi impresso.

| Chamada | `deviceType` | HTTP | Resultado |
| --- | --- | --- | --- |
| `pages/for_you` | `BROWSER` | 200 | 4 módulos: 2 `MIX_LIST`, 1 `ALBUM_LIST` |
| `pages/for_you` | `DESKTOP` | 200 | mesmos 4 módulos |
| `pages/my_collection_my_mixes` | `BROWSER` | 200 | 1 `MIX_LIST` com 17 mixes |
| `pages/home` | `DESKTOP` | 200 | 3 módulos editoriais |

Módulos observados em `pages/for_you`:

- `MIX_LIST` "Custom mixes", 2 itens: `My Daily Discovery`, `My New Arrivals`.
- `MIX_LIST` "Custom mixes", 6 itens visíveis de 8: `My Mix 1` a `My Mix 6`.
- `MIX_LIST` "Radio stations for you", 15 itens: rádios de artista.
- `ALBUM_LIST` "Because you listened to ...", 16 álbuns.

Cada módulo traz `id`, `title`, `pagedList.items`, `pagedList.dataApiPath`, `pagedList.offset` e `pagedList.totalNumberOfItems`. Mix traz `id`, `title`, `subTitle`, `mixType` e `images.{SMALL,MEDIUM,LARGE}.url`.

## 3. Roteamento

1. `Catalog::token` resolve a sessão como hoje. `audience=user` habilita a home personalizada; guest não chama `pages/for_you`.
2. Usuário: tentar `GET pages/for_you` com `countryCode`, `locale` e `deviceType=BROWSER`.
3. Se `BROWSER` falhar, tentar o mesmo endpoint com `deviceType=DESKTOP`. O primeiro que responder 2xx com seções não vazias vence.
4. Se `pages/for_you` falhar ou vier sem seções, tentar `GET pages/my_collection_my_mixes` com `countryCode`, `locale` e `deviceType=BROWSER`.
5. Falha das duas chamadas personalizadas não derruba a home: o core segue com `pages/home`.
6. `pages/home` é sempre consultado para usuário e guest. O `Auto` mantém o fallback v2 `dynamicPages` quando a v1 responde 404.
7. Ordem final: seções personalizadas primeiro, seções de `pages/home` depois.
8. `CatalogSource::OpenApi` (CLI `--source v2`) desliga a home personalizada para preservar a seleção explícita de fonte.

Decisão registrada: erro de rede, 401 e 429 nas chamadas personalizadas são best-effort e não substituem o erro da home base. A home base continua sendo a fonte de verdade de disponibilidade. A busca personalizada tem teto próprio de 3 s; ao estourar, a home sai só com as seções de `pages/home`. `last_status()` volta a refletir a home base.

Decisão registrada: `deviceType=BROWSER` funcionou na medição real; `DESKTOP` também respondeu 200. O core mantém `BROWSER` como primeira opção e usa `DESKTOP` só quando o primeiro falha.

## 4. Mapeamento

- Reutiliza `normalize_v1_page`, então `MIX_LIST` vira `mix_list`, `PLAYLIST_LIST` vira `playlist_list`, `ALBUM_LIST` vira `album_list`, `TRACK_LIST` vira `track_list` e tipos desconhecidos são omitidos.
- `CatalogItem` de mix usa `item_types::PLAYLIST`, com `subtype="mix"`. Motivo: o app só exibe e navega `artist`, `album`, `playlist` e `track` (`CatalogKind` em `talune-windows`); `"mix"` não é tipo do contrato e era descartado pelo app. O item aparece na home, mas abrir ainda depende da lacuna de detalhe descrita na seção 8.
- `image_id` segue a regra existente: URL `https://resources.tidal.com/images/{id}/{size}x{size}.jpg` vira id opaco; URL assinada ou fora do host é descartada. Sem imagem válida, sem `image_id`.
- O template de imagem da home continua `[160, 320]`.
- Cursor segue o formato existente: `dataApiPath` de cada módulo (`pages/data/...`) e offset. `catalog.more` continua aceitando apenas `pages/data/...`.

## 5. Dedupe e teto

- Itens: chave `(item_type, id)` no conjunto inteiro da página. O primeiro item vence, então o personalizado tem prioridade.
- Seções: chave `(kind, id)`; seção repetida é descartada.
- Seções vazias após o dedupe são omitidas.
- Teto de 12 seções por home (`MAX_HOME_SECTIONS`). Cada seção respeita `CatalogHomeParams.limit` (1..100).
- Total de itens por seção vem de `pagedList.totalNumberOfItems`; `next_cursor` só existe quando o total passa do offset consumido.

## 6. Testes

Sem rede. Fixtures sintéticas:

- `pages/for_you` com `MIX_LIST` e `PLAYLIST_LIST`, incluindo imagem válida e item repetido.
- Dedupe global de item entre seção personalizada e `pages/home`.
- Fallback para `my_collection_my_mixes` quando `for_you` falta ou vem vazio.
- Seção vazia é omitida.
- Guest nunca usa fixture de `for_you`.
- Teto de seções.
- `pages/mix` sintético: `MIX_HEADER` + `TRACK_LIST`, capa pública, capa derivada da primeira faixa e URL assinada recusada.
- Playlist sintética com `uuid`/`squareImage`; `image_id` público/assinado/ausente; fallback de playlist.

## 7. Validação real

CLI `talune catalog-home --limit 20` com a sessão existente em 2026-11-01:

- `fonte: v1 pages/home`, `http: 200`, `audiencia: user`, `pais: BR`, `locale: pt-BR`, 7 seções.
- Antes de `pages/home`: `mix_list` "Custom mixes" (2 itens, `My Daily Discovery`, `My New Arrivals`), `mix_list` "Custom mixes" (6 de 8, `My Mix 1..6`), `mix_list` "Radio stations for you" (15), `album_list` "Because you listened to ..." (16).
- Depois: `track_list` "New Tracks" (5 de 240), `album_list` "New Albums" (20 de 204), `track_list` "Spotlighted Uploads" (5 de 5).
- Itens de mix saíram como `playlist` com `subtype=mix`; nenhum token, URL assinada ou id de módulo bruto foi impresso além do `id` de seção que o cursor já usa.
- Fallback `pages/my_collection_my_mixes` não foi acionado na medição; a chamada direta do CLI `mixes` confirmou 17 mixes.
- `DESKTOP` também respondeu 200 no teste isolado, mas o caminho real usou `BROWSER`.


## 8. Limitações e decisões em aberto

- Mix aparece como `playlist` com `subtype="mix"`. Resolvido em 2026-11-01: `catalog.playlist` detecta id de 30 hex, chama `pages/mix?mixId=...` (mesma rota de `V1Client::mix_tracks`) e usa `playlists/{id}` como fallback em 404. Metadados vêm do `MIX_HEADER`; faixas, do `TRACK_LIST`.
- Capa de mix: o payload real só traz `images.{SMALL,MEDIUM,LARGE}.url` em `images.tidal.com` (URL assinada) e `graphic.images` com `dummy-placeholder`. O core não coloca URL assinada no fio; quando não há imagem pública, o detalhe deriva a capa da primeira faixa do mix. A home do Windows usa placeholder com iniciais.
- Playlist real não tem `id` no payload de `playlists/{id}`; usa `uuid`. `id_string` cai para `uuid` e a capa pública vem de `squareImage`.
- `pages/for_you` não tem contrato público versionado; é endpoint legado observado em clientes de referência externos. O core o trata como legado e mantém fallback.
- O `last_source()` continua reportando apenas a fonte da home base (`v1 pages/home` ou `v2 dynamicPages`). A origem personalizada não muda esse valor.
- `pages/my_collection_my_mixes` pode vir com título vazio; nesse caso a seção usa "Seus mixes".
- Não há cache separado para a home personalizada; o TTL da página continua 300 s.

## 9. Revisão de 2026-11-11: `for_you` logada sem `pages/home`

A ordem "pessoais primeiro, `pages/home` depois" (§3, item 7) valia quando a
home logada misturava as duas origens. Desde a revisão do feed por aba
([2026-11-07-home-feed.md](2026-11-07-home-feed.md) §4), a `for_you` logada
traz só as seções pessoais; `pages/home` segue como base do visitante e da
fonte `OpenApi`. Página pessoal vazia pinta o vazio honesto da Home, sem
fallback genérico.
