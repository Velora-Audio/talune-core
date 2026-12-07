# Changelog

Todas as mudanças relevantes deste repositório.

Formato: [Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/).
Versionamento: [SemVer](https://semver.org/lang/pt-BR/).

## [1.4.11] - 2026-12-07

Consome `talune-protocol` 1.1.0 (wire 1.30); tag `v1.4.11` (o dono cria).

### Changed

- Pin do protocolo `v1.27.0` → `v1.30.0`: unifica o `talune-protocol` na árvore do app (antes duas versões coexistiam e os tipos `DeviceInfo` colidiam no `taluned-win`). Sem mudança de comportamento; as constantes locais do despacho seguem válidas.

## [1.4.10] - 2026-12-06

Consome `talune-protocol` 1.1.0 (wire 1.27); tag `v1.4.10` (o dono cria).

### Added

- Fila rica e shuffle com dedupe, espelhando o `queue.md`/`dedupe.rs`/`recent.rs` do TidalFast (wire 1.30 no `talune-protocol`; este crate segue no pin 1.27, com constantes e tipos locais até o pin subir).
  - Shuffle: cada gravação sai uma vez — mesmo ISRC, ou sem ISRC mesmo título e primeiro artista ±2 s (explicit/clean contam como uma); janela de não-repetição (50) toca por último e o shuffle novo começa fora dela; pivô abre mesmo dentro da janela (`talune-player/src/{dedupe,shuffle}.rs`, `shuffle_tracks_deduped`, `reshuffle_round` para repeat-all futuro).
  - `recent-plays-{uid}.json` por conta ao lado dos dados (200 entradas, 200 dias, escrita atômica), gravado a cada faixa iniciada (`talune-player/src/recent_plays.rs`, despacho em `observe_player_event`).
  - Skip por ocorrência (`queue.skip_occurrence` remove só a atual, outras cópias ficam) e clear com stash restaurável (`queue.set` vazio guarda, `queue.restore` traz de volta ou `queue_empty`).
  - Bloqueio por artista (`queue.block_artist/unblock_artist`, id ou nome) e `content.allow_explicit` (padrão permite): o motor pula na fila, no aleatório e no avanço natural; escolha nomeada toca mesmo bloqueada. Loja em `talune-library` (settings + `favorites.isrc` novo, lido do JSON cru do sync), metadados via `LibraryMetadata` instalado no player.
  - Roteamento no despacho com validação local; `settings.get/set` aceitam `content.allow_explicit` e `content.blocked_artists`. Fora do escopo: filtro IA, esconder bloqueados/explícitos no `queue.get`, round fresh de repeat-all no player, split Playing next/Next up, UI de bloqueados/restaurar.

## [1.4.8] - 2026-12-06

Consome `talune-protocol` 1.1.0 (wire 1.27); tag `v1.4.8` (o dono cria).

### Added

- Resenha do álbum e bio do artista em chamadas baratas (wire 1.28 no `talune-protocol`; este crate segue no pin 1.27). `Catalog::album_review` (`albums/{id}/review`) e `Catalog::artist_bio` (`artists/{id}/bio`) devolvem o texto editorial em texto corrido ou `None` (404 ou texto vazio); os dois passam pelo `fetch_editorial` novo, que o `album_credits` também usa para a resenha embutida (sem mudança de comportamento). Roteamento no despacho (`catalog.albumReview`, `catalog.artistBio`) com validação de id local. Nomes e tipos do wire 1.28 (`CatalogTextParams`, `ArtistBio` do protocolo, `methods::CATALOG_*`) entram quando o pin subir: até lá o despacho casa os nomes por constante local e a bio usa `talune_api::ArtistBio`, de mesmo formato.
- Página do artista traz a bio em `item.description`. `artist_inner` busca `artists/{id}/bio` quando o detalhe não traz bio, com tolerância total a falha (sem bio, a página segue igual); a exibição no app chega na mesma onda.
- Crossfade real de duas fontes + limiter `catch_overs` no `talune-player` (onda 3A; wire 1.30 no `talune-protocol`, este crate segue no pin 1.27). `crossfade.rs` novo: sobreposição equal-power (sin/cos), teto 12 s, só em fim natural com a próxima pronta e mesmo formato (senão gapless seco), bit-perfect ou volume 1.0 desligam, skip manual derruba o `outgoing`; `limiter.rs` novo: `catch_overs` passthrough bit-exato abaixo do fundo de escala, look-ahead 8 ms, release 100 ms. Cadeia anel → volume → crossfade → EQ → limiter → saída. `set_crossfade_ms` virou síncrono (devolve snapshot) e `crossfade_ms()` lê o valor; o fade-in antigo saiu (a mistura cobre a subida).
- Fio `crossfade.set`/`crossfade.get` no `talune-engine-dispatch` (constantes locais até o pin subir para a wire 1.30, mesmo padrão da onda paralela): `set { ms }` valida e prende em 12 s, `get` devolve `{ ms }`.

## [1.4.7] - 2026-12-06

### Changed

- Cofre no Linux usa Secret Service via `secret-tool`, com fallback para arquivo. `default_store()` (`talune-api`) prefere `SecretServiceStore` no Linux quando `secret-tool` existe no PATH e cai para `FileStore` quando não existe; macOS segue no Keychain. Leitura via `secret-tool lookup`, gravação via `secret-tool store` com o valor pelo stdin (nunca como argumento) e limpeza com erro ignorado, espelhando o `KeychainStore`. Na primeira leitura sem resultado no Secret Service, o arquivo legado `{account}.secret` é lido uma vez e mantido no lugar (rollback possível).

## [1.4.6] - 2026-12-06

### Fixed

- Playback tenta o v1 (`playbackinfopostpaywall`) antes do OpenAPI (`trackManifests`) e não recusa faixa com alternativa limpa. `playback_manifest` (`talune-playback`) consultava o OpenAPI primeiro: um 200 com `drmData` caía em `DrmUnavailable` sem que o v1 (que devolveria BTS limpo) fosse tentado. Agora o v1 decide primeiro; o OpenAPI é reserva quando o v1 recusa com erro HTTP ou vem com manifesto vazio em tier lossless (`LOSSLESS`/`HI_RES_LOSSLESS`), e a outra fonte é tentada uma vez quando a escolhida volta com DRM — se as duas forem DRM, o erro original é preservado (DRM segue terminal, sem step-down).

## [1.1.0] - 2026-11-14

Consome `talune-protocol` 1.1.0 (wire 1.25); tag `v1.1.0` (o dono cria).

### Added

- Scrobble Last.fm em fluxo desktop fim-a-fim (wire 1.25, opt-in). `LastFmClient::token()` (`auth.getToken`) e `authorization_url(token)` desktop (`api_key` + request `token`, sem segredo e sem callback); `scrobble_batch` com até 50 itens indexados; erro 9 vira `SessionInvalid` (limpa a sessão, sem retry) e 11/16/29 seguem retryable com backoff. `ScrobbleService`: login abre o navegador com o token e guarda o pendente (TTL 300 s), `complete` troca por `auth.getSession` (pendente → `unauthorized` retryable), `logout` limpa cofre e pendentes, `status` com `pending` (fila) e `enabled`, fila só com opt-in ligado e sessão conectada. `scrobble.enabled` (padrão `false`) em `talune-library` (`load/save_scrobble_enabled`) e `settings.get/set`. Credencial via `option_env!` em build-time com fallback para runtime em dev; sem credencial a capability some e `scrobble.*` responde `unsupported_method`. Spec em `docs/specs/2026-11-13-lastfm-scrobble.md` (wire aprovada pelo dono em 2026-11-14). Requer `talune-protocol` com wire 1.25.

### Added

- Shuffle por escopo fim-a-fim e shuffle de artista (wire 1.24, `talune-protocol` 1.1.0). `play` com `scope` monta a fila a partir da base do escopo; `queue.shuffle` com `scope` resolve e embaralha sempre; `queue.get` devolve `scope`; `queue.unshuffle` restaura a ordem original mantendo a faixa atual e o `scope`. Resolução em `crates/talune-engine-dispatch/src/scope.rs` com `Library::album_track_ids` novo: coleção sem teto (limite de segurança 20.000), álbum prefere catálogo, artista prefere favoritas locais, playlist sempre do catálogo, escolha por FNV-1a, `container` validado contra a base. Persistência de `scope` em `queue_state` com restauração no boot. Specs em `docs/specs/2026-11-11-shuffle-por-contexto.md` e `2026-11-02-queue-shuffle-scope.md`. Requer `talune-protocol` com wire 1.24.

### Fixed

- Dono da playlist deixava de ser `"TIDAL"` para playlist de usuário. `playlist_owner` (`crates/talune-api/src/catalog.rs`) caía no fallback incondicional `Some("TIDAL")` quando `creator.name` vinha vazio ou ausente — o formato real do payload (`creator: {id}`, sem `name`; fixtures em `labs/refs`, só leitura). Agora: nome de `creator.name`/`creators[0].name` aparado quando presente; senão por `type`: `USER`/`PUBLIC` → ausente, `ARTIST` → `promotedArtists[0].name`, `EDITORIAL` → `"TIDAL"`. `search.rs` (`playlist_entry`) usa a mesma função. Vale para cartão (home, busca, coleção, `more`) e detalhe, que passam pelo mesmo ponto. Sem endpoint de perfil no normalizador síncrono, `USER` sem nome fica sem subtítulo em vez de inventar dono; resolver `creator.id` por rede segue WIP. Wire inalterada. Testes: 7 em `catalog.rs`, 3 em `search.rs` ([spec](docs/specs/2026-10-31-catalog-guest.md) §4).

## [1.0.0] - 2026-11-11

Primeira release 1.0 do produto. Consome `talune-protocol` 1.0.0 (wire 1.23);
tag `v1.0.0` (o dono cria).

### Fixed

- Recentes mostravam o artista da faixa 1 como subtítulo de playlist, mix e rádio. `play_origin` (despacho) atribuía `started.artist` a `subtitle` e `owner` da coleção; para `kind = playlist` agora os dois vêm ausentes (`album` e `artist` seguem como antes). Como o upsert preserva `subtitle`/`owner` antigos quando o novo vem vazio, `Library::open` passa a rodar `clear_playlist_attribution`, um `UPDATE` idempotente que zera os dois nas linhas `playlist` já gravadas, sem mudar o shape do banco nem o `user_version`. `library.recents` omite os campos; wire inalterada. Testes: 4 no `talune-library` e 4 em `tests/dispatch.rs`. Limite: enquanto a migração existir, linha `playlist` não guarda `subtitle`/`owner`; o dono real continua WIP ([spec](docs/specs/2026-11-09-recents-by-origin.md) §15).
- Mix nos Recentes seguia com a capa da faixa 1 mesmo com `CollectionCovers`. Não era divergência de chave (cartão e detalhe usam o mesmo id em hex 30 minúsculo, hex 30 maiúsculo e uuid, travado por teste com `Catalog` real). Causa: sem imagem no `MIX_HEADER`, o detalhe devolve a capa da primeira faixa como `image_id` do mix, e a memória a adotava por cima da capa real do cartão. `CollectionCovers::remember` agora ignora o `image_id` do cabeçalho quando coincide com a capa de uma faixa da mesma página; detalhe com capa própria continua valendo. `collection.feed` passa a alimentar a memória (`remember_feed`, `catalog::feed_remembering`). Wire inalterada. Limite: critério por valor, não por proveniência; sem cartão visto e sem capa própria no cabeçalho a linha segue com a capa da faixa ([spec](docs/specs/2026-11-11-capa-da-colecao-nos-recentes.md) §6).
- Recentes mostravam a capa da faixa 1 em vez da capa do mix. `recent_origins.image_id` gravava a capa da faixa para qualquer origem; para `playlist` (mix incluído) o despacho agora memoriza a capa da coleção das páginas do catálogo já devolvidas (`CollectionCovers`, `catalog::dispatch_remembering`, sem rede nova) e a grava como `image_id`, com a capa da faixa só como fallback (`PlayOrigin.fallback_image_id`; precedência: coleção nova, já gravada, faixa). `library.recents` omite ticket `t:` que não resolve mais. Origens `album`, `artist` e demais seguem como antes; wire inalterada. Limite: capa só assinada (ticket) expira em 30 min ou no reinício e a linha mostra o glifo até o mix ser tocado de novo ([spec](docs/specs/2026-11-11-capa-da-colecao-nos-recentes.md)).
- Desligar o shuffle no meio da fila não pula mais para a primeira faixa. `QueueState::unshuffle` recebe a faixa atual (`view.tracks[view.index]`, que o despacho já tem) e devolve o índice dela na ordem original restaurada; quando a faixa não está na ordem original, mantém o comportamento anterior (`index: 0`). `player.set_queue` com o mesmo id de faixa já preservava a posição sem reiniciar (só reindexa o segmento, sem `start_track`), e agora tem teste travando isso. Testes novos: unidade no despacho (índice da faixa atual e fallback 0), despacho de ponta a ponta (tocando a 644 no embaralhado → `tracks` na ordem original, `index` da 644, próxima 645) e player (posição preservada sem `TrackStarted` novo).

### Added

- Faixa atual informa se está salva (wire 1.23, `talune-protocol` 1.0.0). O despacho preenche `saved` no `status` e em `track.started` a partir do espelho local (`SavedState`, `track:{id}`): `true`/`false` quando o core sabe, ausente quando não sabe. `Dispatcher::wire_event` enriquece o evento antes do wire; o player continua sem conhecer biblioteca. Testes com banco temporário, sem rede ([spec](docs/specs/2026-11-11-faixa-salva-no-status.md)).

### Fixed

- Recentes e histórico gravados sem metadado: nenhum composition root instalava `TrackMetadata` no player, então o `track.started` saia sem título, artista, álbum e `image_id`, `recent_origins.image_id` ficava nulo e `play_history` gravava sem título (que `library.history` descarta). `Dispatcher::observe_player_event` agora completa o metadado em segundo plano por `tracks/{id}` (timeout de 5 s), refaz o agregado de Recentes e publica `library.recentsChanged`; sem cliente de API, sem runtime, timeout ou erro HTTP o comportamento anterior se mantém. Wire inalterada. Testes com servidor HTTP local e banco temporário ([spec](docs/specs/2026-11-11-metadado-da-faixa-no-track-started.md)).
- Volume e mudo passam a ser ouvidos durante o gesto em saída shared.
  O player aplicava o ganho ao escrever e escrevia o mais rápido possível, então
  uma saída com anel fundo (CoreAudio guarda 2 s) tinha até 2 s de áudio com o
  ganho velho à frente do ouvido. `talune-player` agora só escreve enquanto o
  áudio não ouvido for menor que `SHARED_LEAD_MS` (150 ms) e limita cada `pull`
  ao espaço restante; exclusivo não muda. A taxa de envio do cliente (75 ms)
  fica como está. Testes com saída falsa de anel fundo: avanço limitado em
  shared, exclusivo intacto, mudança e rajada de volume ouvidas em até 600 ms.
  Não validado: audição no app com DAC e CoreAudio reais ([spec](docs/specs/player.md) §3.1).
- Capas da biblioteca no molde do contrato: `Library::query`,
  `Library::search` e `library.recentAlbums` devolvem `image_id` com barra
  (traço do TIDAL normalizado na leitura, validado por
  `image_limits::is_template_id`, e ticket opaco `t:` preservado por
  `image_limits::is_ticket` para o mix favoritado não perder a capa), como o
  catálogo já fazia no core. Antes o
  id cru com traço falhava na validação do `image.get` e do esquema
  `talune-cover`, e só a normalização da UI salvava alguns pontos — a busca
  com escopo `library` e qualquer consumidor fora do `urlDaCapa` ficavam sem
  capa. O banco continua guardando o cru; sem migração. Gap: sync descarta
  capa devolvida como URL (só aceita id cru); a validar com o dono em runtime
  ([spec](docs/specs/library.md) §§2.1–2.2, [busca](docs/specs/search.md)
  §8).

### Added

- `library.write` documentada em [library.md](docs/specs/library.md) §2.3: a
  capability anuncia `library.save` e `library.remove` quando a biblioteca local
  e o cliente de API existem, e quem decide o resultado é a sessão — sem usuário
  no token os dois métodos respondem `unauthorized` antes da rede, e sem
  biblioteca local respondem `unsupported_method`. Documentação e teste, sem
  mudança de código.
- Toque da origem ao iniciar a faixa: `track.started` com `QueueSource` de
  `album`, `artist` ou `playlist` com `item_id` atualiza o agregado
  `recent_origins` na hora (`last_played_at`, título, subtítulo, capa e dono
  quando não vazios) sem incrementar `play_count`, e publica
  `library.recentsChanged`. `play_count`, `play_history` e scrobble seguem
  exigindo execução elegível (`completed` ou 30 s, `PLAY_SECONDS_THRESHOLD`
  intacto). `Library::touch_recent_origin` e `PlayTracker` no despacho; sem
  wire nova ([spec](docs/specs/2026-11-09-recents-by-origin.md) §14).
- `for_you` logada sem base genérica: `Catalog::home` com sessão de usuário
  consulta só `pages/for_you` (fallback `pages/my_collection_my_mixes`) e nunca
  `pages/home`, então as seções genéricas ("New Tracks", "New Albums") não
  entram na home logada. `resolve_for_you_sections` escolhe a fonte pela
  audiência com fetchers injetáveis; visitante e fonte `OpenApi` seguem só na
  base. Falha pessoal dura se propaga, `404` nas duas pessoais vira página
  vazia honesta ([spec](docs/specs/2026-11-07-home-feed.md)).
- Wire 1.22 no core (`talune-protocol` 0.20.0): `collection.feed { limit? }`
  entrega as novidades de quem o usuário segue sem misturar catálogo
  ([spec](docs/specs/2026-11-10-feed-por-atividade.md)).
  - `Catalog::feed` lê `feed/activities` na base openapi (`deviceType=BROWSER`
    e locale do contexto), normaliza `NEW_ALBUM_RELEASE` em `CatalogItem` de
    álbum/single/EP e `NEW_HISTORY_MIX` em `playlist`/`mix` com capa em ticket,
    e devolve `CollectionFeedResult { entries, unseen_total, images }` com o
    molde de capa quadrado; `images` ausente vira placeholder na UI.
  - Atividade de tipo desconhecido, sem payload ou sem data válida é pulada;
    lista vazia não é erro; `seen` ausente conta como visto; `unseen_total`
    vem de `stats.totalNotSeenActivities` e, sem o stat, conta as entradas
    devolvidas. `limit` 1–100, padrão 20; sem sessão de usuário responde
    `unauthorized` antes da rede.
  - Capability `collection.feed` anunciada só com `Catalog` no despacho; sem
    cursor porque a origem não expõe página.
- Wire 1.21 no core (`talune-protocol` 0.19.0, artefato do protocolo):
  `collection.mixes { limit?, cursor? }` devolve os mixes pessoais e favoritos
  do usuário numa chamada, como `CatalogPage` com seções `mix_list`, para a tela
  "Mixes e rádios" não filtrar a home
  ([spec](docs/specs/2026-11-09-colecao-mixes.md)).
  - `Catalog::mixes` lê `pages/my_collection_my_mixes` (BROWSER, fallback
    DESKTOP), reaproveita `normalize_v1_page_with_title` e mantém só seções
    `mix_list`; item é `playlist` com `subtype=mix` e capa em ticket
    (`image_ticket`), nunca URL assinada.
  - `cursor` continua a página do módulo pelo mesmo caminho de `catalog.more`;
    `limit` 1–100, padrão 20; sem sessão de usuário responde `unauthorized`
    antes da rede; página vazia devolve `sections: []`.
  - Capability `collection.mixes` anunciada só com `Catalog` no despacho. Rádio
    não entra: a fonte não tem rádio salvo.
  - Params e resultado reaproveitam `SaveLaterListParams` e `CatalogPage`, sem
    tipo novo.

- Wire 1.20 no core (`talune-protocol` 0.18.0): histórico de reprodução e
  adições recentes por álbum
  ([spec](docs/specs/2026-11-09-historico-e-adicoes-por-album.md)).
  - `library.history { limit?, cursor? }`: uma linha por execução elegível
    (completa ou ≥ 30 s, `PLAY_SECONDS_THRESHOLD`), mais nova primeiro, cursor
    opaco `played_at:id`; linha sem título (anterior ao schema 7) fica fora;
    `album_id` vem da faixa curtida ou da origem de álbum.
  - `library.recentAlbums { limit?, offset? }`: lista única de álbuns salvos ou
    com faixa curtida, ordenada pela adição mais recente entre álbum e faixas;
    `album_saved: false` traz as faixas curtidas na ordem do disco; faixa sem
    `album_id` e álbum sem título conhecido ficam fora.
  - Evento `library.historyChanged {}` depois de execução elegível, após
    `library.recentsChanged`. `Library::record_play_entry` devolve
    `PlayRecord { history, recents }`.
  - Schema 8 da `talune-library`: `favorites.album_title`, `track_number` e
    `volume_number`, aditivos e preenchidos pelo `library.sync`.

### Fixed

- `library.sync` falhava com `404` em `users//favorites/...` porque o composition
  root passava `""` como id do usuário. O core agora resolve o id pelo `uid` do
  token vivo da sessão (`V1Client::session_user_id`, `Dispatcher::with_session_api`):
  `library.sync`, `library.save` e `library.remove` sem id respondem
  `unauthorized` antes da rede, e `V1Client::favorite_*`, `add_favorite` e
  `remove_favorite` recusam usuário vazio ou fora de `[A-Za-z0-9_-]` sem montar a
  URL. Sem mudança de wire
  ([spec](docs/specs/2026-11-10-usuario-da-sessao-na-biblioteca.md)).
- `talune-api`: `image.get` de molde tenta 1280 e desce a escada de
  `image_limits` em ordem decrescente até o maior tamanho que a origem servir;
  403/404 descem, erro de rede propaga. A chave de cache vira
  `id:{id}:max`, estável para o maior tamanho disponível, então a segunda
  chamada acerta o cache sem repetir os 403. Ticket (URL assinada) segue
  inalterado.

### Changed

- Wire 1.19 no core (`talune-protocol` 0.17.0; artefato MINOR `0.1.1` → `0.2.0`).
  - `cover.quality` depreciada: `settings.get` devolve sempre `maximum`;
    `settings.set` aceita `economy`, `standard`, `high` e `maximum`, aplica
    `maximum` e devolve `maximum`. Valor fora do conjunto segue
    `invalid_request`. O hello anuncia a wire 1.19.
  - `image.get` e `video.get` usam sempre o maior degrau da escada (1280). O
    `size` explícito de `image.get` continua validado na escada e é ignorado no
    efeito; o valor salvo antigo de `cover.quality` não escolhe mais o lado.
  - `settings` ganha `cover.cache_budget_mb` (escada `256`/`1024`/`10240`/
    `30720` MiB, padrão `1024`) na `talune-library`.

### Added

- `talune-api`, `talune-engine-dispatch`: catálogo da wire 1.19.
  - `catalog.albumCredits { id }`: review de `albums/{id}/review` (404 =
    ausente, texto sem `<...>`/`[wimpLink]`, teto de 2000, `source` com
    fallback `TIDAL`) e créditos de `albums/{id}/credits` mais
    `items/credits` (100 por página, teto de 1000 faixas; `type: "video"` e
    id não numérico descartados; papel preservado verbatim).
  - `catalog.artist`: `latest_release` só para álbum com `release_date`
    entre o mesmo dia do ano anterior e hoje (UTC), `videos` por
    `artists/{id}/videos` e `similar_artists` por openapi (até 50 itens em
    3 páginas, `profileArt` incluído); falha de fonte omite a seção.
  - `catalog.explore` normaliza `pages/explore` e segue até 2 links
    `pages/explore_*`; `catalog.video` lê `videos/{id}` e monta
    `similar_videos` por `suggestedVideos`, com fallback nos vídeos do
    artista. Sem playback de vídeo e sem `image_id` 16:9, porque o molde da
    wire é quadrado.
  - `CatalogPage.feeds` vem de `header.vibes` (`STATIC`, `EDITORIAL`,
    `UPLOADS`); sem `vibes`, anuncia `for_you` e `editorial`. `uploads`
    segue sem fonte v1 (`invalid_request`) e fora das abas do guest.
  - Testes com servidor HTTP local para review/créditos, explorar, vídeo e
    fallback; dispatch cobre `albumCredits`, `explore` e `video`.
- `talune-api`, `talune-library`, `talune-engine-dispatch`: scrobble Last.fm
  opt-in da wire 1.19. Cliente assinado (MD5 próprio, `auth.getSession`,
  `track.updateNowPlaying`, `track.scrobble`) sem chave, token ou sessão no
  wire. Login pelo fluxo web com callback de loopback no core: `verification_uri`
  leva só a chave pública e o `cb`, o token chega só ao callback e vira sessão
  com `api_sig` dentro do core; `auth.getToken` é proibido. Sessão
  `{ key, username }` só no `SecretStore` injetado (conta `lastfm.session`);
  fila local na tabela `scrobbles` com reenvio e backoff de 60 s a 1 h; regra
  de 30 s, 50% ou 4 min e `now playing` no início da faixa. Capability
  `scrobble` só com `TALUNE_LASTFM_API_KEY` e `TALUNE_LASTFM_API_SECRET`;
  sem elas, `scrobble.*` responde `unsupported_method` com motivo.

- `talune-engine-dispatch`: `collection.saveLater`, `collection.saveLaterAdd`,
  `collection.saveLaterRemove` e `collection.purchases` respondem
  `unsupported_method` com motivo ("sem fonte na API do core") e
  `collection.extras` não é anunciada, conforme R8.

- `talune-api`, `talune-library`, `talune-engine-dispatch`: escrita de
  biblioteca e recentes por origem da wire 1.19.
  - `library.save` e `library.remove` (capability `library.write`) chamam a API
    de favoritos do usuário logado (`POST` e `DELETE` em
    `users/{id}/favorites/{tracks|albums|artists|videos}`, plural com queda
    para singular em 400) e a coleção v2 para playlist e mix
    (`my-collection/playlists/folders/add-favorites`/`remove` e
    `favorites/mixes/add`/`remove`). A escrita da API vem antes do espelho
    SQLite; erro de rede não altera o banco. Sem biblioteca local:
    `unsupported_method`; sem sessão: `unauthorized`.
  - `CatalogItem.saved` é preenchido no despacho a partir do espelho local:
    `true`/`false` só com `library.sync` já executado; sem isso, o campo fica
    ausente.
  - `library.recents` e `library.recentsRemove` leem e removem o agregado
    `recent_origins` (schema 6). `Dispatcher::observe_player_event` grava cada
    execução elegível (`completed` ou ≥ 30 s), agrega por origem, poda em 100 e
    exclui `search`, `library`, `section`, `unknown`, `mix`, `radio` e `video`.
    O evento `library.recentsChanged` sai por `Dispatcher::subscribe_events`.
  - `library.query` aceita `downloaded` e filtra no SQLite local.

- `talune-api`, `talune-engine-dispatch`: cache de capas com `cache.stats`,
  `cache.prune` e `cache.clear` (`scope: "covers"`) sobre o cache real de
  imagem e clipe de `Dispatcher::with_images`. Orçamento dividido em 1/3 para
  imagem e 2/3 para clipe, LRU por data de modificação, `max_bytes` efetivo em
  `cache.stats`, poda com o orçamento escolhido e contagem de removidos/bytes
  liberados. Capability `cache_covers` só é anunciada com capas, clipes e
  settings. `scope: "audio"` e os métodos de domínio da 1.19 fora desta fatia
  respondem `unsupported_method`.

### Fixed

- `talune-api`, `talune-engine-dispatch`: `ImageCache::store` podava com teto fixo (256 MiB de imagem, 50 GiB de clipe) e ignorava `cover.cache_budget_mb`, que só valia em `cache.prune`. O cache agora guarda o orçamento efetivo em átomo, dividido em 1/3 para imagem e 2/3 para clipe; o despacho reaplica o teto na inicialização e em cada `settings.set` de `cover.cache_budget_mb`, então gravação e `cache.stats.max_bytes` usam o mesmo limite.
- `talune-player`: `publish` clonava a fila inteira sob lock em todo evento, inclusive `position`, a cada tick. A fila agora é publicada só quando fila, índice ou origem mudam; o snapshot de estado continua sendo publicado antes de cada evento. `set_queue` vazia marca a fila antes do `stop`, para o evento `Stopped` não sair com a fila antiga.
- `talune-player`: testes de faixa curta liam snapshot depois que a faixa já tinha acabado. Os que leem durante a faixa usam 30 s; os de fim de faixa esperam `track.ended` e o estado `Stopped`.
- `talune-player`: `set_quality_preference` responde depois de aplicar. Antes era fire-and-forget e o snapshot lido logo após `with_library` às vezes mostrava `LOSSLESS` em vez da preferência gravada (teste `quality_requested_preference_persistence_and_play` instável).
- `talune-api`: capa de mix, rádio e daily não aparecia. O id `dummy-placeholder` de `graphic.images` escapava do filtro, virava o molde `dummy/placeholder` (403 no CDN) e ganhava da URL assinada. Agora placeholder com primeiro segmento `dummy` é ignorado e `graphic.images[].id` fica por último, depois do ticket.

### Added

- `talune-api`: discografia do artista paginável. As seções `top_tracks`, `albums`, `singles` e `compilations` de `catalog.artist` trazem `total` e `next_cursor`; `catalog.more` segue o cursor (`artists/{id}/albums?filter=` e `artists/{id}/toptracks`), avançando pela contagem bruta da página mesmo após o dedupe. Cursor continua opaco; sem mudança de wire.

- `talune-engine-dispatch`, `talune-player`, `talune-api`, `talune-library`: wire 1.17 (shuffle sem pivô, tiers e capas).
  - `queue.shuffle` com `pivot: null` explícito não ancora na faixa atual, mesmo tocando; a primeira faixa varia com a seed. Ausente mantém a âncora.
  - `quality_tier` ganha `hi_res_192` (24 bits e 176,4 kHz ou mais). `quality_label` de `HIGH` vira `AAC 320 kbps` e de `LOW`, `AAC 96 kbps`; lossless mantém o rótulo de formato. `HIGH` pedido sem código servido classifica como `lossy`.
  - `CatalogItem.quality_tier` derivado de `quality` (`catalog_quality_tier`) em álbum, faixa e itens da biblioteca.
  - Capa de mix e rádio: `mix_image` aceita URL pública não quadrada, `imageLinks[].href` e `graphic.images[]` (id `dummy` ignorado). URL assinada continua recusada.
  - Contagem de faixas do mix: `item_count` usa o total real da lista, depois as faixas entregues (lista completa) e só então `numberOfTracks` do cabeçalho.
  - `play` com `shuffle: true`: embaralha `tracks` com seed nova e sem pivô, começa na primeira da ordem, ignora `index` e marca a fila como embaralhada (`queue.unshuffle` restaura a ordem original). Substitui `queue.set` + `queue.shuffle` + `play`.
  - `track` devolve `artists` (`[{ id, name }]`, na ordem da API; fallback no `artist` único; entradas sem id ou nome são descartadas) e `album_id`.
  - Dependência `talune-protocol` 0.15.0. Spec em `docs/specs/2026-11-08-v1-17-core-shuffle-tiers-covers.md`.

- `talune-player`, `talune-engine-dispatch`, `talune-library`: lacunas do player da wire 1.16.
  - Mute: `SetMute`, `apply_volume` aplica 0.0 quando mudo em qualquer saída inclusive exclusiva, volume preservado ao desmutar, snapshot e eventos com `muted`.
  - Respostas síncronas: `volume.set`, `mute.set` e `quality.set` aplicam antes de responder e devolvem snapshot atualizado; `queue.set` bloqueia até aplicação na thread.
  - Trava de volume: snapshot expõe `volume_locked` (`exclusive || volume_forced`) e `volume_lock_reason` (`exclusive`, `forced`).
  - Play com índice: início direto na faixa N, validação de limite (`invalid_request` fora do intervalo); ausência de `quality` preserva a preferência pedida.
  - Preferência de qualidade: persistida no SQLite em `talune-library` (`settings.quality.requested`), schema v4; `quality.set` atualiza preferência; `play` com qualidade explícita não altera a preferência gravada.
  - Normalização de qualidade da API: `talune-api` normaliza `HIRES_LOSSLESS`/`HIRES`/`MAX` no catálogo; `MQA` é rejeitado.
  - Shuffle sem âncora: fila nova sem pivot nem faixa tocando sorteia primeira faixa variando com a seed.
  - Spec em `talune-protocol/docs/specs/2026-11-08-v1-16-player-gaps.md`.

- `talune-api`: `Catalog::home` roteia por `feed` da wire 1.15. `for_you`
  (ausente ou explícito) mantém `pages/for_you` como fonte primária logada,
  com fallback `pages/my_collection_my_mixes` e base `pages/home`; `editorial`
  consulta `pages/staff_picks` e responde `invalid_request` quando a página não
  existe ou volta vazia; `uploads` não tem fonte comprovada e responde
  `invalid_request` antes de pedir token; `feed` desconhecido não normaliza e
  responde `invalid_request`. O hello anuncia sempre `catalog.feeds`. Dedupe passa a ser por seção, o teto de seções
  sobe de 12 para 24 e `COMPACT_GRID_CARD` do v2 vira `layout: "compact"`.
  `limit` continua sendo limite por seção. Spec em
  [specs/2026-11-07-home-feed.md](docs/specs/2026-11-07-home-feed.md).
- Wire 1.13 no core (protocolo `0.11.0`, artefato `0.1.1`): `repeat.set`
  valida `Off`/`All`/`One`, é idempotente e ecoa em `status.repeat` e
  `playback.state`. `previous` acima de 3000 ms reinicia a faixa; no limite
  ou abaixo volta uma. `next` manual com `One` avança; o fim natural com
  `One` continua repetindo. Duração desconhecida publica 0. Fim de fila
  guarda a posição final. `position` não sai com `buffering == true` e volta
  quando o buffering cai. `track` devolve `TrackDetail` sem chave fora da
  tabela e sem `image_id` que contenha `://`. `track.started` aceita
  metadados opcionais por uma porta injetada, ausente por default.
  `Output::negotiated_format()` default `None`: sem formato negociado,
  `bit_perfect` fica falso e `output`/`converted` são omitidos.

### Fixed

- `talune-api`: sessão irrecuperável sem refresh token derruba a sessão
  (`lose_session`) ao expirar ou ao renovar, em vez de deixar o
  `LoginManager` em `LoggedIn` com playback sempre falhando.
- `talune-api`: token de `client_id` diferente da `Config` falha fechado em
  `valid_tokens` e `refresh`: sem chamada de rede e com a sessão derrubada,
  em vez de enviar refresh token de outro client com o grant deste.
- `talune-api`: `start_device_login` valida `verification_uri` e
  `verification_uri_complete` como URL absoluta `https` com host e recusa com
  `Internal`, em vez de devolver URI sem esquema ao chamador.

### Added

- `crates/talune-engine-dispatch` (S2–S9): `pause`, `resume`, `stop`, `seek`,
  `next`, `previous`, `volume.set`, `exclusive.set`, `device.select`, `play`,
  `queue.set`, `queue.shuffle`, `queue.unshuffle`, `devices.list`, catálogo
  (`home`, `artist`, `album`, `playlist`, `more`), `quality.set`, `search`,
  `suggest`, `track`, `lyrics`, `library.query`, `library.stats`,
  `library.sync`, `auth.status`, `auth.login`, `auth.complete`,
  `auth.logout`. Exaustividade: 33 métodos, zero `unsupported_method` fora do
  escopo (`ping`, `queue.unshuffle` — incluído — excluídos `cache.*`,
  `settings.*`, `session.*`). `shuffle_tracks` migrado para
  `talune-player::shuffle` (reexportado pelo playback); grafo do dispatch sem
  `talune-playback`.
- `crates/talune-engine-dispatch` (S0+S1): despacho de domínio portátil com
  `Dispatcher::new`, `dispatch` (`status`, `queue.get`), `snapshot()` e
  `capabilities()` vazio. Porta `QueueState` sem shuffle (`reset`, `snapshot`).
  Depende só de `talune-protocol` e `talune-player`; sem `talune-api`, sem
  `cfg` de plataforma, sem socket nem processo. `ping` e `session.*`
  respondem `unsupported_method`.

### Fixed

- `talune-engine-pipe`: `Supervisor::spawn` sobe o processo novo antes de
  encerrar o anterior. Falha no `spawn` mantém o filho saudável rastreado,
  em vez de matar o sidecar em uso e guardar um processo morto.
- `talune-engine-pipe`: o supervisor mantém no máximo um processo do sidecar
  vivo. `spawn` substitui o filho anterior pelo novo e colhe o antigo, e
  `try_start` é idempotente: não sobe outro processo enquanto o atual está
  vivo. `kill` encerra o processo rastreado. Corrige o vazamento medido no S4
  (pico de 3 processos e `kill` deixando o sidecar vivo).
- `talune-engine-pipe`: `session.open` sem resposta emite
  `Degraded(OpenTimeout)` e reconecta com backoff, em vez de anunciar
  `Online{Legacy}` para uma sessão que o servidor já criou.
- `talune-engine-pipe`: `session.subscribe` sem resposta é reenviado até três
  vezes; timeout persistente ou recusa emitem `Degraded`, fazem
  `session.close` best-effort e reconectam, em vez de deixar a conexão
  `Online{Session}` sem eventos.
- `talune-engine-pipe`: o close do cliente drena os eventos pendentes até a
  resposta de `session.close` ou o teto de 5 s, e então emite `Stopped` sem
  `Lost`. Corrige a perda de 143/200, 173/200 e 185/200 eventos medida no S4.
- `talune-engine-pipe`: `stop_and_shutdown` envia `stop` com teto de 500 ms,
  espera até 1 s pelo encerramento do sidecar e só então mata o processo. A
  ordem deixa de ser `stop` e `kill` imediatos, e o envio não fica sem teto.
  O `open` do pipe não ganhou espera bloqueante: instância ocupada retorna
  `ERROR_PIPE_BUSY`.
- Documentação: a spec de sessão passa a descrever o comportamento real do
  `seq` — evento de família filtrada não consome `seq` no servidor — conforme a
  medição S4 (§6: 0 `Gap` e 0 `Resync` em 500 eventos com assinatura só
  `playback`). `session.open` e `session.subscribe` sem resposta agora
  reconectam.

### Added

- `crates/talune-engine-pipe`: transporte do engine com framing JSON Lines,
  cliente do named pipe por SID, handshake com capacidades versionadas, id de
  sessão, snapshot na conexão, `seq`, `Resync`, `Subscribe`, encerramento
  anunciado, supervisão do sidecar e `FakeConnector`. O crate não depende de
  `talune-api` nem de `talune-player`; o backend de pipe é Windows e o restante
  compila nos cinco alvos. Contrato em
  `docs/specs/2026-11-04-engine-pipe-session-protocol.md`.
- Seleção de formato pelo `trackManifests` (OAS THIRD_PARTY) com fallback
  para `playbackinfopostpaywall`: `V1Client.track_manifests` pede os codecs
  até o tier (`HEAACV1`, `AACLC`, `FLAC`, `FLAC_HIRES`), converte o
  documento json:api em `PlaybackInfo` e o playback usa a estratégia em
  `playback_manifest` (buffered, streaming e reload). Baixa entrega HE-AAC
  96 e Alta AAC-LC 320 de verdade; DRM continua recusa tipada. Spec em
  `docs/specs/2026-11-02-track-manifests-formats.md` e
  [ADR 0018](docs/adr/0018-track-manifests-format-selection.md).
- Troca de qualidade ao vivo no player: `Player::set_quality` mantém o tier
  pedido e recarrega a faixa atual nele, na posição ouvida, renegociando a
  saída quando o formato muda. Falha na recarga restaura o fluxo anterior e
  emite erro recuperável, sem parar a faixa. Contrato `quality.set` do
  protocolo v1.12. Spec em `docs/specs/2026-11-02-quality-set.md`.
- Conformidade com o wire v1.12: `crates/talune-player/tests/payload.rs` lê os
  fixtures `requests/quality.set.json`, `requests/quality.set.alias.json` e
  `events/track.started.quality.json` do pacote e prova que o core aceita o
  request, o alias `HI_RES` e o `track.started` com tier e rótulo. Spec em
  [specs/2026-11-03-protocol-v1.12-alignment.md](docs/specs/2026-11-03-protocol-v1.12-alignment.md).
- Origem da fila no player compartilhado: `PlayRequest` e `set_queue`
  carregam `source` (`QueueSource` do protocolo v1.11), guardado junto da
  fila e devolvido em `queue()`, `playback.state` e no snapshot `status`.
  Shuffle e unshuffle preservam a origem.
- Tier e rótulo de qualidade no player: `talune-player/src/quality.rs` deriva
  `quality_tier` (`lossy`, `lossless`, `hi_res`) e `quality_label`
  (`16-BIT 44.1KHZ`) do formato negociado com a qualidade pedida, publicados
  no snapshot `status` e no `track.started`.
- Volume forçado: `set_volume(volume, force)` com `force: true` trava a
  saída em volume 1.0 em qualquer modo e deixa o controle para o volume do
  sistema/dispositivo; o snapshot devolve `volume_forced`.
- Spec em `talune-protocol/docs/specs/2026-11-02-playback-source-quality.md`
  e ADR 0017.
- Planejado (sem implementação): capas de mix na home com prefetch e cache
  de 300 s, sem URL assinada no fio. Spec em
  `docs/specs/2026-11-01-mix-covers.md`.
- Planejado (sem implementação): persistência da fila entre reinícios
  (payload `v:1` com posição, seed, ordem original e repeat; restore
  pausado, sem autoplay). Spec em
  `docs/specs/2026-11-01-queue-persistence.md`.
- Planejado (sem implementação): tabela `playlist_tracks` (SQLite v4, só
  leitura) para filtros offline e detalhe de playlist; edições fora.
  Spec em `docs/specs/2026-11-01-playlist-tracks.md`.
- Planejado (sem implementação): troca de qualidade ao vivo no player, com
  recarga do manifesto no tier novo, seek na posição ouvida e renegociação de
  saída sem `format_unsupported` silencioso. Contrato em
  `talune-protocol/docs/specs/2026-11-02-quality-set.md`; desenho em
  `docs/specs/2026-11-02-quality-set.md`.
- Planejado (sem implementação): sorteio por escopo no core, com escolha
  determinística por seed sobre a biblioteca e origem devolvida. Integra a
  persistência da fila e depende dela para sobreviver a reinício. Contrato em
  `talune-protocol/docs/specs/2026-11-02-queue-shuffle-scope.md`; desenho em
  `docs/specs/2026-11-02-queue-shuffle-scope.md`.
- `talune-playback`: `queue::shuffle_tracks(tracks, seed, pivot)` público para
  embaralhar uma lista com seed u32 e pivot. Reutiliza o `StdRng` seedado e o
  Fisher-Yates de `Queue::shuffle`: pivot em primeiro, nenhuma faixa repetida
  ou perdida, lista vazia devolve lista vazia. `Queue::shuffle` passa a usar a
  mesma rotina. Spec em `docs/specs/smart-shuffle.md` §6.
- `talune-api`: `Catalog::home` usa a home personalizada do TIDAL para sessão
  de usuário: `pages/for_you` com `deviceType=BROWSER` e fallback `DESKTOP`,
  fallback `pages/my_collection_my_mixes` quando o `for_you` falha ou vem
  vazio, e `pages/home` como base/guest. Seções personalizadas vêm primeiro,
  com dedupe de item `(type, id)`, dedupe de seção `(kind, id)`, seções vazias
  omitidas e teto de 12 seções. Mix usa `playlist` com `subtype=mix` e imagem
  opaca. Spec em `docs/specs/2026-11-01-home-personalized.md`.
- `talune-api`: `Catalog::playlist` detecta id de mix (30 hex) e serve
  `pages/mix?mixId=...` com `MIX_HEADER`/`TRACK_LIST`, fallback
  `playlists/{id}` em 404. Playlist real resolve por `uuid` e capa
  `squareImage`. A capa do mix é pública quando existe; senão deriva da
  primeira faixa, sem URL assinada.
- `talune-api`: `image_id` recusa URL assinada, query, fragmento e userinfo;
  `mix_image` aceita `images`, `detailImages`, `mixImages` e campos públicos.
- `talune-library`: `Library::query` para álbuns, artistas, faixas, playlists e
  favoritos, com `limit` 1..100, `offset`, `total` e ordenação `added`,
  `alphabetical`, `release` e `artist`. Schema v3 acrescenta capa, data,
  duração, explicit, descrição e contagem. `LibraryError` tipado na abertura e
  `QueryError` na consulta. CLI `talune library query`. Spec em
  `docs/specs/library.md`.
- `talune-library`: `Library::search` para busca local com `types`, `sort`
  (`relevance`, `added`, `updated`, `alphabetical`, `release`, `artist`,
  `label`, `random`, `listen`), `reverse`, `limit` 1..100 e filtros
  `downloaded`, `hires`, `label` e `artist_id` no SQL. `SearchFilter` e
  `SearchRequest` são a entrada; `genre` é ignorado. Spec em
  `docs/specs/search.md` §8.
- `talune-api`: `SearchResults::from_entries` e `SearchResults::retain_types`
  reutilizam o ranking lexical e montam as seções da busca v1.9.
- `talune-player`: `previous` volta uma faixa na fila e reinicia a atual no
  primeiro item.
- `talune-player`: `playback.state` passa a carregar `position_ms` e
  `duration_ms`, emitido também na troca de faixa e no seek.

### Changed

- Documentação: ADRs, specs e planos deixam de apontar para caminhos de
  pesquisa não versionados e para arquivos de outros clientes. Decisões,
  medidas, formatos e avisos de licença ficam; a referência externa passa a ser
  descrita pelo comportamento observado.
- Semântica do volume forçado corrigida antes de qualquer release: o toggle
  ligado trava a saída em 1.0 em qualquer modo, em vez de destravar o volume
  de software no exclusivo. Semântica confirmada pelo usuário em 2026-11-02.
- Docs: o streaming AAC por segmento, com trim do init, está registrado como
  feito; as pendências (config SBR recusado cair para `Buffered`, validação de
  `LOW` em faixa real e seek HE-AAC não bit-exato) estão na §8 da spec, e o
  estado do streaming foi acertado em `docs/system.md`.
- Tier de qualidade passa a vir do formato **servido**: o manifesto já entrega
  `audio_quality` (`HI_RES_LOSSLESS`, `LOSSLESS`, `HIGH`, `LOW`), o `Source`
  expõe `served_quality()` e o player mapeia para `hi_res`, `lossless` ou
  `lossy`. Sem tier servido (engine antigo, BTS v1, fonte sem metadado) vale a
  derivação por formato e pedido. `quality_label` continua vindo do formato.
  Spec em `docs/specs/2026-11-02-served-quality-tier.md`.
- `talune-api`: item de `MIX_LIST` passa de `type=mix` para
  `item_types::PLAYLIST` com `subtype=mix`. O app só navega `artist`, `album`,
  `playlist` e `track`; `mix` era descartado. `catalog.playlist` agora resolve
  o mix por `pages/mix`, com fallback para `playlists/{id}`.
- `talune-playback`: `TidalResolver` ganha `with_fallback_sink`. Quando a
  abertura do `Streaming` falha por manifesto não-DASH, transporte ou decode,
  a mesma qualidade é reaberta em `Buffered` e o sink recebe
  `StreamFallback` (`unsupported|transport|decode`). Erros terminais (DRM,
  criptografia, credencial, tier, rate limit, cancelamento) não caem.
- `talune-player`: `Resolver::open_buffered` (default `open`) permite ao player
  reabrir uma source que falhou no meio da faixa pelo caminho completo, uma
  vez, a partir da posição ouvida.
- `talune-protocol` sobe para v1.12 (0.10.0): a dependência de workspace passa a
  declarar `version = "0.10.0"` junto do path, então um protocolo 0.11 ou um
  path divergente falha na resolução em vez de passar despercebido.
- `talune-player`: `quality::served_tier` usa `Quality::parse` do protocolo em
  vez de repetir os códigos aceitos, então `HI_RES` passa a valer como alias de
  `HI_RES_LOSSLESS` também no tier servido. Sem mudança para `HIGH`, `LOW`,
  `LOSSLESS` ou valor desconhecido.

- `talune-protocol` sobe para v1.8 (0.6.0).
- `talune-protocol` sobe para v1.9 (0.7.0): `search` ganha `scope`, `types`,
  `sort`, `reverse` e `filters`; a resposta continua `SearchResults`.

- `talune-api`/`talune-cli`: `desktop_session` e `sync-token` agora exigem a
  feature `legacy-desktop-session`, desligada por padrão. O release não compila
  o leitor de IndexedDB nem expõe o comando; o build de desenvolvimento liga com
  `--features legacy-desktop-session`. `regex` passou a ser dependência opcional.

### Added

- `talune-api`: login externo PKCE em duas etapas
  (`Auth::start_external_login` + `ExternalLogin::finish`) e
  `LoginFlow::External` no `LoginManager`, com `complete_external(login_id,
  callback_url)` que valida `state`, troca o `code` pelo `SecretStore`
  injetado, atualiza a sessão e emite `LoggedIn` uma vez. `Auth::login_external`
  continua como invólucro do CLI. Erros tipados para state inválido, URL vazia
  ou sem `code`, `access_denied`, `invalid_grant`, 429/5xx e corpo ilegível; a
  URL de callback não é logada nem persistida. Spec em `docs/specs/auth.md`.
- Catálogo v1.6 no core (`talune-api/src/catalog.rs`): `catalog.home`, `catalog.artist`, `catalog.album`, `catalog.playlist` e `catalog.more` com tipos do protocolo, sessão primeiro e `client_credentials` em memória só com `client_secret`, `guest_available()`, mapeamento v1/v2, dedupe, álbuns do mais novo para o mais antigo, `image_id` opaco + `ImageTemplate`, cursor opaco, erros `unauthorized`/`not_found`/`rate_limited`/`internal`, teto de 8 s e CLI `talune catalog-home`. Home real via `pages/home` (v1 200); v2 `HOME_FREE`/`HOME_STATIC` documentado como fallback (200 sem itens inline). Spec em `docs/specs/2026-10-31-catalog-guest.md`.
- `talune-api`: device login em duas etapas (`Auth::start_device_login` +
  `DeviceLogin::complete` cancelável por `LoginCancel`) e `LoginManager`
  (`login` idempotente, `cancel_login`, `logout` idempotente, `state`/`status`
  síncronos, eventos `Pending`/`LoggedIn`/`LoggedOut`/`Failed` por `broadcast`
  uma vez por transição); `Auth` opera sem sessão, refresh rejeitado
  (`invalid_grant` em 400/401) derruba a sessão via gancho síncrono e
  `Auth::refresh` grava só pelo `SecretStore` injetado; `Auth::login_device`
  segue como invólucro para o CLI (spec `2026-10-31-auth-device-login-split`,
  ADR 0015).

### Changed

- Core compila contra `talune-protocol` 0.2.0 (v1.4): `StatusSnapshot.seq`
  opcional é aceito; `response.method`, `event.seq`, `volume.set` e `previous`
  são aditivos e não mudam o player.
- Playback v1 recusa `licenseUrl`, `drmData`, `ContentProtection` e BTS
  cifrado com erro tipado (`DrmUnavailable`/`Encrypted`), sem buscar licença,
  iniciar CDM ou cair de tier para contornar proteção (ADR 0012).
- BTS e DASH FLAC em claro seguem funcionando; cache, seek e streaming não
  mudam.
- AAC passa por `rusty_aac` 2.0.1 quando há `AudioSpecificConfig`: HE-AAC v1/v2
  com SBR/PS; fallback para Symphonia se o config for inválido.
- Arquivo/cache MP4 aplica trim de AAC por `edts/elst` ou `iTunSMPB` antes de
  entregar PCM; seek soma o priming.
- Download por `Range` retoma do primeiro byte ausente após corpo interrompido,
  5xx ou 429, com três tentativas.

### Removed

- Caminho `OLD_AES`: `decryption.rs`, master key, `prepare_legacy`, comando
  `decrypt-probe` e dependências `aes`/`cbc`/`ctr`. `legacy=true` agora retorna
  `PlaybackError::Encrypted`.

### Fixed

- Docs sincronizados com o streaming DASH: `AGENTS.md`, `docs/route.md`,
  `docs/status.md`, `specs/audio-engine.md`, `specs/playback.md`,
  `specs/security.md` e `specs/credentials.md` (Task 23 parcial, contagem de
  testes, fronteiras de engine, `SecretStore` por plataforma).
- `StreamSource::open` cai para a rede quando o cache quente está corrompido
  (o arquivo inválido é removido e a faixa é baixada de novo).
- `total_frames` do streaming usa arredondamento em vez de truncamento, para
  o refetch não recusar a faixa por 1 frame de erro.
- `cleanup_parts` roda em `spawn_blocking` para não bloquear o executor na
  abertura da faixa.
- Teste `gapless_switch_clears_stale_buffering` drena a janela após o
  `TrackStarted`: o clear de buffering é emitido na iteração seguinte do
  player, então a coleta podia terminar antes dele (flake, sem bug de
  máquina de estados).
- `Ceiling`/`ladder` compilam com `Quality` sem `Copy` (protocolo passa a
  aceitar qualidade desconhecida); sem mudança de semântica.

### Added

- Auditoria de licenças de produto: MPL-2.0 em `symphonia*` e `option-ext`
  documentado como exceção com plano de saída; `r-efi` target-only e
  Unicode-3.0 registrados.
- `talune-api`: `store::{load,save,clear}_tokens_with(&dyn SecretStore)` para
  a plataforma injetar seu cofre; `default_store` segue só para CLI dev.
  `SecretStore` reexportado na raiz do crate.
- `talune-api`: `Auth::new(config, store)` exige `SecretStore` injetado;
  sessão em memória, refresh single-flight e `TokenSource` para o `V1Client`.
  `default_store` passa a devolver `Arc<dyn SecretStore>` e `SecretStore` exige
  `Send + Sync`.
- `talune-api`: access token só em memória no caminho refreshable; cofre grava
  refresh + metadados, migra `tokens.json` e reporta cofre corrompido.
- `talune-api`: `get_json` repete 429 com `Retry-After`, como `playback_info`.

### Changed

- Auth segue o padrão de mercado (ADR 0010): cliente mobile, PKCE com redirect
externo, escopos `r_usr w_usr`, sem secret.
- Auth segue a política de comunidade do ADR 0011: client ID Android público
documentado sem valor, storage por cofre, refresh single-flight e risco de
ToS explícito.
- CLI `logout` revoga no servidor e limpa o cofre; `status`, `sync-token` e
`import-token` usam o `SecretStore` do CLI.

### Added

- Auth: device code (`login --device`) e PKCE com redirect externo (`login --paste`).
- Auth: token no cofre do SO (Keychain no macOS) com migração do JSON em claro.
- Auth: `DEFAULT_CLIENT_ID` de device quando `TIDAL_CLIENT_ID` não existe.

- `talune-api`: `Credential`/`Candidates` para resolver client OAuth por env,
  com lista ordenada e rotação.
- `talune-api`: `Ceiling` mede e aplica o teto real de qualidade.
- `talune-api`: `PlaybackError` com mapeamento de `subStatus`
  (`4005`, `4010`, `4032`, `4033`, `4035`, `11001..=11003`).
- `talune-api`: `TokenSource` e refresh único em 401 para `playback_info` e
  chamadas JSON; token compartilhado entre clones.
- `talune-playback`: BTS por `Range` e OLD_AES em stream ficam opcionais;
  as faixas medidas (11344866, 14221362, 14230281, 251380837) usam DASH FLAC,
  então não há URL BTS para validar o caminho.
- `talune-playback`: parser DASH com `BaseURL`, `$Time$`, `$RepresentationID$`,
  `$Bandwidth$`, `SegmentList`, escolha de representação e recusa de
  `ContentProtection`.
- `talune-player`: `Source` pull-based, `DecodedSource`, `FileSource` e fim por
  `Pull::End`; `Resolver::open`.
- `talune-player`: `playback.state` e snapshot `status` carregam `buffering`
  opcional; rebuffer após 250 ms com um evento por transição e clear em
  play/pause/stop/seek/next e na virada de faixa.
- `talune-playback`: `StreamSource` DASH FLAC por segmento, ring PCM de 3 s,
  decode em thread, seek por segmento e cancelamento.
- `talune-playback`: `PartWriter` e write-through de cache em `.part` com
  commit atômico.
- `talune-playback`: escada de qualidade com `Ceiling` e refetch de URLs
  expiradas.
- `ttfs_bench` para medir tempo até o primeiro som, probe não-seekable e hash
  do PCM streamado.

### Changed

- `talune-api`: cliente público passa a enviar `client_id` no corpo do token
  exchange; `client_secret` virou opcional.
- `talune-api`: `valid_tokens` não cai mais em `client_credentials`; exige
  login de usuário para playback.

- `Decoded` movido para `talune-player`; `talune-playback` reexporta.
- Symphonia 0.5.5 para 0.6.1, com features mínimas (`flac`, `aac`, `isomp4`,
  `opt-simd`) e API de decode adaptada.
- Decode mantém PCM little-endian e store 16/32 com valid bits separados.
- Engine Windows, WASAPI, controller e daemon movidos para
  `talune-windows/engine` como `talune-windows-engine` e `taluned-win`.
- CoreAudio movido para `talune-apple/native`.
- CLI de playback envia comandos para `taluned-win`; o player interativo saiu
  do core. `--seconds` vai como `max_seconds` e o engine encerra após N segundos.
- Histórico de reprodução é gravado pelo `taluned-win` a cada `track.ended`.

### Removed

- `crates/taluned`, `talune-playback/src/player.rs`, `win.rs` e `mac.rs`.
- Gravação de histórico no CLI: `record_report` saiu junto com o player.

### Added

- Crate `talune-player`: player compartilhado com fila, preload, gapless, recuperação de device e eventos tipados do protocolo.
- Traits `Output`, `OutputFactory` e `Resolver`; `TidalResolver` em `talune-playback`.
- Spec de [player](docs/specs/player.md) reescrita para o player compartilhado.
- ADR 0007: player compartilhado no core.
- Dependência de `talune-protocol` por path; CI faz checkout do protocolo com `TALUNE_REPOS_TOKEN`.
- Spec de [decoding](docs/specs/decoding.md).
- ADR 0006: Symphonia 0.6 no decode portátil.
- Benchmark `decode_bench` e teste com fixture FLAC versionada.

### Fixed

- FLAC 16/44.1 e 24/96 preservam o hash PCM após a migração.
- AAC-LC preserva duração; diferença máxima de 1 LSB.
- `PREVIEW` de 30 s é recusado antes do download; cache hit não chama a API.
- Qualidade devolvida pela API é usada na chave de cache.
- DASH compara MIME exato e desfaz escape XML.
- MPD com `@duration` sem `SegmentTimeline` expande todos os segmentos; antes
  virava um único segmento e emitia `TrackEnded` falso.
- `UnexpectedEof` no caminho streaming vira erro de rede, não fim de faixa.
- Cancelamento do `SegmentReader` devolve `ConnectionAborted`, não
  `Interrupted`, para o Symphonia não re-tentar para sempre.
- Preload da próxima faixa só dispara nos últimos 30 s.
- Cache `.part` só é promovido com `init` + todos os segmentos.
- Cache e tokens não removem o destino antes do rename.
- OAuth valida `state` antes do 200 e fecha conexão ociosa em 5 s.
- `QueueState` não guarda mais nome de device.
- `OLD_AES` exige opt-in (`prepare_legacy`/`TALUNE_LEGACY=1`).
- `prepare` consulta o cache antes de `playbackinfo`; faixa em cache não
  chama a API.
- Faixa criptografada sem modo legado é recusada antes do download.
- Redirect OAuth aceita `[::1]`; `localhost` faz bind em `127.0.0.1` sem DNS.

### Fixed

- Duração de faixa transmitida AAC: o `elst` do init real da TIDAL chega com
  `duration` 0 e só priming, então `mp4::trim_from_moov` ficava sem `length` e
  o `StreamSource` caía na duração do MPD. Sem `elst`/`iTunSMPB` com tamanho,
  o trim agora preenche o comprimento útil com `mvex/mehd` (duração dos
  fragmentos menos priming), e `total_frames`, clamp de seek e limite de
  decode usam esse valor.

### Added

- Trava de contrato do play embaralhado explícito: `play` com `shuffle: true`
  preserva todas as faixas enviadas, sem teto — a fila explícita do cliente
  (Coleção › Músicas) monta a base completa paginando `library.query`, e o
  despacho embaralha sem cortar. O teto de 100 segue valendo só para o
  sorteio por escopo (`queue.shuffle` com `scope`, WIP). Teste
  `play_with_shuffle_keeps_every_explicit_track` em
  `crates/talune-engine-dispatch/tests/dispatch.rs`.

## [0.1.0] - 2026-10-27

### Added

- Núcleo portátil, CLI, biblioteca SQLite, playback e contrato inicial.
