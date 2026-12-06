# Status

Data: 2026-12-06. Fase: core portátil v1.4.5 (adaptativa no resolver) na wire 1.25 para o player; áudio nativo em `talune-audio`; transporte do engine no core; cliente Svelte 5 + Tauri 2 em andamento.

## Feito

- Qualidade adaptativa ligada no resolver (2026-12-06, v1.4.5). `Meter` (throughput de bytes/s com margem 1.25) passa a ser alimentado por cada download de bytes de mídia: init/segmento DASH no `StreamSource::open_with_meter` e áudio/segmentos no `prepare_with_meter`/`fetch_audio`. Quando a tentativa falha com erro recuperável pela classificação existente (`stream_fallback` devolve `Some`) e o medidor sugere um degrau abaixo, o `open`/`open_buffered` faz UMA nova tentativa nesse degrau antes de propagar o erro. Escada de negação (`Preview`/`TierTooLow`) e erros terminais (DRM, cifra, credencial, rate limit, cancelamento) não passam pelo passo adaptativo; `load()` e refetch de seek seguem sem mudança. Metadado de manifesto não alimenta o medidor (amostra sub-KB mascararia a média). Teste novo `adaptive_retry_steps_down_after_slow_download` (download lento de bytes corrompidos em `LOSSLESS` cai para `HIGH` em tentativa única). Gate: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace` (todos verdes) e `cargo build --release` verdes. Não rodou: app com sessão e TIDAL reais, compilação Windows. Spec: `docs/specs/2026-12-06-adaptive-quality.md`.

- Shuffle por escopo fim-a-fim e shuffle de artista (2026-11-14, wire 1.24, `talune-protocol` 1.0.0 com `PROTOCOL_MINOR` 24). `play` com `scope` monta a fila a partir da base do escopo (`tracks` vazio válido); `queue.shuffle` com `scope` resolve e embaralha sempre; `queue.get` devolve `scope`; `queue.unshuffle` restaura a ordem original mantendo a faixa atual e o `scope`. Resolução no core (`crates/talune-engine-dispatch/src/scope.rs`): `tracks`/`favorites` paginam a biblioteca sem teto (acima de 20.000 faixas responde `invalid_request`); `albums` prefere o catálogo com fallback nas favoritas locais (`Library::album_track_ids` novo); `artists` prefere as favoritas locais com fallback nas top tracks do catálogo; `playlists` sempre do catálogo (sem sessão responde `unauthorized`); escolha determinística por FNV-1a; `container` fora da base responde `not_found`. Persistência: `queue_state` grava `scope` (JSON; legado `"queue"` do CLI é ignorado) e o boot restaura escolha, ordem e desfazer. Testes: 13 em `scope.rs`, 3 em `queue.rs`, 5 em `tests/dispatch.rs`, `album_track_ids` em `talune-library`, versão 24 em `talune-engine-pipe`. Specs em `docs/specs/2026-11-11-shuffle-por-contexto.md` e `2026-11-02-queue-shuffle-scope.md`. Limites: `container` é `i64`, então uuid de playlist não é endereçável (reportado como pendência); catálogo mapeia erro para os códigos existentes (`rate_limited`/`internal`, sem código `upstream` na wire); UI do cliente (toggle e ação Shuffle artista) pendente nesta branch.

- Dono da playlist por tipo (2026-11-14). Causa: `playlist_owner` devolvia `Some("TIDAL")` sempre que `creator.name` vinha vazio ou ausente, então playlists `USER` (payload real: `creator: {id}`, sem `name`) exibiam "TIDAL". Agora o nome aparado de `creator.name`/`creators[0].name` vence; sem ele, `USER`/`PUBLIC` → ausente, `ARTIST` → `promotedArtists[0].name`, `EDITORIAL` → `"TIDAL"`. `search.rs` usa a mesma função; cartão (home, busca, coleção, `more`) e detalhe passam pelo mesmo ponto. Sem endpoint de perfil no normalizador síncrono, `USER` sem nome fica sem subtítulo; resolver `creator.id` por rede segue WIP. Wire inalterada. Testes novos: 7 em `catalog.rs`, 3 em `search.rs`. Gate: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` e `cargo test` verdes. Não rodou: `cargo build --release`, app com sessão e TIDAL reais. Spec: `docs/specs/2026-10-31-catalog-guest.md` §4.
- Artista fora do subtítulo de playlist nos Recentes (2026-11-11). Causa: `play_origin` gravava `started.artist` como `subtitle` e `owner` da coleção, então playlist, mix e rádio mostravam o artista da faixa 1. Agora `kind = playlist` envia os dois ausentes; `album` e `artist` não mudam. O upsert preserva valor antigo quando o novo vem vazio, então `Library::open` roda `clear_playlist_attribution` (`UPDATE` idempotente em `recent_origins` onde `kind = 'playlist'`), sem mudar shape nem `user_version`. Wire inalterada. Testes novos: 4 em `talune-library` e 4 em `tests/dispatch.rs`. Gate: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` e `cargo test --workspace --no-fail-fast` (812 passaram) verdes; uma falha isolada e transitória em `talune-playback` (`streaming_falls_back_to_buffered_for_bts`, `No such file or directory`) passou ao rodar de novo, sem relação com a mudança. Não rodou: `cargo build --release`, app com sessão e TIDAL reais, compilação Windows. Spec: `docs/specs/2026-11-09-recents-by-origin.md` §15.
- Capa do mix nos Recentes, segunda rodada (2026-11-11). Hipótese de divergência de chave refutada por teste: cartão (`id_string`: `id`, depois `uuid`) e detalhe (`normalize_mix_page` copia o id pedido; playlist comum usa o `uuid`) dão a mesma chave em hex 30 minúsculo, hex 30 maiúsculo e uuid, e a UI usa o mesmo id no `catalog.playlist` e no `QueueSource.item_id`. Causa real: sem imagem no `MIX_HEADER`, o detalhe devolve a capa da primeira faixa como `image_id` do mix e `CollectionCovers::remember` a adotava por cima da capa do cartão. Agora a memória ignora o `image_id` do cabeçalho quando é igual ao de uma faixa da mesma página, e `collection.feed` também a alimenta (`remember_feed`, `feed_remembering`). Reproduzido em vermelho antes do fix (dispatcher gravava `alb/1`). Testes novos: 3 em `talune-api`, 5 em `covers.rs`, 1 em `catalog.rs`, 1 em `tests/dispatch.rs`. Gate: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (804 passaram) e `cargo build --release` verdes (aviso do `rust-objcopy` sem `libLLVM.dylib` é da toolchain). Não rodou: app com sessão e TIDAL reais (não se sabe se o `MIX_HEADER` real traz imagem; o teste cobre o caso sem imagem), compilação Windows. Achado fora do core: `Home.svelte` não tem ramo `playlist` em `tocarCartao` (cai em `catalog.album`); registrado na spec §6.3, não alterado. Spec: `docs/specs/2026-11-11-capa-da-colecao-nos-recentes.md` §6.

- Capa da coleção nos Recentes (2026-11-11). Causa: `recent_origins.image_id` gravava a capa da faixa (álbum da faixa 1) também para origem `playlist`, então um Daily Mix aparecia com a capa da faixa. `QueueSource` do mix já traz `item_type`/`item_id`; a capa do mix já passa pelo core nas páginas do catálogo (`catalog.playlist`, home, `collection.mixes`), então o despacho a memoriza (`CollectionCovers`, FIFO de 512, sem rede nova) e a grava como `image_id` da origem `playlist`, com a capa da faixa só como fallback (`PlayOrigin.fallback_image_id`; precedência: coleção nova, já gravada, faixa). `library.recents` omite ticket `t:` não resolvível. Sem mudança de wire nem de cliente. Testes: 4 no `talune-library`, 7 em `covers.rs`, 1 em `catalog.rs`, 5 em `tests/dispatch.rs`. Gate: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (795 passaram) e `cargo build --release` verdes (o build avisa que o `rust-objcopy` local não carrega `libLLVM.dylib`; é da toolchain, não do código). Não rodou: app com sessão e TIDAL reais, compilação Windows. Limite: mix com capa só assinada (ticket) perde a capa depois de 30 min sem nova página do catálogo ou após reinício, e a linha mostra o glifo até tocar de novo. Spec em `docs/specs/2026-11-11-capa-da-colecao-nos-recentes.md`.

- Play embaralhado explícito sem teto (2026-11-11). Trava de contrato para a correção do cliente: `play` com `shuffle: true` preserva todas as faixas enviadas — 150 entram, 150 saem embaralhadas — então a fila explícita da Coleção (base completa paginada no cliente) não é cortada. O sorteio por escopo (`queue.shuffle` com `scope`) está implementado desde 2026-11-14 (wire 1.24). Teste novo `play_with_shuffle_keeps_every_explicit_track` em `crates/talune-engine-dispatch/tests/dispatch.rs`; sem mudança de comportamento.

- Unshuffle mantém a faixa atual (2026-11-11). Causa: `QueueState::unshuffle` devolvia sempre `index: 0` e o despacho (`QUEUE_UNSHUFFLE`) chamava `player.set_queue` com 0, então desligar o shuffle com música tocando pulava para a primeira faixa. O despacho passa a faixa atual (`view.tracks[view.index]`) e o `unshuffle` devolve o índice dela na ordem original restaurada; fora da ordem, `index: 0` como antes. `player.set_queue` com o mesmo id já preservava a posição (reindexa o segmento sem `start_track`), travado por teste novo. Testes novos em `crates/talune-engine-dispatch/src/queue.rs`, `crates/talune-engine-dispatch/tests/dispatch.rs` (644 no meio do embaralhado → índice 4, próxima 645; fallback 0) e `crates/talune-player/tests/player.rs` (posição preservada, sem `TrackStarted` novo). Gate: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` e `cargo test --workspace` verdes. Não rodou: validação no app (tocar no shuffle, desligar no meio e confirmar que segue e a próxima é a sequencial).

- Metadado da faixa nos Recentes e no histórico (2026-11-11). Causa: nenhum composition root instalava `TrackMetadata` no player, então `track.started` saia sem título, artista, álbum e `image_id`; `recent_origins.image_id` ficava nulo e `play_history` gravava sem título, que `library.history` descarta. `Dispatcher::observe_player_event` completa o metadado em segundo plano por `client.track` (timeout de 5 s) e refaz o agregado de Recentes, publicando `library.recentsChanged`; sem API, runtime ou rede nada muda. Quatro testes novos em `crates/talune-engine-dispatch/tests/dispatch.rs`. Gate: `cargo fmt --all --check`, `cargo clippy -p talune-engine-dispatch --all-targets -- -D warnings` e `cargo test --workspace` verdes. Não rodou: clippy do workspace inteiro, app com sessão e TIDAL reais, e a compilação Windows. Spec em `docs/specs/2026-11-11-metadado-da-faixa-no-track-started.md`.
- Volume ao vivo em saída shared (2026-11-11). Causa: o player aplica o ganho
  ao escrever e escrevia sem limite; o anel do CoreAudio guarda 2 s, então o
  volume só era ouvido depois de esvaziar esses 2 s. `talune-player` limita o
  áudio escrito e não ouvido a `SHARED_LEAD_MS` (150 ms) em shared e pede ao
  `Source` só o espaço restante; exclusivo, bit-perfect e a taxa de envio do
  cliente (75 ms) não mudaram. Testes novos em
  `crates/talune-player/tests/player.rs` com saída falsa de anel de 2 s: antes
  da correção o avanço chegava a 16000 frames e o volume era ouvido após
  2,2 a 2,5 s; agora o avanço fica em até 1200 frames e o volume é ouvido em menos
  de 600 ms (limite do teste). Não rodou: audição no app. Spec em
  [specs/player.md](specs/player.md) §3.1.
- Faixa atual informa se está salva (2026-11-11, wire 1.23). O despacho preenche `saved` no `status` e em `track.started` a partir do espelho local (`track:{id}` em `SavedState`); ausente quando não há biblioteca ou marca, preservando o comportamento atual. `wire_event` novo no despacho, usado pelas pontes do cliente; player sem mudança de comportamento. Testes com banco temporário, sem rede. Spec em `docs/specs/2026-11-11-faixa-salva-no-status.md`.
- Ressalvas do review na release/v1 (2026-11-10). `cover_image_id` aceita
  ticket opaco `t:` (`image_limits::is_ticket`) além do id público
  normalizado, então mix favoritado não perde a capa; testes com banco
  temporário cobrem id público, ticket válido, ticket malformado, URL e
  segmentos inválidos em `query_normalizes_raw_cover_id_to_the_contract_shape`
  e `search_returns_the_cover_in_the_contract_shape`. `library.write`
  documentada em `docs/specs/library.md` §2.3: a capability anuncia
  `library.save`/`library.remove` quando biblioteca e cliente de API existem e
  a sessão decide o `unauthorized`, travado por
  `library_save_without_a_session_user_is_unauthorized_and_makes_no_request` e
  `library_write_is_unsupported_without_a_library_and_unauthorized_without_session`.
  Cabeçalhos de contrato das specs de 2026-11-09 ainda em wire 1.18/1.20 foram
  atualizados para 1.22 (`talune-protocol` 0.20.0). Gate: `cargo fmt --check`,
  `clippy -D warnings`, `cargo test` e `cargo test --workspace` verdes; o
  `build --release` não rodou.
- Toque da origem ao iniciar a faixa (2026-11-10). Decisão do dono: "Tocados
  recentemente" hidrata com o play, não aos 30 s. `track.started` com
  `QueueSource` de `album`/`artist`/`playlist` com `item_id` chama
  `Library::touch_recent_origin` (`crates/talune-library/src/lib.rs`) pelo
  `PlayTracker` (`crates/talune-engine-dispatch/src/library.rs`): atualiza
  `last_played_at` (ordenação) e título, subtítulo, capa e dono quando não
  vazios, sem incrementar `play_count`, e emite `library.recentsChanged`.
  Toque ≠ execução contada: `play_count`, `play_history` e scrobble continuam
  exigindo `completed` ou 30 s; `PLAY_SECONDS_THRESHOLD` e o limiar do
  "anterior" do player não mudaram. Kinds `search`, `library`, `section`,
  `unknown` e origem sem `item_id` não tocam. Sem wire nova. Testes:
  `touch_*` em `talune-library` (6) e, no despacho,
  `started_touches_the_origin_and_only_an_eligible_play_counts`,
  `started_does_not_touch_origins_without_a_destination` e os dois testes de
  recentes/histórico ajustados ao evento no `started`. Gate: `cargo fmt
  --check`, `clippy -D warnings`, `cargo test` e `cargo build --release`
  verdes. Não rodou: o app em execução. Spec em
  [specs/2026-11-09-recents-by-origin.md](specs/2026-11-09-recents-by-origin.md) §14.

- Capas da biblioteca no molde do contrato (2026-11-10). `Library::query`,
  `Library::search` e `library.recentAlbums` (via `item_from_row`)
  normalizam o id cru do `cover_path` na leitura — traço vira barra e só
  passa o que `image_limits::is_template_id` aceita — em
  `crates/talune-library/src/lib.rs` (`cover_image_id`) e
  `crates/talune-library/src/search.rs`. A busca com escopo `library`
  devolvia `image_id` com traço e o `image.get`/esquema `talune-cover`
  rejeitavam; agora resolve sem depender da UI. Testes com banco temporário,
  sem rede: `query_normalizes_raw_cover_id_to_the_contract_shape` e
  `search_returns_the_cover_in_the_contract_shape`. Gap: sync descarta capa
  em forma de URL; validar com o dono em runtime. Specs em
  [specs/library.md](specs/library.md) §§2.1–3 e [specs/search.md](specs/search.md)
  §8.

- Usuário da sessão no `library.sync` (2026-11-10). Causa do `404` em
  `users//favorites/tracks`: o root chamava `with_api(client, "")` e nada lia o
  id, que existe como claim `uid` do access token. `V1Client::session_user_id`
  lê o token vivo (`TokenSource`) e `Dispatcher::with_session_api` resolve o
  usuário a cada chamada; sem id, `library.sync`, `library.save` e
  `library.remove` respondem `unauthorized` antes da rede, e
  `V1Client::favorite_*`/`add_favorite`/`remove_favorite` recusam usuário vazio
  ou inseguro sem montar a URL. Testes em `v1.rs` e `tests/dispatch.rs` com
  servidor local; sem rede real do TIDAL. Banco por usuário segue pendente.
  Spec em
  [specs/2026-11-10-usuario-da-sessao-na-biblioteca.md](specs/2026-11-10-usuario-da-sessao-na-biblioteca.md).
- `for_you` logada sem base genérica (2026-11-11). `Catalog::home` com sessão
  de usuário consulta só `pages/for_you` (fallback `pages/my_collection_my_mixes`)
  e nunca `pages/home`; as seções genéricas ("New Tracks", "New Albums") vinham
  da base concatenada no `for_you`, não do editorial nem do `for_you` em si, por
  isso a seleção de fonte ficou no core (R1/R2), sem filtro por título na UI.
  `resolve_for_you_sections` recebe os fetchers e escolhe pela audiência;
  testes com fetcher injetado provam que a genérica nunca é chamada para
  logada. Specs `2026-11-07-home-feed.md` (§4) e
  `2026-11-01-home-personalized.md` (§9).
- Wire 1.22 no core (protocolo 0.20.0): `collection.feed { limit? }` entrega
  as novidades de quem o usuário segue como `CollectionFeedResult { entries,
  unseen_total, images }`. Lê `feed/activities` na base openapi com
  `deviceType=BROWSER` e locale do contexto; atividade de lançamento vira
  `CatalogItem` de álbum/single/EP e de mix vira `playlist`/`mix` com capa em
  ticket. Tipo desconhecido, payload sem parse e data inválida são pulados;
  lista vazia não é erro; `seen` ausente conta como visto; `unseen_total` vem
  de `stats.totalNotSeenActivities` com fallback local. `limit` 1–100, padrão
  20; sem sessão responde `unauthorized` antes da rede. Capability
  `collection.feed` só com `Catalog`; sem cursor. Spec em
  [specs/2026-11-10-feed-por-atividade.md](specs/2026-11-10-feed-por-atividade.md).
- Wire 1.21 no core (protocolo 0.19.0): `collection.mixes { limit?, cursor? }`
  devolve os mixes pessoais e favoritos numa chamada, como `CatalogPage` com
  seções `mix_list`; lê `pages/my_collection_my_mixes` (BROWSER, fallback
  DESKTOP), filtra `mix_list`, mantém capa em ticket e segue o cursor de
  `catalog.more`. Sem sessão de usuário responde `unauthorized` antes da rede;
  página vazia devolve `sections: []`. Capability `collection.mixes` só com
  `Catalog`; rádio não entra porque a fonte não tem rádio salvo. Spec em
  [specs/2026-11-09-colecao-mixes.md](specs/2026-11-09-colecao-mixes.md).
- Wire 1.20 no core (protocolo 0.18.0): `library.history` lê `play_history`
  por execução elegível (completa ou ≥ 30 s), mais nova primeiro, com cursor
  opaco e evento `library.historyChanged`; `library.recentAlbums` junta álbum
  salvo e faixa curtida numa lista única ordenada pela adição mais recente, com
  `album_saved` e `tracks` na ordem do disco quando só há faixas. Schema 8 da
  `talune-library` (`favorites.album_title`, `track_number`, `volume_number`)
  preenchido no `library.sync`. Capability `library`. Spec em
  [specs/2026-11-09-historico-e-adicoes-por-album.md](specs/2026-11-09-historico-e-adicoes-por-album.md).
- Snapshot do player publicado antes de cada evento: `status` lido logo após
  `playback.state` ou `track.started` já reflete a mudança, sem corrida entre a
  publicação do fim do tick e a entrega do evento. A fila é publicada só quando
  muda (fila, índice ou origem); eventos `position` não clonam a fila.
- Catálogo da wire 1.19 no core e no despacho. `catalog.albumCredits` devolve
  review TiVo (404 = ausente, texto limpo, teto de 2000) e créditos de
  lançamento e por faixa (100 por página, teto de 1000; papel verbatim,
  `artist_id` só quando o TIDAL tem artista). `catalog.artist` emite
  `latest_release` (só álbum com `release_date` entre o mesmo dia do ano
  anterior e hoje, em UTC), `videos` (`artists/{id}/videos`) e
  `similar_artists` (openapi, até 50 em 3 páginas). `catalog.explore` normaliza
  `pages/explore` e segue até 2 links `pages/explore_*`; `catalog.video` lê
  metadados de `videos/{id}` e monta `similar_videos` por
  `suggestedVideos`, com fallback para os vídeos do artista; thumbnail 16:9
  fica sem `image_id` porque o molde é quadrado. `CatalogPage.feeds` vem de
  `header.vibes` (`STATIC`/`EDITORIAL`/`UPLOADS`) e, sem ele, anuncia
  `for_you` e `editorial`; `uploads` segue sem fonte v1 e responde
  `invalid_request`; guest não recebe a aba. Specs:
  `2026-11-09-album-review-credits.md` §8,
  `2026-11-09-artist-enrichment.md` §8,
  `2026-11-09-videos-lastfm-explore.md` §8 e
  `2026-11-09-guest-feeds.md` §8.
- Scrobble Last.fm opt-in no core, fluxo desktop (2026-11-14, wire 1.25, spec
  `2026-11-13-lastfm-scrobble.md` com wire aprovada pelo dono em 2026-11-14): `scrobble.status`,
  `scrobble.login`, `scrobble.complete` e `scrobble.logout`, capability
  `scrobble` anunciada só com `TALUNE_LASTFM_API_KEY` e
  `TALUNE_LASTFM_API_SECRET` (build-time via `option_env!`, fallback runtime em dev) e `with_scrobble` (cofre injetado +
  `with_library`/`with_settings`). O cliente assinado (MD5, sem dependência
  nova) está em `talune-api/src/lastfm.rs`; a sessão `{ key, username }` fica
  só no `SecretStore` (conta `lastfm.session`); a fila fica na tabela
  `scrobbles` da `talune-library`, com envio em lote de até 50 e backoff. O login usa o fluxo
  desktop: `auth.getToken` no core, `verification_uri` (`api_key` + request token) aberta no navegador do sistema pelo shell, `complete` troca por `auth.getSession`; erro 9 limpa a sessão. Regra de envio: faixa de 30 s ou
  mais, 50% ou 4 min, com `now playing` no início da faixa. `status` devolve `pending` e `enabled` (`scrobble.enabled`, padrão `false`, em `settings.get/set`). Sem chave,
  `scrobble.*` responde `unsupported_method` com motivo e a capability não
  aparece.

- Coleção extra (wire 1.19): `collection.saveLater`, `collection.saveLaterAdd`,
  `collection.saveLaterRemove` e `collection.purchases` respondem
  `unsupported_method` com motivo ("sem fonte na API do core para
  save-for-later e compras"). `collection.extras` não é anunciada (R8); a API
  ainda não tem cliente para os endpoints e a forma de 2ª página/compras com
  item real não foi medida. Spec em
  `docs/specs/2026-11-09-collection-extra.md` §8.
- Wire 1.19, fatia de biblioteca no core (`talune-library`, `talune-api`,
  `talune-engine-dispatch`):
  - `library.save` e `library.remove` (capability `library.write`) escrevem
    favoritos do usuário logado na API v1 (`POST` e `DELETE` em
    `users/{id}/favorites/{tracks|albums|artists|videos}`, plural com queda
    para singular em 400) e playlist/mix na coleção v2
    (`my-collection/playlists/folders/add-favorites` e `remove`,
    `favorites/mixes/add` e `remove`; mix = `playlist` com id de 30 hex). A API
    vem primeiro e o espelho local (`favorites`) depois; erro de rede não grava
    nada. `CatalogItem.saved` é preenchido no despacho a partir do espelho
    local: `true` quando presente, `false` só depois de um `library.sync`
    (antes disso o campo fica ausente, nunca simulado).
  - Recentes por origem: tabela `recent_origins` (schema 6) com chave
    `kind` + separador `\x1f` + `item_id`, contagem a partir de `track.ended`
    (`completed` ou ≥ 30 s), dedupe por origem, poda em 100 e exclusão de
    `search`/`library`/`section`/`unknown`/`mix`/`radio`/`video`. A gravação
    roda no core por `Dispatcher::observe_player_event`, que o composition root
    repassa; `library.recents` agrupa por dia local e `library.recentsRemove`
    apaga só o agregado. Evento `library.recentsChanged` sai por
    `Dispatcher::subscribe_events`.
  - `library.query` aceita `downloaded` e filtra no SQLite local (faixa
    baixada; álbum/artista com ao menos uma faixa favoritada e baixada;
    playlist devolve vazio porque não há tabela de faixas por playlist).
  - Limitações registradas: sem rede real medida nesta fatia; a contagem por
    origem usa o snapshot de `track.started` (`title`, `artist`, `image_id`) e a
    `QueueSource` vigente; linhas antigas do bruto sem origem ficam fora do
    agregado. Specs em `2026-11-09-recents-by-origin.md` e `library.md`.

- Wire 1.19 no core (protocolo 0.17.0, bump MINOR do artefato para 0.2.0):
  `cover.quality` depreciada — `settings.get` devolve sempre `maximum` e
  `settings.set` aceita os quatro valores antigos, aplica `maximum` e devolve
  `maximum`; `video.get` usa sempre o maior degrau da escada (1280) e
  `image.get` começa em 1280 e desce a escada de `image_limits` até o maior
  tamanho que a origem servir (403/404); erro de rede não desce e o `size`
  explícito de `image.get` segue validado na escada e ignorado. A chave de
  cache do molde é estável (`id:{id}:max`), então a segunda chamada não repete
  os 403.
  `cover.cache_budget_mb` (escada `256`/`1024`/`10240`/`30720` MiB, padrão
  `1024`) persiste no SQLite. `cache.stats`, `cache.prune` e `cache.clear` com
  `scope: "covers"` operam o cache real de imagem e clipe de
  `Dispatcher::with_images` (imagem no diretório, clipe no subdiretório
  `video`), com o orçamento dividido em 1/3 e 2/3 e LRU por data de
  modificação; o mesmo teto efetivo poda na gravação (`store`), reaplicado na
  inicialização e a cada `settings.set` de `cover.cache_budget_mb`;
  `cache_covers` só é anunciada com capas, clipes e settings.
  `scope: "audio"` e os métodos de domínio da 1.19 fora desta fatia respondem
  `unsupported_method`. O hello anuncia a wire 1.19. Spec do protocolo em
  `2026-11-09-v1-19.md` §2.

- Capa animada de álbum e preferências de capa (wire 1.18, protocolo 0.16.0,
  bump MINOR aprovado pelo dono em 2026-11-08; qualidade depreciada na 1.19):
  `videoCover` de `albums/{id}` vira `CatalogItem.video_cover_id` (molde, mesma
  validação do `image_id`; ausente ou inválido vira campo vazio). Método
  `video.get` (capability `videos`) no `talune-engine-dispatch` devolve
  `{ mime: "video/mp4", data_base64 }` via `talune-api/src/videos.rs`:
  `https://resources.tidal.com/videos/{id}/{n}x{n}.mp4`, host exato, HTTPS sem
  redirecionamento e sem autorização, teto de 4 MiB, cache próprio no
  subdiretório `video` do diretório de `Dispatcher::with_images` (512 MiB, LRU,
  só bytes). `settings.get` e `settings.set` (capability `settings`) persistem
  `cover.animated` (padrão `true`) e `cover.cache_budget_mb` na tabela
  `settings` da `talune-library` (`Dispatcher::with_settings(path)`;
  `with_library` também habilita). O core sempre usa o maior lado do clipe
  (1280); o cliente não escolhe. `ImageCache` e o download de `images.rs`
  viraram genéricos por formato, teto e política. Rede real e payload real do
  `videoCover` não verificados. Spec em
  `docs/specs/2026-11-08-media-content.md` §5.
- Capa de mix, rádio e daily por ticket (wire 1.18, bump MINOR aprovado): URL pronta e assinada em `images`, `mixImages`,
  `detailImages`, `detailMixImages`, `imageLinks` e `graphic.images` com host
  em `resources.tidal.com`/`images.tidal.com` vira `image_id = "t:" + 32 hex`;
  a URL fica só em memória (`talune-api/src/image_ticket.rs`, TTL de 30 min,
  teto de 512). Método `image.get` (capability `images`) no
  `talune-engine-dispatch` devolve `{ mime, data_base64 }` via
  `talune-api/src/images.rs`: HTTPS sem redirecionamento, teto de 3 MiB, mime
  `image/jpeg|png|webp|avif|gif`, cache em disco de 256 MiB com LRU, nome =
  sha256 da chave, só bytes. O cache recebe o diretório por
  `Dispatcher::with_images`. Payload real de `pages/for_you` medido em
  2026-11-08: placeholder `dummy-placeholder` de `graphic.images` é ignorado e
  o ticket ganha dele; os 23 mixes medidos saem com ticket e a URL assinada
  responde 200 `image/jpeg`. Spec em
  `docs/specs/2026-11-08-media-content.md` §13.3.
- Wire 1.17 no core: `queue.shuffle` com `pivot: null` sem âncora, tier
  `hi_res_192`, rótulo `AAC 320 kbps`/`AAC 96 kbps` para lossy,
  `CatalogItem.quality_tier`, capa de mix e rádio por URL pública não quadrada,
  `imageLinks` e `graphic.images`, e `item_count` do mix pelo total real da
  lista; `play` com `shuffle: true` e `track` com `artists` e `album_id`.
  Spec em `docs/specs/2026-11-08-v1-17-core-shuffle-tiers-covers.md`.
- Comandos de transporte do player síncronos (`play`, `pause`, `resume`, `stop`,
  `seek`, `next`, `previous`, `set_repeat`, `set_shuffle`), duração por
  fragmentos `moof/trun` em fMP4 de cache (`trim_from_path`), fallback de
  `duration_ms` do segmento em `track.started`, `TrackDetail` com `artist_id`,
  `album_id` e `qualities` (`track_qualities`), e `SearchEntry`/`SearchResults`
  enriquecidos com `image_id`, `duration_ms`, `quality`, `explicit`, `artist_id`,
  `album_id` e `images`.
- Implementação das lacunas do player (wire 1.16): mute síncrono e ganho 0 em
  qualquer saída, trava de volume explicada no snapshot (`exclusive`/`forced`),
  play com índice inicial, respostas síncronas antes do retorno, persistência da
  qualidade pedida em SQLite (`talune-library`), normalização de aliases da API
  sem MQA (`talune-api`) e shuffle de fila nova com início variante por seed.
  Spec em `talune-protocol/docs/specs/2026-11-08-v1-16-player-gaps.md`.
- Home roteia por `feed` (wire 1.15): `for_you` mantém
  `pages/for_you` como fonte primária logada; `editorial` usa
  `pages/staff_picks` e falha honesto com `invalid_request` sem página;
  `uploads` responde `invalid_request` sem fonte; feed desconhecido nunca cai
  no padrão. Dedupe por seção, teto de 24 seções e
  `COMPACT_GRID_CARD` → `compact`. Spec em
  [specs/2026-11-07-home-feed.md](specs/2026-11-07-home-feed.md).
- Transporte do engine em `crates/talune-engine-pipe`: framing JSON Lines,
  cliente do named pipe por SID, handshake com capacidades versionadas, id de
  sessão, snapshot na conexão, `seq`, `Resync`, `Subscribe`, encerramento
  anunciado, supervisão do sidecar e `FakeConnector` sobre `duplex`. O crate não
  depende de `talune-api` nem de `talune-player`; fora do Windows o backend de
  pipe é condicional e o crate continua compilando. O supervisor mantém no
  máximo um processo vivo (`spawn` falho preserva o filho em uso);
  `session.open` e `session.subscribe` sem resposta
  reconectam em vez de ficar surdos; o close drena eventos pendentes; a saída
  tem teto de tempo. Há teste de integração com named pipe real, servidor
  mínimo no próprio teste e o cliente de produção. Spec em
  [specs/2026-11-04-engine-pipe-session-protocol.md](specs/2026-11-04-engine-pipe-session-protocol.md).

- Servidor de sessão do sidecar em `talune-audio/windows/sidecar`:
  `session.open`, `subscribe`, `resync`, `close` e `shutdown`, com snapshot na
  abertura e barreira de eventos.

- Credencial de app resolvida por lista (`Credential`/`Candidates`), com
  cliente público PKCE sem `client_secret`.
- Teto de qualidade medido (`Ceiling`) e `PlaybackError` com `subStatus` mapeado.
- Parser DASH com `BaseURL`, `$Time$`, `$RepresentationID$`, `$Bandwidth$`,
  `SegmentList` e recusa de `ContentProtection`.
- Troca de qualidade ao vivo no player: `Player::set_quality` guarda o tier
  pedido e recarrega a faixa atual na mesma posição, sem tocar a rede quando o
  cache do tier existe. A saída é renegociada quando o formato muda; falha de
  manifesto/decode restaura o fluxo anterior e emite erro recuperável, sem
  parar a faixa. Contrato `quality.set` v1.12.
- OAuth PKCE, loopback, refresh e store de token. Política em
  [ADR 0011](adr/0011-community-auth-policy.md).
- `Auth::new(config, store)` recebe `SecretStore` injetado; access token só em
  memória; refresh + metadados no cofre; migração de `tokens.json` e erros de
  cofre corrompido.
- Login device em duas etapas + `LoginManager` (spec
  `2026-10-31-auth-device-login-split.md`, ADR 0015):
  `Auth::start_device_login` devolve o desafio sem stdout nem navegador;
  `DeviceLogin::complete` faz polling cancelável; `login()` é idempotente;
  `logout()` é idempotente, cancela o pendente e limpa o cofre injetado;
  eventos `Pending`/`LoggedIn`/`LoggedOut`/`Failed` saem uma vez por transição;
  `Auth` opera sem sessão e refresh rejeitado (`invalid_grant`) derruba a sessão
  via gancho síncrono; sessão irrecuperável sem refresh token e sessão de outro
  `client_id` também derrubam a sessão (falha fechada, sem rede);
  `Auth::start_device_login` valida `verification_uri`/
  `verification_uri_complete` como https absoluto; `Auth::login_device` segue
  como invólucro para o CLI
  (`talune login --device` preserva saída e abertura de navegador).
- Login externo PKCE em duas etapas (protocolo v1.7):
  `Auth::start_external_login` gera verifier, challenge S256, state e URL sem
  rede; `ExternalLogin::finish` valida state/error e troca o code sem gravar;
  `LoginManager::login(External)` guarda o pendente e `complete_external`
  grava pelo `SecretStore` e emite `LoggedIn` uma vez; `login_external` segue
  como invólucro do CLI. Erros tipados para state inválido, URL sem code,
  `access_denied`, `invalid_grant`, 429/5xx e corpo ilegível. Spec em
  `docs/specs/auth.md` seção 2.2.
- Refresh single-flight entre clones; `Auth` implementa `TokenSource`.
- Cliente v1 e v2: search, track, album, playbackinfo e manifests.
- `TokenSource` no `V1Client`: token em estado compartilhado entre clones e um
  retry único em 401, sem refresh em cadeia. Leituras v1 e `playback_info`
  repetem 429 com `Retry-After` limitado.
- Parser BTS e probe HTTP Range.
- Playback v1 em claro: BTS FLAC e DASH FLAC/AAC; `licenseUrl`/`drmData`/
  `ContentProtection`/BTS cifrado recusam com erro tipado, sem CDM ou licença.
  Política em [ADR 0012](adr/0012-community-playback-drm-policy.md).
- Caminho `OLD_AES` removido do produto (`decryption.rs`, chave e deps
  `aes`/`cbc`/`ctr` fora do workspace).
- Decode FLAC/AAC-LC para PCM com Symphonia 0.6.1 e features mínimas.
- HE-AAC v1/v2 com SBR/PS por `rusty_aac` 2.0.1, incluindo `LOW` em 44,1 kHz
  quando o núcleo é 22,05 kHz; fallback para Symphonia se o config for inválido.
- Trim de AAC por `edts/elst` e `iTunSMPB` em arquivo/cache e no streaming
  DASH, com correção de seek e duração.
- Download retomável por `Range` em falha de rede/corpo, 5xx e 429, com até
  três tentativas e sem reenviar URL assinada no erro.
- Regressão de decode medida: FLAC 16/24 com hash PCM estável; AAC-LC com
  diferença máxima de 1 LSB.
- WASAPI shared/exclusive, seleção de dispositivo, retry e bit-perfect.
- `talune-playback`: `queue::shuffle_tracks(tracks, seed, pivot)` público para
  embaralhar uma lista com seed u32 e pivot, com o mesmo `StdRng` e
  Fisher-Yates de `Queue::shuffle`. Pivot fica em primeiro; pivot ausente ou
  desconhecido usa a primeira faixa; lista vazia devolve lista vazia.
- Player compartilhado em `talune-player`: fila, repeat, shuffle da cauda,
  autoplay por rádio, preload e eventos tipados.
- `Source` pull-based (`DecodedSource`, `FileSource`, `StreamSource`) e fim por
  `Pull::End`; `Pull::Pending` não avança o frame escrito.
- Preload da próxima faixa só nos últimos 30 s.
- Streaming DASH FLAC/AAC por segmento: `init` + segmento 0 antes do play,
  fetcher em série, decode incremental em thread, ring PCM de 3 s, seek por
  segmento com atalho dentro da janela e cancelamento. AAC aplica o trim
  (`elst`) do `moov` do init; sem trim no init, cai em `Buffered`.
- Rebuffer no streaming: `StreamSource` reporta ring PCM vazio e aberto; o
  player espera 250 ms, emite `playback.state` com `buffering` e publica o
  campo no snapshot `status` (protocolo v1.3). Reset em play/pause/stop/seek/
  next e na virada de faixa emite o clear uma vez.
- Write-through de cache em `.part` com commit só depois de todos os segmentos,
  incluindo `init` + segmento 0.
- `Ceiling` ligado à escada HI_RES → LOSSLESS → HIGH.
- TTFS medido: p95 397 ms em 16/44 e 1,212 s em 24/192; hash do PCM streamado
  igual ao `decode()` do arquivo em cache.
- Gapless no mesmo formato, sem drain e sem padding; formato diferente reabre a saída.
- Recuperação de device: até 5 tentativas a partir da posição ouvida.
- Exclusivo recusado cai para shared com `output.fallback`.
- Resolver TIDAL (`TidalResolver`) sobre o trait `Resolver`.
- 146 testes em `talune-api` (auth, cofre, refresh single-flight, 429,
  catálogo v1.6 sem rede, busca por escopo), 27 de integração do player com
  saída e resolver falsos e 14 de streaming/reader/ring.
- Fila e cache LRU no core; prefetch, repeat, shuffle e histórico no
  `taluned-win`.
- Biblioteca SQLite com favoritos, downloads, labels e fila.
- Listagem da biblioteca (`talune-library::Library::query`): álbuns, artistas,
  faixas, playlists e favoritos com paginação, total e ordenação. Schema v3
  guarda capa, data, duração, explicit, descrição e contagem; `LibraryError`
  tipado na abertura e `QueryError` tipado na consulta. CLI `talune library
  query`. Spec em [specs/library.md](specs/library.md).
- Busca multi-entidade, sugestões e correção.
- Busca local na biblioteca (protocolo v1.9): `Library::search` com `types`,
  `sort` (`relevance`, `added`, `updated`, `alphabetical`, `release`, `artist`,
  `label`, `random`, `listen`), `reverse`, `limit` e filtros `downloaded`,
  `hires`, `label` e `artist_id` no SQL. Ranking lexical reutiliza
  `SearchEntry::score`; `SearchResults::from_entries` e `retain_types` ficam no
  `talune-api`. `genre` é ignorado por falta de coluna. Spec em
  [specs/search.md](specs/search.md) §8.
- Rádio, mixes, autoplay e letras.
- CLI `talune` como cliente de desenvolvimento.
- Servidor do named pipe, sidecar WASAPI e DPAPI em `talune-audio/windows`. O
  binário `taluned-win` é o root do `talune-client` (planejado).
- CoreAudio em `talune-audio/apple/apple-audio`.
- Core portátil consome `talune-protocol` v1.13 (0.11.0) por path, artefato
  `0.1.1`. `repeat.set` valida `Off`/`All`/`One` e ecoa. `previous` reinicia
  a faixa acima de 3000 ms. `next` manual com `One` avança; o fim natural
  com `One` repete. Duração desconhecida publica 0. Fim de fila guarda a
  posição final. `position` cala com `buffering == true`. `track` devolve
  `TrackDetail`. `Output::negotiated_format()` default `None` força
  `bit_perfect` falso e omite `output`/`converted`.
  Spec em `talune-protocol/docs/specs/2026-11-01-search-scope-filters.md`.
- Alinhamento ao wire v1.12: `quality.set` (aditivo) coberto por fixtures do
  pacote em `talune-player/tests/payload.rs`, alias `HI_RES` aceito em
  `served_tier`, e degradação por método documentada, inclusive `settings.get`
  e `settings.set`, que o engine responde `unsupported_method`. Spec em
  [specs/2026-11-03-protocol-v1.12-alignment.md](specs/2026-11-03-protocol-v1.12-alignment.md).
- Seleção de formato pelo `trackManifests` com fallback v1: `playback_manifest`
  pede os codecs até o tier (`HEAACV1`, `AACLC`, `FLAC`, `FLAC_HIRES`) no
  endpoint THIRD_PARTY do OAS e cai para `playbackinfopostpaywall` quando ele
  recusa (exceto rate limit). Buffered, streaming e reload usam o mesmo
  caminho; DRM recusa tipada nos dois. Spec em
  [specs/2026-11-02-track-manifests-formats.md](specs/2026-11-02-track-manifests-formats.md)
  e [ADR 0018](adr/0018-track-manifests-format-selection.md).
- Tier de qualidade servido: `Source::served_quality()` leva o
  `audio_quality` do manifesto (tier que o TIDAL entregou) até
  `track.started` e o snapshot `status`; `HIGH` e `LOW` saem `lossy`,
  `LOSSLESS` sai `lossless`, `HI_RES_LOSSLESS` sai `hi_res`. Sem tier servido
  vale a derivação por formato e pedido. O buffered carrega o tier resolvido
  pelo `prepare`. Spec em
  [specs/2026-11-02-served-quality-tier.md](specs/2026-11-02-served-quality-tier.md).
- Origem da fila, tier de qualidade e volume forçado no player compartilhado:
  `PlayRequest`/`queue.set` carregam `source` (`QueueSource`), guardado no
  player e devolvido em `queue()`, `playback.state` e no snapshot `status`;
  `talune-player/src/quality.rs` deriva `quality_tier` (`lossy`, `lossless`,
  `hi_res`) e `quality_label` do formato negociado com a qualidade pedida;
  `set_volume(volume, force)` trava a saída em volume 1.0 no exclusivo e
  também com `force: true` em qualquer modo, e o snapshot devolve
  `volume_forced`. Spec em
  `talune-protocol/docs/specs/2026-11-02-playback-source-quality.md`.
- Catálogo v1.6 no core: `catalog.home` real via `pages/home` (v1 200, 3 seções em 2026-10-31); `artist`/`album`/`playlist`/`more`, `guest_available()`, cursor opaco e CLI `catalog-home`. Detalhes em [specs/2026-10-31-catalog-guest.md](specs/2026-10-31-catalog-guest.md). Adaptadores e cliente pendentes.
- Home personalizada para usuário: `catalog.home` consulta `pages/for_you`
  (`deviceType=BROWSER`, fallback `DESKTOP`) antes de `pages/home` e usa
  `pages/my_collection_my_mixes` quando o `for_you` falha ou vem vazio. As
  seções personalizadas vêm primeiro, com dedupe de item `(type, id)`, dedupe
  de seção `(kind, id)` e teto de 12 seções. Mix usa `playlist` com
  `subtype=mix`; `catalog.playlist` detecta o id de 30 hex e serve
  `pages/mix?mixId=...` com fallback `playlists/{id}`. A capa do mix é
  pública quando existe; senão o detalhe deriva da primeira faixa, sem expor
  URL assinada. Playlist usa `uuid`/`squareImage`. Medido em 2026-11-01: 4
  seções personalizadas + 3 de `pages/home`. Spec em
  [specs/2026-11-01-home-personalized.md](specs/2026-11-01-home-personalized.md).
- Contrato único. O transporte do engine fica em `talune-engine-pipe`: named
  pipe no Windows e core no processo, atrás do plugin Tauri, no mobile.
- Despacho de domínio portátil decidido no ADR 0004 da raiz; o crate
  `talune-engine-dispatch` cobre S0–S9 (`status`, `queue.get`, transporte,
  shuffle, devices, catálogo, busca, biblioteca, auth), `snapshot()` e
  exaustividade (`unsupported_method` só fora do escopo).

- Playback ponta a ponta em macOS validado em 2026-10-29: sessão do desktop, BTS FLAC em claro, decode e saída CoreAudio (shared, 44.1 kHz/16).
- Streaming DASH validado em macOS em 2026-10-30: 16/44, 96/24 e 192/24,
  primeiro som em 0,2–1,2 s, seek de 30 s, fallback exclusive → shared.
- Smoke DASH FLAC em 2026-10-31: faixas `387665420` e `504953581`, 44.1/16,
  54 segmentos, `licenseUrl` vazio, 10,6 s em shared por faixa. Saída shared,
  sem DAC e sem prova de bit-perfect. Detalhes em
  [specs/2026-10-31-playback-smoke-tests.md](specs/2026-10-31-playback-smoke-tests.md).

## Bloqueios

- **Access tier**: app de desenvolvedor recebe preview de 30 s. v1 exige
  `r_usr`, internal-only. Estrutura de candidatos e rotação definida em
  [specs/credentials.md](specs/credentials.md) e ADR 0008; seleção ainda não
  implementada.
- **Modo legado**: token expira em ~4 h e não tem refresh.
- **Áudio**: DASH FLAC/AAC usa streaming por segmento; BTS legado ainda baixa
  a faixa inteira e não tem `Range`.
- **HE-AAC**: suportado em arquivo/cache e no streaming DASH com trim; o seek
  dentro de segmento tem aquecimento de SBR (~200 ms, não bit-exato).
- **Plataforma**: CoreAudio validado em macOS (código em `talune-audio/apple`);
  WASAPI shared validado com `StreamMode::Streaming`, exclusive ainda pendente.
  Sinks Android/Linux não existem.
- **Cliente**: `talune-client` existe no disco com shell Tauri, composition
  root `engine/taluned-win` (com Player real) e comandos sobre o pipe. A UI
  Svelte segue com 7 rotas placeholder.
- **Despacho**: `talune-engine-dispatch` cobre S0–S9 com teste exaustivo;
  `queue.unshuffle` tem arm. Ressalva: `set_queue` mesmo com fila vazia —
  decisão do dono pendente.
- **UI**: nenhuma tela.

## Pendências

- Porta `DomainHandler` ligada: o root do `talune-client` implementa o handler
  sobre o dispatch (feito); `NullHandler` mantém o comportamento antigo quando
  o root não pluga handler.
- Migrar o root do Windows do `driver.rs`/`mod.rs` para o `ClientEvent` do
  `talune-engine-pipe` segue pendente (Q3 do plano de dispatch); o despacho de
  domínio vive em `crates/talune-engine-dispatch` e o root fino no
  `talune-client` (ADR 0004 da raiz) — ambos existem.

- Planejado (sem implementação), revisado em 2026-11-11: sorteio por escopo
  no core (faixas, favoritos, álbuns, artistas e playlists), com escolha
  determinística por seed, conteúdo do contêiner embaralhado, sem teto de 100
  e origem devolvida na fila. Contrato em
  `talune-protocol/docs/specs/2026-11-11-v1-24-shuffle-por-contexto.md`;
  desenho em
  [specs/2026-11-11-shuffle-por-contexto.md](specs/2026-11-11-shuffle-por-contexto.md).
  Fila sem perder shuffle e "tocar a seguir" em
  [specs/2026-11-11-fila-append.md](specs/2026-11-11-fila-append.md). A spec
  de 2026-11-02 fica como histórico.
- `crates/talune-engine-dispatch` cobre S0–S9 com teste de exaustividade;
  `queue.unshuffle` tem arm. Ressalva: `set_queue` mesmo com fila vazia —
  decisão do dono pendente.
- Escrever o composition root do `talune-client` sobre o dispatch; no mobile,
  atrás do plugin nativo (Media3, `AVAudioSession`), sem UniFFI.
- Integrar os adaptadores de catálogo do engine arquivado ao dispatch; a home
  deslogada e o login real passam a ser consumidos pelo cliente Tauri.
- Fixtures de conformidade no CI.
- Cache com expiração por idade e criptografia; versionar procedência para
  ignorar cache criado por build com `OLD_AES`.
- Adaptar a porta `Output` de `talune-audio` ao trait `talune-player` no root do
  cliente.
- Volume de hardware e release device explícito.
- Streaming BTS por `Range` cancelado (sem URL BTS; tudo medido é DASH);
  validação WASAPI com `StreamMode::Streaming` pendente só em exclusive/DAC.
- Implementar `credential.rs`, seleção por candidato e medição de teto.
- Injetar `SecretStore` nativo: DPAPI em `talune-audio/windows/secret` (feito),
  Keychain no cliente Apple e Keystore/EncryptedSharedPreferences no cliente
  Android (pendente).
- O cliente mobile injeta `Auth::new(config, store)`; o root do desktop repassa
  o cofre de `talune-audio`.
- Streaming de AAC: quando o decoder recusa o config SBR, o caminho deve cair
  para `Buffered` em vez de degradar o núcleo para 22,05 kHz; a decisão e as
  demais pendências do AAC estão em
  [specs/2026-11-02-aac-streaming.md](specs/2026-11-02-aac-streaming.md) §8.

## Critério para a primeira UI

- Faixa 44.1/16 sai em 44.1/16 com `BIT-PERFECT`.
- Álbum contínuo toca sem gap audível.
- DAC removido no meio não derruba o processo.
- Contrato v1.12 congelado com fixtures.
