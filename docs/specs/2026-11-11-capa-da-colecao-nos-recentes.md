# Capa da coleção nos Recentes

Data: 2026-11-11. Repo: `talune-core` (branch `release/v1`). Wire: 1.23, sem
mudança de contrato. Base: `2026-11-09-recents-by-origin.md` (§8) e
`2026-11-11-metadado-da-faixa-no-track-started.md` (§3). Skills:
`spec-driven-development`, `rust-testing`.

## 1. Problema

Em "Tocados recentemente", um Daily Mix aparecia com a capa da faixa 1 e não
com a capa do mix. O agregado `recent_origins` gravava o `image_id` do
`track.started`, que é metadado da faixa (álbum da faixa), para qualquer
origem. Para `album` isso coincide com a capa da origem; para `playlist` (mix
incluído, que viaja como `playlist` com `subtype = "mix"`) não.

## 2. De onde vem a capa do mix

- A origem de um mix já chega ao core completa: `QueueSource { kind:
  "playlist", item_type: "playlist", item_id: <id do mix> }`. A identidade
  não é o problema.
- `client.track` não ajuda: devolve só o álbum da faixa.
- O core já recebe a capa da coleção. `catalog.playlist`, `catalog.home`,
  `catalog.more`, `collection.mixes` e as demais páginas do catálogo devolvem
  `CatalogItem.image_id` do mix, id público ou ticket `t:` (`mix_image` em
  `talune-api/src/catalog.rs`). Tocar um mix passa por `catalog.playlist` (para
  obter as faixas) antes do `play`, no mesmo processo, exceto onde o §6.3
  lista o contrário.
- Decisão: `Dispatcher` memoriza `(playlist, id) → image_id` ao devolver cada
  página do catálogo (`CollectionCovers`, `catalog::dispatch_remembering`).
  Nenhuma chamada de rede nova.
- Descartados: buscar a coleção a cada `track.started` (rede por origem, e a
  falha deixaria o bug) e carregar `image_id` no `QueueSource` (mudança de
  contrato; o cliente passaria a decidir a capa, contra R1, e o ticket
  expiraria no meio da fila).

## 3. Regra no core

- Só `kind == "playlist"`. `album`, `artist` e as demais origens seguem com a
  capa da faixa, como antes.
- `PlayOrigin.image_id` é a capa da coleção quando memorizada e válida (id
  público ou ticket ainda resolvível). `PlayOrigin.fallback_image_id` é a capa
  da faixa.
- Precedência no upsert de `recent_origins.image_id`: capa da coleção nova,
  depois a já gravada, depois a capa da faixa. Assim:
  - mix sem capa conhecida cai na capa da faixa;
  - capa da coleção que chega depois substitui a da faixa gravada antes;
  - capa da faixa nunca substitui a capa da coleção já gravada, nem no toque
    (`track.started`) nem na execução contada (`track.ended`).
- A memória é em processo, FIFO de 512 entradas, só itens `playlist` com
  `image_id` não vazio. Nada é gravado em disco além do `image_id` já previsto
  pelo schema 6.
- Leitura: `library.recents` omite `image_id` quando é ticket `t:` que o
  registro não resolve mais (TTL de 30 min ou reinício). A UI mostra o glifo
  (R8). Id público nunca é omitido.
- Sem URL assinada: só id público ou ticket opaco, como no resto do contrato.

## 4. Limites

- Ticket expira. Mix cuja única capa é assinada (ticket) mostra a capa certa
  enquanto o ticket vive; depois de 30 min sem nova página do catálogo, ou
  após reinício, a linha mostra o glifo até o mix ser tocado de novo ou a
  página dele ser carregada. Capa com id público é durável.
- Fila restaurada no boot e retomada sem passar pelo catálogo não tem capa
  memorizada: grava a capa da faixa (fallback) e corrige quando a capa da
  coleção aparecer.
- Linhas já gravadas com a capa da faixa se corrigem sozinhas na próxima vez
  que a capa da coleção for conhecida.
- `subtitle` e `owner` da origem `playlist` ainda vêm do artista da faixa.
  Mesmo buraco, fora desta entrega.
- `artist` tem buraco análogo (capa do álbum da faixa em vez da foto do
  artista). Fora desta entrega.

## 5. Testes

`talune-library` (`src/lib.rs`):

- `collection_cover_wins_over_the_track_cover_fallback`
- `track_cover_fills_only_an_unknown_collection_cover`
- `collection_cover_replaces_a_stored_track_cover`
- `track_cover_never_replaces_a_stored_collection_cover`

`talune-engine-dispatch`:

- `covers.rs`: memoriza detalhe e seção, ignora item sem capa e outros tipos,
  a última página vence, ticket vivo serve e ticket desconhecido não, FIFO.
- `catalog.rs`: `catalog_pages_feed_the_collection_covers` (página do
  catálogo alimenta a memória; erro de parâmetro não) e
  `collection_feed_feeds_the_collection_covers` (§6.2).
- `tests/dispatch.rs`: mix com capa própria grava a capa do mix; mix sem capa
  grava a da faixa; capa aprendida depois substitui a da faixa e sobrevive à
  execução contada; álbum de mesmo id não é afetado; `library.recents` mantém
  ticket vivo e omite ticket morto.

Testes do §6: `talune-api` (`catalog.rs`) com `Catalog` real e servidor local:
`mix_card_and_detail_page_share_the_same_collection_key_in_both_hex_cases`,
`playlist_card_and_detail_page_share_the_same_collection_key_for_uuid_ids`,
`mix_detail_without_header_image_reports_the_first_track_cover_as_its_own`.
`covers.rs`: `a_detail_page_does_not_replace_the_list_cover_with_its_first_track_cover`
(mix hex minúsculo, hex maiúsculo e uuid),
`a_detail_page_whose_cover_is_a_track_cover_remembers_nothing`,
`a_detail_page_with_its_own_cover_replaces_the_list_cover`,
`remembers_the_covers_of_playlist_entries_in_a_collection_feed`.
`tests/dispatch.rs`:
`opening_the_mix_detail_after_the_list_keeps_the_list_cover_in_the_recents`.

Não validado: app com sessão e TIDAL reais.

## 6. Revisão: o mix seguia com a capa da faixa 1

Hipótese testada: divergência de chave entre `covers.remember` e `play_origin`.

### 6.1 Os dois ids

- Chave de leitura (`play_origin`): `(playlist, QueueSource.item_id)`. A UI
  preenche `item_id` com o `id` do cartão ou da página aberta
  (`origemDaColecao`) e o mesmo valor vai a `catalog.playlist`; o core guarda
  o `QueueSource` sem alterá-lo.
- Chave de escrita, cartão (`mix_list`, `collection.mixes`, home, feed):
  `item_from_v1("MIX", ..)` usa `id_string`, ou seja, o campo `id` (string ou
  inteiro) e só na falta dele o `uuid`. Mix: 30 caracteres hex, exemplo
  `016415b1665217ceed218a8b0799db`. Playlist comum: uuid com hífens, exemplo
  `55b2c563-a238-4ebf-9a45-284fd5fbfa53`.
- Chave de escrita, detalhe: para mix (`is_mix_id`: 30 hex, maiúscula ou
  minúscula), `normalize_mix_page` copia o id pedido para `page.item.id`, não
  lê o `uuid`; para playlist comum, `playlist_v1_inner` usa `id_string`, que é
  o `uuid`.
- Resultado: os formatos não divergem. Testes de regressão cobrem hex
  minúsculo, hex maiúsculo e uuid, de ponta a ponta com `Catalog` real. Nada
  foi normalizado, porque não havia o que normalizar.

### 6.2 Causa real

Sem imagem utilizável no `MIX_HEADER`, `normalize_mix_page` preenche
`item.image_id` com a capa da primeira faixa que tenha capa (comportamento
intencional do cabeçalho do detalhe, travado em
`mix_page_builds_the_header_from_tracks_and_public_images`). `remember` tratava
esse valor como capa da coleção e, por a última página vencer, sobrescrevia a
capa real aprendida no cartão. O recente voltava a gravar a capa da faixa 1,
dessa vez pelo caminho da coleção, e o fallback do §3 não corrigia.

- `remember` ignora o `image_id` do item de cabeçalho quando ele é igual ao
  `image_id` de alguma faixa da mesma página. O cabeçalho do detalhe segue
  intacto para a UI; só a memória deixa de adotá-lo.
- Detalhe com capa própria (diferente de toda capa de faixa) continua
  substituindo a do cartão.
- `collection.feed` não alimentava a memória, e o feed traz mixes novos
  (`ACTIVITY_NEW_MIX`). `CollectionCovers::remember_feed` e
  `catalog::feed_remembering` fecham a lacuna.
- Limite do critério: é inferência pelo valor, não por proveniência, porque o
  contrato não diz de onde veio o `image_id`. Colisão entre a capa real de uma
  playlist e a capa de uma de suas faixas só faz a memória não guardar a capa,
  que então cai na capa da faixa, igual ao comportamento anterior.
- Sem cartão visto na sessão e sem capa própria no cabeçalho, não há capa de
  coleção conhecida e o recente grava a capa da faixa. Corrige quando o mix
  aparecer em lista ou feed, ou quando o cabeçalho trouxer capa.
- Busca (`search`) e `catalog.albumCredits` não alimentam a memória. Tocar da
  busca passa por `catalog.playlist`.

### 6.3 Caminhos de reprodução (cliente)

Lidos no código, não executados no app:

- Passam por `catalog.playlist` antes do `play`: `Mixes`, `Feed`, `Explore`,
  `Search` e `Detail` (cartões e botão de tocar da página).
- `Home` (cartões, hero "Continuar" com o último ouvido e hero de destaque)
  não tem ramo `playlist` em `tocarCartao`: playlist e mix caem em
  `catalog.album(id)`. Pelo código, o álbum não existe para esse id, o `catch`
  abre o `Detail`, que carrega `catalog.playlist`, e o play acontece dali. Se
  `catalog.album` algum dia respondesse, tocaria faixas de outra coleção.
  Registrado, não alterado nesta entrega.
- A memória é por processo. Linha antiga sem capa só se corrige ao tocar de
  novo com a capa da coleção conhecida na sessão (cartão, feed ou detalhe com
  capa própria carregados).
