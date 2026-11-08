# Spec: Conteúdo de mídia do TIDAL para a UI

Data: 2026-11-08. Repo: `talune-core`. Status: proposta, sem código.
Origem: fuçada direta em `labs/refs`, `labs/protocol-specs`, `labs/UI-Official`,
`labs/docs/tidalfast-blueprint`, `labs/docs/animated-covers.md` e no código atual
de `talune-api` e `talune-protocol`. Nenhum código de terceiro copiado. Nenhum
segredo, token ou URL assinada neste documento.

## Scope Check

Pedido único: inventariar rotas e assets de mídia não-musical para desenhar a
UI. Um consumidor (`talune-client`), um dono de normalização (`talune-core`),
um dono de contrato (`talune-protocol`). Sem split em múltiplas specs.

```
ASSUMPTIONS:
1. Foco é display asset, não playback. Playback continua em ADR 0018 e specs tidal/playback-v1|v2.
2. v1 legado segue primário para catálogo; v2/openapi cobre o que a v1 não entrega.
3. UI só encena; regra e normalização moram no core (R1, R2, R6, R7 do ADR 0005 da raiz).
4. Sem URL assinada no fio; image_id opaco + ImageTemplate.
```

## Objective

Entregar ao cliente Svelte 5 + Tauri 2 tudo que o TIDAL dá para montar home,
busca, álbum, artista, playlist, mix, vídeo, perfil, biblioteca, now-playing,
fila e player bar: capas, fotos, capa animada, thumbnails, títulos, bylines,
descrições, bio, review, créditos, letras, metadados, prateleiras, rádio e
similares. Sucesso é a UI não precisar inventar endpoint, campo ou tamanho.

## Tech Stack

Rust no core, contrato em `talune-protocol`, UI Svelte 5 sobre Tauri 2.
Hosts: `https://api.tidal.com/v1`, `https://api.tidal.com/v2`,
`https://openapi.tidal.com/v2`, imagens em `https://resources.tidal.com`.

## Commands

```powershell
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo test -p talune-api
```

## Project Structure

```text
talune-core/crates/talune-api/src/catalog.rs  normalização v1 e v2, image_id, descrição, cursor
talune-core/crates/talune-api/src/v1.rs        track, album, artist, lyrics, radio, mix, search, favorites
talune-core/crates/talune-api/src/v2.rs        search, user, track, album providers
talune-core/crates/talune-api/src/search.rs    rank, correção, SearchEntry
talune-protocol/src/lib.rs                     CatalogItem, CatalogSection, CatalogPage, ImageTemplate, TrackDetail
talune-protocol/schema/v1/                     message.schema.json por método
talune-protocol/fixtures/                      responses e requests por método
talune-client/src/                             shell, rotas, composition root
```

## Code Style

Tipos do protocolo trafegam com `Option` e omissão de vazio. Normalização
tolera forma ausente e degrada para campo vazio, nunca derruba a página.

```rust
item.image_id = field_image(value, &["cover"]);
item.description = text(value, "bio").map(|body| clean_description(&body));
```

## Testing Strategy

`cargo test -p talune-api` com fixtures sintéticas. Cobrir mapeamento por
entidade, recusa de URL assinada e host estranho, `videoCover` ausente e
inválido, bio com markup, dedupe, ordenação, cursor e erro tipado. Nenhum
teste com token ou id real de catálogo.

## Boundaries

Always: normalizar no core, expor `image_id` opaco e template, recusar URL
assinada, erro tipado, teste por entidade.
Ask first: estender `CatalogItem` ou `TrackDetail` no protocolo, mudar
template de imagem, adicionar método de catálogo.
Never: devolver URL assinada, copiar código de `labs/refs`, pôr regra de UI
no core, abrir device ou janela no core, implementar DRM ou decifra,
prometer bio, review ou similar quando a fonte responde 404.

## 1. Hosts e parâmetros globais

| Host | Uso de mídia |
| --- | --- |
| `https://api.tidal.com/v1` | catálogo v1, detalhe, bio, review, créditos, letras, vídeos, search, mixes |
| `https://api.tidal.com/v2` | `search/`, `suggestions/`, `pages/*`, `favorites/mixes`, feed e uploads |
| `https://openapi.tidal.com/v2` | `credits`, `lyrics`, relationships JSON:API, `similarArtists`, `suggestedVideos` |
| `https://resources.tidal.com/images` | capas e fotos via UUID |
| `https://resources.tidal.com/videos` | capa animada via UUID |

Parâmetros globais v1: `countryCode`, `locale`, `deviceType=BROWSER`,
`limit` e `offset`, `order=INDEX|DATE`. Evidência de base em
`labs/refs/tomkoid__tidlers/src/urls.rs`, `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs`
e `labs/refs/phayes__tidalrs/src/lib.rs`.

## 2. Rotas v1 de mídia

| Rota | Asset para UI |
| --- | --- |
| `GET albums/{id}/` | título, versão, `cover`, `releaseDate`, `numberOfTracks`, `type`, `artist/artists[]` com `picture`, `popularity`, `copyright`, `upc`, `url`, `audioQuality`, `mediaMetadata.tags`, `videoCover`, `explicit`, `upload` |
| `GET albums/{id}/items` | faixas do álbum com posição de disco e faixa |
| `GET albums/{id}/credits?includeContributors=true` | papéis do release |
| `GET albums/{id}/review` | review `{text, source}` |
| `GET albums/{id}/items/credits` | por faixa `{items[{item, credits}], totalNumberOfItems}`, vídeo no meio é ignorado |
| `GET artists/{id}` | nome, `picture`, `selectedAlbumCoverFallback`, `popularity`, `url`, `mixes` |
| `GET artists/{id}/bio` | bio `{text, source}` com markup `wimpLink` |
| `GET artists/{id}/links` | links externos do artista |
| `GET artists/{id}/toptracks` | top tracks, única faixa de artista que o core já consome hoje |
| `GET artists/{id}/albums` | discografia para Albums, EPs, Singles, Compilations, AppearsOn |
| `GET artists/{id}/videos` | vídeos do artista com `limit` e `offset` |
| `GET artists/{id}/similar` | similares v1 |
| `GET artists/{id}/mix` | id do mix do artista quando existe |
| `GET artists/{id}/radio` | rádio de artista, lista de faixas |
| `GET tracks/{id}/` | título, versão, duração, `explicit`, `trackNumber`, `volumeNumber`, `isrc`, `popularity`, `allowStreaming`, `streamReady`, `artist/artists[]`, `album` aninhado, `url`, `audioQuality`, `mediaMetadata.tags`, `audioAnalysisAttributes` ou `bpm/key/keyScale`, `copyright`, `streamStartDate` |
| `GET tracks/{id}/mix` | id do mix da faixa |
| `GET tracks/{id}/radio` | rádio de faixa, único rádio que o core implementa hoje |
| `GET tracks/{id}/lyrics` | letras v1 texto e LRC quando há |
| `GET tracks/{id}/credits?includeContributors=true` | `[{type, contributors[{id, name}]}]` |
| `GET videos/{id}/` | `id`, `title`, `duration`, `imageId`, `artist/artists[]`, `explicit`, `releaseDate` |
| `GET search?query=&limit=&includeContributors&includeDidYouMean&includeUserPlaylists` | busca v1 por tipos, com `topHit` |
| `GET search/top-hits?query=&types=ARTISTS,ALBUMS,TRACKS,VIDEOS,PLAYLISTS` | top hits rankeados |
| `GET suggestions?query=` e `GET search/autocomplete` | sugestões e hits diretos |
| `GET mixes/{id}/items` | faixas do mix em forma alternativa a `pages/mix` |
| `GET playlists/{id}/`, `GET playlists/{id}/items?limit&offset&order=INDEX` | header e faixas com slots e gaps preservados |
| `GET playlists/{id}/recommendations/items` | recomendações de playlist |
| `GET users/{id}/favorites/tracks|albums|artists|playlists|videos` | biblioteca do usuário |
| `GET users/{id}/favorites/ids` | presença em coleção |
| `GET users/{id}/blocks/tracks|artists` | bloqueios |
| `GET users/{id}/subscription`, `GET sessions`, `GET users/{id}` | tier, sessão, perfil para header e gate de letras e créditos |

Implementado hoje no core: `track`, `album`, `album_tracks`,
`artist_top_tracks`, `playlist_tracks`, `track_radio`, `mixes`, `mix_tracks`,
`lyrics`, `search_tracks`, `search_all`, `autocomplete`, `favorites`.
Gaps v1: `artists/{id}` cheio, `artists/{id}/videos|radio|mix|similar|bio|links`,
`tracks/{id}/mix|credits`, `albums/{id}/credits|items/credits|review`,
`videos/{id}`, `playlists/{id}/recommendations`, `tracks?filter[owners.id]`.

## 3. Rotas v2 e openapi de mídia

| Rota | Asset para UI |
| --- | --- |
| `GET v2/search/?query=&types=ARTISTS,ALBUMS,TRACKS,VIDEOS,PLAYLISTS,UPLOADS` | top results, gêneros `{title, apiPath}`, vídeos, uploads |
| `GET v2/suggestions/?query=&explicit=true&hybrid=true` | `{suggestions[{query, highlights}], directHits[{type, value}]}` |
| `GET openapi/tracks/{id}/relationships/lyrics?include=lyrics` | lyrics openapi `attributes{lrcText, text, provider{MUSIXMATCH}, technicalStatus, direction}` |
| `GET openapi/videos/{id}/relationships/suggestedVideos` | vídeos similares, fallback para vídeos do artista |
| `GET openapi/artists/{id}`, `artists/{id}/relationships/similarArtists?include=similarArtists.profileArt` | artista e similares com arte |
| `GET openapi/credits`, `GET openapi/lyrics/{id}` | recursos JSON:API de créditos e letras |
| `GET openapi/albums/{id}` e relationships `albumStatistics, artists, coverArt, genres, items, owners, priceConfig, providers, similarAlbums, suggestedCoverArts, usageRules` | metadado rico de álbum |
| `GET openapi/artists/{id}` e relationships `albums, biography, followers, following, owners, profileArt, radio, roles, similarArtists, trackProviders, tracks, videos` | metadado rico de artista |
| `GET openapi/tracks/{id}` e relationships `albums, artists, credits, genres, lyrics, metadataStatus, owners, radio, replacement, shares, similarTracks, suggestedTracks, trackStatistics` | metadado rico de faixa |
| `GET openapi/playlists/{id}` e relationships `coverArt, items, ownerProfiles, owners` | metadado rico de playlist |
| `GET home/feed/static|editorial|uploads` | feeds da home com cursor, `deviceType=BROWSER`, `platform=WEB` |
| `GET feed/activities` | lançamentos e mixes mensais |
| `GET favorites/mixes` | mixes favoritados |
| `GET tidal/v2 uploads?filter[owners.id]` | uploads de independentes |
| `GET pages/mix?mixId={id}` | detalhe de mix `MIX_HEADER.mix` + `TRACK_LIST` |
| `GET pages/home|for_you|staff_picks|explore|genre_*|new|top|videos|hires` | prateleiras na ordem do servidor |
| `GET pages/artist?artistId={id}` | módulos Playlists e Credits do artista |
| `GET pages/album?albumId={id}` | shelves sob o rodapé do álbum |
| `GET pages/data/...`, `pages/single-module-page...`, `GET v2/...` | view-all de módulo e página de dados |

## 4. Imagens

Montagem sem segredo, `-` vira `/`:

```text
https://resources.tidal.com/images/{uuid com /}/{W}x{H}.jpg
https://resources.tidal.com/videos/{uuid com /}/{S}x{S}.mp4
```

| Dono | Campo | Tamanhos servidos |
| --- | --- | --- |
| Álbum | `cover` | 80, 160, 320, 640, 1280 |
| Artista | `picture`, fallback `selectedAlbumCoverFallback` | 160, 320, 480, 750 |
| Playlist | `squareImage`, fallback `image` largo | quadrada 160, 320, 480, 640, 750, 1080; larga 160x107, 480x320, 750x500, 1080x720 |
| Vídeo | `imageId` | 160x107, 320x214, 480x320, 750x500 |
| Mix | `images`, `mixImages[]`, `detailImages`, `imageLinks[].href`, `graphic.images[]` | qualquer proporção pública, maior primeiro, `dummy` ignorado |

Contrato atual `talune-protocol/src/lib.rs`: `CatalogItem.image_id` opaco e
`CatalogPage.images` (`ImageTemplate {url, sizes}`) por página. Home usa
`[160, 320]`, artista `[160, 320, 480, 750]`, álbum `[80, 160, 320, 640, 1280]`,
playlist `[160, 320, 480, 640, 750, 1080]`. Seleção pede o menor tamanho que
cobre o desenho e cai para o maior quando nenhum cobre. Só host exato, sem
query, sem fragmento, sem userinfo. URL assinada ou fora do host é descartada
e o item fica sem `image_id`. Mix da home sem imagem pública usa placeholder
com iniciais; detalhe deriva da primeira faixa. Gap e proposta de ticket em 13.3.

## 5. Capa animada

Campo `videoCover` do álbum v1, UUID. MP4 progressivo quadrado, H.264, sem
áudio, cerca de 10 s, 24 fps. Parte do catálogo tem, parte não tem. Pedir
sempre 1280 e cair em 1080, 750, 640, 320. Onde usar: header do álbum e
player em tela cheia. Mini player fica estático. Loop mudo, fade de 200 a
300 ms no primeiro frame, pausa quando a view sai da tela, app perde foco,
economia de energia ou `reduzir movimento`, fallback para a capa estática em
qualquer erro. Cache em disco por UUID com a resolução máxima, sem guardar
todas as variantes. Evidência de formato e uso em
`labs/docs/animated-covers.md`.

## 6. Texto longo

Limpeza única no core: remove markup `<...>`, colapsa espaços e limita a
2000 caracteres. Fonte por entidade: playlist usa `description`, artista usa
`bio` ou `biography`, álbum usa título com versão e review via
`album_review`. Bio chega com `<br/>` e links
`[wimpLink artistId="123"]Nome[/wimpLink]` e `albumId="456"`. Exibir em
parágrafos, com links que abrem artista e álbum. Review tem o mesmo shape
`{text, source}` com fonte `TiVo` ou `Wikipedia` quando o TIDAL nomeia. Sem
texto, sem seção. Sem inventar review. `genre` segue fora de escopo.

## 7. Créditos

Lista da faixa em `tracks/{id}/credits`, do release em
`albums/{id}/credits` e por faixa em `albums/{id}/items/credits`. Forma:
papéis `[{role, contributors[{id, name}]}]`, mais ano e linha de selo no
now-playing. Papéis `Lyricist`, `Composer`, `Producer`, `Label`,
`Additional credits`. Nomes com id abrem artista. UI: aba `Credits` no
now-playing com papéis, ano e `℗`; página de créditos do álbum com abas
`Credits` por faixa e `Info` com review e papéis do release. Restrição de
tier exibe convite de assinatura em vez de erro genérico.

## 8. Letras

Fontes: `tracks/{id}/lyrics` e
`tracks/{id}/relationships/lyrics?include=lyrics`. Forma: `lyrics` em texto,
`subtitles` em LRC, `isRightToLeft` e provedor, com
`Lyrics provided by Musixmatch` quando oficial e
`Automatically transcribed` quando gerada. Estados: `Transcription in
progress`, erro de transcrição com retry, edição por linha, `Sync Lyrics`
para voltar ao follow, instrumental com banda tocando, `Upgrade your
subscription to view lyrics` quando bloqueado. Painel lateral segue a faixa
e fullscreen usa o mesmo conteúdo. Linha cantada em destaque, demais
apagadas, scroll automático, sem karaoke por palavra.

## 9. Vídeos

`videos/{id}` entrega `id`, `title`, `duration`, `imageId`, `artist` e
`artists[]`, `explicit`, `releaseDate`. Como linha de fila vira
`tidal:video:{id}` com a thumbnail no lugar da capa do álbum. Similares via
`suggestedVideos` com `thumbnailArt` e `artists`, fallback para vídeos do
artista. Grade 16:9 com mínimo de 260 e texto de 62 para título e artista.
Página cheia e PiP no player. Menu com coleção, fila e abrir site. HLS do
vídeo é só stream, sem asset extra de UI.

## 10. Perfis, biblioteca, feed, mixes, rádio e similares

Perfil e usuário: `id`, `name`, `picture` ou `profileImage`, `followers`,
`following`, `playlists` públicas, `artistId` quando a conta publica como
artista. Foto 240, 160 em página estreita, redonda. Rota `profile:{id}`.
Biblioteca: abas Albums, Artists, Playlists, Tracks, Videos e Mixes, com
grade, retrato para artista e 16:9 para vídeo. Feed: lançamentos por artista
seguido e mixes mensais. Mix: `id`, `title`, `subTitle`, `mixType`,
`titleColor`, hero com cor do TIDAL. Rádio: `kind=Radio`, byline `based on`
com link da seed, seed por `station_uri` e `uri_kind`. Similar de artista
via `similarArtists` com `profileArt`.

## 11. Prateleiras, módulos, busca e view-all

`pages/*` devolve `rows[].modules[]` com `type`, `title`, `subtitle`,
`pagedList {items, dataApiPath, offset, totalNumberOfItems}`, `graphic` e
`images`. Tipos: `ALBUM_LIST`, `ARTIST_LIST`, `PLAYLIST_LIST`, `MIX_LIST`,
`TRACK_LIST`, `VIDEO_LIST`, `MIXED_TYPES_LIST`, `SHORTCUT_LIST`,
`PAGE_LINKS`, `PAGE_LINKS_CLOUD`, `MAGAZINE`. Layouts: `GRID`, `LIST`,
`SHORTCUT` e `COMPACT` via `COMPACT_GRID_CARD`. View-all abre
`pages/data/...`, `single-module-page...` ou `v2/...`. Dedupe por
`(type, id)` dentro da seção, teto de 24 seções na home, `limit` fatia itens
por seção e nunca módulos. Cursor opaco em base64url com `path`, `id`,
`section`, `kind`, `title`, `offset`, `country` e `locale`.
Busca v1 com `includeContributors=true`, busca v2 com top hits rankeados,
gêneros, vídeos e uploads, sugestões com spans de highlight e hits diretos.

## 12. Telas e assets

| Tela | Assets | Fallback e vazio |
| --- | --- | --- |
| Home `/` e Explore | capa quadrada, avatar redondo, promo larga, vídeo 16:9, saudação | módulos vazios somem, `pending` com skeleton, pills de 3 skeletons |
| Busca `/search` | capa quadrada, artista redondo, grade 16:9, selos `E` e IA, meta de ano | mantém anteriores ao digitar, inicial lista o que dá para buscar, sem resultado e sem rádio com copy própria |
| Álbum `/album/:id` | `cover` mais `videoCover`, selo de qualidade, review, créditos | estática até o primeiro frame, mini sempre estático, falha volta para estática |
| Artista `/artist/:id` | foto, bio com links, seguidores, TopTracks, discografia, playlists, vídeos, créditos, similares | preview conhecido antes do dado, skeleton de página, perfil vazio e bloqueio com copy própria |
| Playlist `/playlist/:uuid` | capa, avatar do dono, meta `N TRACKS (M:SS)`, selo | preserva slots e gaps, placeholder com iniciais |
| Mix `/mix/:id` e rádio | hero com `title_color`, faixas, byline `based on` | selo fora do hero genérico segue pendente, sem rádio com copy própria |
| Vídeo `/video/:id` | thumbnail 16:9, `video-badge` | placeholder próprio, abrir externo em `listen.tidal.com/video/{id}` |
| Perfil `/u` e biblioteca | foto 240 e 160, seguidores, playlists | perfil vazio, coleção vazia e offline com copy própria |
| Now-playing, fila e barra | capa 84, seek, abas `Lyrics` e `Credits`, pill de qualidade, capa 682 com aba | nada tocando, fila vazia, upgrade para letras e créditos, erro de rede, pausa em outro device |

Medidas e copies exatas vivem em `labs/UI-Official/screens`, `labs/UI-Official/components.md`,
`labs/UI-Official/navigation.md` e `labs/docs/tidalfast-blueprint`.

## 13. Temos vs falta — protocolo e core

Sim, a fuçada foi além do protocolo. Abaixo o que já existe e o que ainda não existe, separado por camada.

### 13.1 Protocolo — `talune-protocol/src/lib.rs` e `schema/v1/message.schema.json`

Temos hoje: `CatalogItem {type, id, title, subtitle, image_id, duration_ms, explicit, available, quality, quality_tier, subtype, release_date, item_count, track_number, volume_number, artist_id, album_id, followers, description}`, `CatalogSection {id, kind, title, items, subtitle, layout, next_cursor, total, requires_session}`, `CatalogPage {sections, item, audience, country, locale, seed, ttl_seconds, images}`, `ImageTemplate {url, sizes}` com `pick_size` e `url_for` que recusa `://`, `TrackDetail {id, title, artist, album, artist_id, album_id, artists[{id, name}], image_id, duration_ms, images, qualities}`, `item_types` com 4 valores (`artist`, `album`, `playlist`, `track`), `section_kinds` com 14 valores, `SearchParams`, `SearchFilters`, `searchEntry {kind, id, title, subtitle, popularity}`, `lyricsResult` aberto.

Falta no protocolo: tipo `video` em `item_types`; `SearchEntry.image_id` para capa no resultado de busca; `TrackDetail` sem `explicit`, `track_number`, `volume_number`, `release_date`, `label`, `genre`, `isrc`; créditos tipados (`role`, `contributors`); review com fonte (`{text, source}`); bio com links; `videoCover`; thumbnail 16:9 de vídeo; `titleColor`; avatar do dono; `popularity`, `upc`, `copyright`, `externalUrls`, `audioAnalysis`, `qualityTags`; `similarArtists` e `suggestedVideos`; LRC com `isRightToLeft` e provedor; `owner`, `privacy`, `updated_at` e `covers[]` de playlist; flags `is_favorite`, `is_downloaded` e `added_at` em item de biblioteca; `section_kinds` de vídeos, mixes e relacionados; `section_layouts` de `hero`, `carousel` e `banner`.

### 13.2 Core — `talune-core/crates/talune-api/src`

Temos hoje em `v1.rs`: `search_tracks`, `search_all`, `autocomplete`, `favorite_tracks|albums|artists|playlists`, `album_tracks`, `artist_top_tracks`, `playlist_tracks`, `track_radio`, `mixes`, `mix_tracks`, `lyrics`, `track`, `album`. Em `catalog.rs`: `home`, `artist` via `artists/{id}` mais `toptracks` e `albums`, `album` via `albums/{id}` mais `tracks`, `playlist` via `playlists/{id}` mais `tracks` e `pages/mix?mixId=` para mix de 30 hex, `more` só para `albums/{id}/tracks`, `playlists/{id}/tracks` e `pages/data/...`. Imagem via `cover`, `picture` com fallback `selectedAlbumCoverFallback`, `squareImage|imageId|cover`, `mix_image` com `images|detailImages|mixImages|imageLinks.href|graphic.images`, `description` só de artista via `bio|biography` com limpeza e teto de 2000.

Falta no core: `artists/{id}/videos|radio|mix|similar|bio|links`, `tracks/{id}/mix|credits`, `albums/{id}/credits|items/credits|review`, `videos/{id}`, `playlists/{id}/recommendations`, `tracks?filter[owners.id]`, `users/.../favorites/videos|ids`, `blocks`, `subscription|sessions`, `artists/{id}` cheio fora de top tracks, relationships openapi de letras, similares e vídeos, e todo o bloco v2 `home/feed`, `search/`, `suggestions/`, `feed/activities` fora do feed da home.

Nenhum gap vira campo inventado. O que a fonte não entrega vira seção omitida. Mapa de capacidade em `project-map.json`: `tidal_v1` e `tidal_v2` seguem donos da busca no core; UI de busca já tem `catalog_search_ui` no cliente.

### 13.3 Gap: capa de mix e rádio vem como URL pronta e assinada

Causa de mix, rádio e daily sem capa na home e na coleção. Mix não tem UUID
construível. A fonte entrega URL pronta e o core a descarta:

| Forma | Campo | Nominal |
| --- | --- | --- |
| v1 | `images.{SMALL,MEDIUM,LARGE}.url` | 320, 640, 1500, quadrada |
| v2 | `mixImages[].url`, `detailMixImages[].url` | por item |
| favorites | `images` mais `titleTextInfo` | por item |

Na prática a URL é `images.tidal.com/0/...?token=<assinatura>`. Regra da fonte:
pegar a URL como está, nunca montar, e chavear cache pela URL inteira.

Hoje `image_id_with_ratio` (`catalog.rs:1056-1089`) recusa host diferente de
`resources.tidal.com`, query e fragmento. `mix_image` (`catalog.rs:1428`) passa
por `image_map`, `image_array`, `image_links` e `graphic_images`, todos via
`any_ratio_image_id`, então a URL assinada vira `None`. Sobra `graphic` com
`dummy` ou nada, e a UI mostra placeholder com iniciais. O detalhe escapa
porque deriva da primeira faixa (`catalog.rs:1543`). `mixImages` já é lido;
`detailMixImages` e `titleTextInfo` não.

Não basta aceitar a URL: o core não devolve URL assinada (AGENTS §4.9), e o
WebView não pode receber o token (client AGENTS §5.1).

Proposta, sujeita a aprovação por estar em *Ask first*:

1. Core lê `detailMixImages` além de `mixImages`, escolhe o tamanho pelo nominal
   (até 320 small, até 640 medium, senão large) e guarda a URL só em memória do
   core, chaveada pela URL inteira.
2. O fio leva um `image_id` opaco do tipo ticket (por exemplo prefixo `t:`),
   com TTL curto, nunca a URL nem o token.
3. Os bytes saem do core: método novo no protocolo (MINOR) ou resolução do
   ticket por esquema próprio no shell, com cache em disco. A escolha entre os
   dois é a mesma decisão de CSP em aberto; com a CSP atual
   (`img-src 'self' data:`) o ticket também exige esse caminho.
4. Álbum, artista e playlist seguem com `image_id` opaco por UUID.
5. Testes: URL assinada vira ticket e nunca aparece no JSON; ticket expirado
   dá erro tipado; `detailMixImages` e `titleTextInfo` mapeados; fixtures sem
   token real.

Status: proposta. As citações da fonte (`tidal-api.md:613`,
`s4-library-endpoints.md:34,62,99-101`, `tidal-api.md:184`) vêm do acervo
`labs/` e não foram reconferidas nesta revisão; o código de `catalog.rs` foi.

## 14. Success Criteria

- Cada entidade tem rota, campo e fallback mapeados sem URL assinada.
- Imagem monta só via `image_id` e `ImageTemplate`, com tamanhos desta spec.
- `videoCover` monta só via UUID e cai para estática em qualquer falha.
- Bio e review passam pela limpeza e pelo teto, com fonte quando há.
- Créditos, letras e vídeos têm rota, forma e estado de bloqueio descritos.
- Nenhum endpoint inventado para `similar_artists`, capa não quadrada fora
  de mix e playlist larga, ou review sem fonte.
- `cargo fmt`, `clippy` e `test` verdes no core.

## 15. Open Questions

- Fonte de `popular_artists` sem login: medir home guest com segredo antes
  de prometer a seção.
- N+1 da v2 por módulo: só implementar se o legado falhar de forma
  persistente.
- `similar_artists` v1: só com endpoint confirmado em captura ou OAS.
- Seed estável de home por sessão do cliente.
- `requires_session` sinalizado contra seção omitida.
- Cache separado de home pessoal e capa animada com teto de 4 GiB ou 1000
  álbuns.

## 16. Proveniência e licença

Comportamento observado em binários oficiais e clientes de referência
externos, mais SDKs oficiais Apache-2.0. `tomkoid__tidlers`, `tidalfast` e
`phayes__tidalrs` são MIT e servem como pista de forma; `sonora`, `tidash` e
`rl-mobile` são GPL e servem só como leitura. Oficial é proprietário e serve
só como comportamento. Nada de `labs/` entra em produto, spec, commit ou
resposta como cópia. Onde divergir, valem contrato, core, mocks atuais e
ADRs.
