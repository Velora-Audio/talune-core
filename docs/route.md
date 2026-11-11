# Rota do Talune Core

Atualizado em 2026-11-09. Este repositório inicia um histórico novo.

Leia este arquivo antes de qualquer tarefa. Se código e documento divergirem,
o código vence: corrija o documento antes de continuar.

## 1. Fase atual

- Core portátil compilando em Windows, Linux e macOS (CI).
- Cliente único em Svelte 5 + Tauri 2 para os cinco alvos. O `talune-client`
  ainda não existe no disco; nenhuma UI existe.
- Transporte do engine em `talune-engine-pipe`, dentro do core, com sessão
  versionada, snapshot, `Resync`, `Subscribe` e supervisão do sidecar. O
  servidor do named pipe vive em `talune-audio`.
- Despacho de domínio portátil em `talune-engine-dispatch` (planejado, irmão do
  pipe); o composition root fino fica no `talune-client` (ADR 0004 da raiz).
- Player compartilhado em `talune-player`, sobre traits de saída sem device.
- Áudio nativo em `talune-audio`: sidecar WASAPI, servidor do pipe, DPAPI,
  armazenamento de segredo e CoreAudio.
- Core consome `talune-protocol` por path, com a versão exigida declarada no
  workspace.

## 2. Implementado

| Área | Onde | Estado |
| --- | --- | --- |
| OAuth PKCE + refresh single-flight + cofre injetado | `talune-api/src/auth.rs`, `store.rs`, `secret.rs` | feito; o cliente ainda precisa injetar store nativo ([ADR 0011](adr/0011-community-auth-policy.md)) |
| Login device em duas etapas + `LoginManager` | `talune-api/src/auth.rs`, `auth/device.rs`, `auth/manager.rs` | feito; `start_device_login`/`complete` sem stdout nem navegador, `login()` idempotente, `logout()` idempotente, eventos `Pending`/`LoggedIn`/`LoggedOut`/`Failed` uma vez por transição, `Auth` sem sessão, refresh grava só pelo `SecretStore` injetado ([spec](specs/2026-10-31-auth-device-login-split.md), [ADR 0015](adr/0015-login-manager-in-core.md)) |
| Login externo PKCE em duas etapas | `talune-api/src/auth/external.rs`, `auth/manager.rs` | feito; `start_external_login` gera URL S256 sem rede, `ExternalLogin::finish` valida state e troca o code, `complete_external` grava e emite `LoggedIn` uma vez, `login_external` segue para o CLI ([spec](specs/auth.md)) |
| Sessão desktop (INTERNAL/PARTNER) | `desktop_session.rs` | feito, atrás da feature `legacy-desktop-session` |
| v1 catálogo/playbackinfo | `v1.rs` | feito; playbackinfo é fallback do `trackManifests` |
| v2 search/track/manifest | `v2.rs` | feito; `trackManifests` seleciona formato ([ADR 0018](adr/0018-track-manifests-format-selection.md)) |
| BTS + DASH em claro | `manifest.rs`, `dash.rs` | feito; cifra/DRM recusa com erro tipado ([ADR 0012](adr/0012-community-playback-drm-policy.md)) |
| DASH/AAC-LC (`HIGH`) | `talune-playback/src/dash.rs` | feito |
| HE-AAC/SBR (`LOW`) | `talune-playback/src/stream/decode.rs` | feito em arquivo/cache e streaming, com trim do init |
| Trim de AAC (`elst`/`iTunSMPB`) | `talune-playback/src/stream/mp4.rs` | feito em arquivo/cache e streaming |
| Download retomável por `Range` | `talune-playback/src/lib.rs` | feito para BTS/segmento |
| DASH FLAC/AAC por segmento + ring PCM | `talune-playback/src/stream` | feito; `Streaming` opt-in ([spec](specs/2026-11-02-aac-streaming.md)) |
| Cache write-through `.part` | `talune-playback/src/cache.rs` | feito |
| FLAC + AAC-LC (Symphonia 0.6.1) | `talune-playback/src/lib.rs` | feito |
| WASAPI shared/exclusive + bit-perfect | `talune-audio/windows/sidecar/src/win.rs` | feito |
| Controller (pause/resume/seek/next) | engine nativo aposentado | feito; migra para o root do `talune-client` sobre `talune-player` |
| Player compartilhado (fila, preload, gapless, recuperação, origem, tier de qualidade, volume forçado) | `crates/talune-player` | feito; sem saída de plataforma |
| SQLite: favoritos/downloads/labels/histórico/fila + listagem paginada (`library.query`) | `talune-library` | feito; spec em [specs/library.md](specs/library.md) |
| Busca multi-entidade + topResult/autocomplete | `search.rs` | feito |
| Shuffle com seed/pivot e escopos | `queue.rs` + CLI | feito |
| `resume` | CLI + library | feito |
| Histórico de reprodução | engine nativo aposentado | feito |
| Letras (texto e sincronizada) | `v1.rs` + CLI | feito |
| Cache de faixa LRU | `cache.rs` | feito |
| Preload da próxima faixa (últimos 30 s) | `crates/talune-player` | feito |
| Rádio, mixes e autoplay | `v1.rs` + `talune-player` | feito |
| Eventos do motor (broadcast) | `crates/talune-player` | feito |
| Shared com fallback + valid bits + volume | `talune-audio/windows/sidecar/src/win.rs`, `crates/talune-player` | feito |
| DAC por ID, retry, polling, pausa libera | `talune-audio/windows/sidecar/src/win.rs`, `crates/talune-player` | feito |
| `taluned-win` named pipe + JSON Lines | `talune-client` (root, planejado) e `talune-audio` (servidor) | servidor feito em `talune-audio`; root pendente |
| Transporte do engine (cliente) | `crates/talune-engine-pipe` | feito; framing, cliente do named pipe, handshake, sessão, snapshot, `seq`, `Resync`, `Subscribe`, encerramento anunciado, supervisão e fake server ([spec](specs/2026-11-04-engine-pipe-session-protocol.md)); lado servidor no `talune-audio` |
| Catálogo v1.6 no core (`home`, `artist`, `album`, `playlist`, `more`) | `talune-api/src/catalog.rs` + CLI `catalog-home` | feito no core; home de usuário usa `pages/for_you` antes de `pages/home`, com fallback `pages/my_collection_my_mixes`; adaptadores e cliente pendentes ([spec](specs/2026-10-31-catalog-guest.md), [home personalizada](specs/2026-11-01-home-personalized.md)) |
| Feed por aba na home (wire 1.15) | `talune-api/src/catalog.rs` | feito; `feed` `for_you`/`editorial`/`uploads`, desconhecido `invalid_request`, dedupe por seção, teto de 24 e `compact` ([spec](specs/2026-11-07-home-feed.md)) |
| Review e créditos de álbum (wire 1.19) | `talune-api/src/catalog.rs`, `talune-engine-dispatch/src/catalog.rs` | feito; `catalog.albumCredits` com review TiVo (404 = ausente, texto limpo), créditos do lançamento e por faixa (100 por página, teto de 1000), papel verbatim ([spec](specs/2026-11-09-album-review-credits.md) §8) |
| Enriquecimento de artista (wire 1.19) | `talune-api/src/catalog.rs` | feito; `catalog.artist` com `latest_release` (álbum do último ano em UTC), `videos` e `similar_artists` (openapi, até 50); falha de fonte omite a seção ([spec](specs/2026-11-09-artist-enrichment.md) §8) |
| Explorar e vídeo (wire 1.19) | `talune-api/src/catalog.rs`, `talune-engine-dispatch/src/catalog.rs` | feito; `catalog.explore` normaliza `pages/explore` e segue até 2 links `pages/explore_*`; `catalog.video` lê `videos/{id}` e monta `similar_videos` com fallback no artista; sem playback e sem thumbnail 16:9 ([spec](specs/2026-11-09-videos-lastfm-explore.md) §8) |
| Feeds guest (wire 1.19) | `talune-api/src/catalog.rs` | feito; `CatalogPage.feeds` de `header.vibes` e, sem ele, `for_you` + `editorial`; `uploads` sem fonte v1 segue `invalid_request` ([spec](specs/2026-11-09-guest-feeds.md) §8) |
| Bytes de capa (`image.get`) e ticket de mix | `talune-api/src/image_ticket.rs`, `images.rs`, `talune-engine-dispatch` | feito no core, com fetcher injetado nos testes; wire 1.19; molde começa em 1280 e desce a escada até o maior tamanho que a origem servir (403/404), erro de rede propaga e o `size` é validado na escada e ignorado; cache estável em `id:{id}:max`; o cliente consome por esquema de URI local ([spec](specs/2026-11-08-media-content.md) §13.3) |
| Capa animada (`video.get`, `video_cover_id`) e preferências de capa (`settings.get`/`settings.set`) | `talune-api/src/videos.rs`, `talune-library`, `talune-engine-dispatch` | feito no core, com fetcher injetado; wire 1.19; sempre 1280 e `cover.quality` depreciada (responde `maximum` e aceita os quatro valores antigos); o composition root chama `with_images(dir)` e `with_settings(path)` ([spec](specs/2026-11-08-media-content.md) §5) |
| Cache de capas (`cache.stats`, `cache.prune`, `cache.clear` com `scope: "covers"` e `cover.cache_budget_mb`) | `talune-api/src/cover_cache.rs`, `talune-engine-dispatch/src/cache.rs` | feito no core; imagem e clipe no diretório de `with_images` (subdiretório `video`), orçamento fechado `[256, 1024, 10240, 30720]` MiB com padrão 1024 dividido em 1/3 e 2/3; capability `cache_covers` só com capas, clipes e settings; `scope: "audio"` segue `unsupported_method` (spec do protocolo, `2026-11-09-v1-19.md` §2.2) |
| Scrobble Last.fm opt-in (`scrobble.status`, `login`, `complete`, `logout`) | `talune-api/src/lastfm.rs`, `talune-library` (tabela `scrobbles`), `talune-engine-dispatch/src/scrobble.rs` | feito no core; cliente assinado por MD5 próprio, sessão só no `SecretStore`, fluxo web com callback de loopback (o core abre o navegador; o token chega só ao callback; `auth.getToken` proibido), fila com backoff e `now playing`, regra de 30 s/50%/4 min; capability `scrobble` só com `TALUNE_LASTFM_API_KEY` e `TALUNE_LASTFM_API_SECRET` ([spec](specs/2026-11-09-videos-lastfm-explore.md) §8) |
| Coleção extra (`collection.saveLater*`, `collection.purchases`) | `talune-engine-dispatch/src/lib.rs` | `unsupported_method` com motivo e sem `collection.extras`; falta fonte em `talune-api` ([spec](specs/2026-11-09-collection-extra.md) §8) |
| Mixes do usuário (wire 1.21) | `talune-api/src/catalog.rs`, `talune-engine-dispatch/src/catalog.rs` | feito; `collection.mixes { limit?, cursor? }` lê `pages/my_collection_my_mixes` (BROWSER, fallback DESKTOP), filtra seções `mix_list` e reaproveita `CatalogPage`; capa em ticket, cursor de `catalog.more`, `unauthorized` sem sessão e capability `collection.mixes` só com `Catalog` ([spec](specs/2026-11-09-colecao-mixes.md) §8) |
| Feed de novidades (wire 1.22) | `talune-api/src/catalog.rs`, `talune-engine-dispatch/src/catalog.rs` | feito; `collection.feed { limit? }` lê `feed/activities` na base openapi, normaliza lançamentos e mixes em `CollectionFeedResult` com `seen` e `unseen_total`, pula atividade desconhecida ou sem parse, exige sessão e anuncia `collection.feed` só com `Catalog` ([spec](specs/2026-11-10-feed-por-atividade.md) §8) |
| Contrato de mensagens | `talune-protocol` | wire 1.23 (crate 0.21.0); core consome 0.21.0 |
| Metadado da faixa gravado em Recentes e histórico | `crates/talune-engine-dispatch` | feito; `observe_player_event` completa título, artista, álbum, capa e duração por `tracks/{id}` quando o `track.started` vem sem metadado; falha mantém o comportamento anterior ([spec](specs/2026-11-11-metadado-da-faixa-no-track-started.md)) |
| Capa da coleção nos Recentes | `crates/talune-engine-dispatch/src/covers.rs`, `library.rs`, `talune-library` | feito; origem `playlist` (mix incluído) grava a capa da coleção memorizada das páginas do catálogo e só cai na capa da faixa quando desconhecida; `library.recents` omite ticket `t:` expirado; sem rede nova e sem mudança de wire; detalhe cuja capa é a de uma das faixas não substitui a do cartão e `collection.feed` alimenta a memória ([spec](specs/2026-11-11-capa-da-colecao-nos-recentes.md) §6) |
| Faixa salva no `status`/`track.started` (wire 1.23) | `crates/talune-engine-dispatch` | feito; `saved?` do espelho local (`SavedState`), `wire_event` enriquece o evento; sem biblioteca ou marca o campo sai ausente ([spec](specs/2026-11-11-faixa-salva-no-status.md)) |
| Escrita de biblioteca (`library.save`, `library.remove`, capability `library.write`) | `talune-api/src/v1.rs`, `talune-library`, `talune-engine-dispatch/src/library.rs` | feito no core; API primeiro, espelho SQLite depois; playlist/mix na coleção v2; `CatalogItem.saved` sai do espelho local ([spec](specs/2026-11-09-artist-enrichment.md)) |
| Recentes por origem (`library.recents`, `library.recentsRemove`, evento `library.recentsChanged`) | `talune-library` (schema 6), `talune-engine-dispatch` | feito no core; `Dispatcher::observe_player_event` conta fim de faixa ou 30 s, poda em 100 e exclui origens sem destino ([spec](specs/2026-11-09-recents-by-origin.md)) |
| Faixas no histórico (schema 7) | `talune-library`, `talune-engine-dispatch` | armazenamento feito no core; `play_history` guarda título, artista, álbum, capa, duração, segundos e origem; leitura pela wire 1.20 em `library.history` ([spec](specs/2026-11-09-historico-faixas.md)) |
| Histórico e adições por álbum (wire 1.20, schema 8) | `talune-library/src/history.rs`, `recent_albums.rs`, `talune-engine-dispatch/src/library.rs` | feito no core; `library.history` por execução elegível com cursor opaco e evento `library.historyChanged`; `library.recentAlbums` junta álbum salvo e faixa curtida por `album_id`, ordenado pela adição mais recente ([spec](specs/2026-11-09-historico-e-adicoes-por-album.md)) |
| Fila persistida e boot pausado | `talune-library` (payload v1), `talune-player`, `talune-engine-dispatch` | feito no core; `Dispatcher` salva a fila, restaura no boot com faixa, posição, repeat e origem em `Paused`, sem abrir áudio ([spec](specs/2026-11-01-queue-persistence.md)) |
| Filtro `downloaded` de `library.query` | `talune-library`, `talune-engine-dispatch/src/library.rs` | feito no SQLite local; playlist devolve vazio (sem tabela de faixas) ([spec](specs/library.md) §7) |

## 3. Não implementado

Não afirmar que existe:

- Métodos da wire 1.19 fora desta fatia: `collection.saveLater`,
  `collection.saveLaterAdd`, `collection.saveLaterRemove` e
  `collection.purchases` respondem `unsupported_method` com o motivo "sem fonte
  na API do core"; a capability `collection.extras` não é anunciada. Os demais
  métodos da wire 1.19 estão na tabela de implementado: catálogo
  (`catalog.albumCredits`, `catalog.explore`, `catalog.video` e as seções novas
  de `catalog.artist`), `scrobble.*`, `library.save`/`library.remove`,
  `library.recents`/`library.recentsRemove` e o filtro `downloaded` de
  `library.query`. `cache.stats`, `cache.prune` e `cache.clear` só cobrem
  `scope: "covers"`; `scope: "audio"` segue `unsupported_method`. A aba
  `uploads` da home segue sem fonte v1 (`invalid_request`); o v2
  `home/feed/*` com `client_credentials` não foi medido.

- UI do cliente Tauri nos cinco alvos.
- Despacho de domínio (`crates/talune-engine-dispatch`) e composition root do
  `talune-client`; a decisão está no ADR 0004 da raiz.
- Áudio nativo de mobile (Media3 e `AVAudioSession`) no cliente.
- Streaming BTS por `Range` (DASH FLAC/AAC já existe).
- Alertas, notificações e novidades personalizadas.
- Gênero musical (a API não expõe).
- Capa animada na UI.
- Letras por palavra ou sílaba.
- Atmos, DRM, Widevine, PlayReady ou FairPlay.
- Playlist local própria.
- `queue.shuffle` com `scope`: a spec unificada pede resolver o item, montar
  a fila e devolver `source`. O código ignora `scope` e embaralha a fila
  atual. Parado: a biblioteca não guarda ordem original de álbum nem faixas
  de playlist, e a spec não decide catálogo contra favoritos locais, o
  algoritmo do índice do artista, o `title` de `source` da biblioteca, nem
  quando responder `unauthorized` ("sessão necessária") ou `not_found`.
  Sem persistência de seed/pivô/escopo, que já era pendência.
- Detalhe de mix no catálogo: o core resolve o item (`playlist` com
  `subtype=mix`) por `pages/mix?mixId=...` com fallback `playlists/{id}`
  ([home personalizada](specs/2026-11-01-home-personalized.md) §8); capa da
  home usa ticket de imagem servido por `image.get`
  ([media-content](specs/2026-11-08-media-content.md) §13.3; o cliente ainda
  precisa pedir os bytes); o core expõe, o cliente desenha.

## 4. Migração

Windows e CoreAudio já saíram do core. O destino final é `talune-audio` para o
áudio nativo e `talune-client` para o shell; a tabela registra onde cada item
está hoje.

| Item | Saiu de | Onde está hoje |
| --- | --- | --- |
| `taluned` | core | engine nativo aposentado; o binário é o root do `talune-client` (planejado) |
| `win.rs` | core | `talune-audio/windows/sidecar/src/win.rs` |
| `player.rs` | core | engine nativo aposentado; o controller migra para o root do `talune-client` |
| `mac.rs` | core | `talune-audio/apple/apple-audio/src/coreaudio.rs` |
| `app/src/engine/{wire,connector,supervisor,exit,fake}.rs` | app nativo aposentado | `crates/talune-engine-pipe` como transporte |
| despacho de domínio (`driver.rs`, `mod.rs`) | app nativo aposentado | `crates/talune-engine-dispatch` (planejado), portátil; o root fino fica no `talune-client` |

Pendente: implementar `talune-engine-dispatch`, começando por `status` e
`snapshot`, e validar `StreamMode::Streaming` no WASAPI exclusive (shared
validado em 2026-10-30). Linux tem contrato IPC, mas não tem engine nem cliente
no workspace.

## 5. Próximos passos

1. Criar `crates/talune-engine-dispatch` e implementar `status` e `snapshot`;
   depois mover os adaptadores portáteis do engine arquivado — auth, catálogo,
   biblioteca e fila —, um método por vez, com os testes.
2. Escrever o composition root do Windows no `talune-client`: `taluned-win`
   como target separado, com o loop de aceitação, o lock de instância e o
   bombeamento de evento.
3. Adicionar a porta `DomainHandler` no servidor de sessão do `talune-audio`;
   outro dono, em paralelo.
4. Adaptar a porta `Output` de `talune-audio` ao trait `talune-player` no root
   do cliente.
5. Validar `StreamMode::Streaming` em exclusive/DAC (shared validado em
   2026-10-30; default continua `Buffered`).

## 6. Comandos

```powershell
$u=[Environment]::GetEnvironmentVariable('PATH','User'); $env:PATH="$u;$env:PATH"

cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
cargo build --release -p talune-cli

.\target\release\talune.exe status
.\target\release\talune.exe sync-token
.\target\release\talune.exe library sync
.\target\release\talune.exe library stats
.\target\release\talune.exe search "bob dylan" --limit 3
.\target\release\talune.exe suggest "bob"
.\target\release\talune.exe shuffle albums --seed 7 --dry-run
.\target\release\talune.exe daemon status
```

`sync-token` só existe no build com `--features legacy-desktop-session`.

## 7. Invariantes

- Nenhum token, JWT, URL assinada ou client secret no Git.
- Nenhum código GPL/AGPL no binário.
- Produto proprietário (ADR 0004).
- O caminho legado viola os Termos de Uso da TIDAL (ADR 0002); não distribuir.
- `genre` está fora de escopo.
- Conteúdo com `licenseUrl`/`drmData`/`ContentProtection`/BTS cifrado recusa
  com erro tipado; sem licença, CDM, chave ou opt-in.
- Selo = `providers` do v2 (distribuidora/gravadora).
- Bit-perfect = formato negociado == formato decodificado; sem conversão.
- Sorteio sempre com seed determinístico; nada de `ORDER BY RANDOM()`.
- Core não conhece UI nem device.
- Player fala com a saída só pelos traits `Output` e `OutputFactory`.
- Cliente usa só o contrato pela UI; o WebView não importa tipo interno do core
  nem do protocolo.
- O composition root em Rust injeta o dispatch e o áudio; ele não mapeia método
  de domínio.
- Transporte não altera contrato: named pipe no Windows; no mobile, o core roda
  no processo do cliente, atrás do plugin Tauri (ADR 0004 da raiz).

## 8. Mapa do repositório

```
crates/talune-api       auth, v1/v2, manifests, cripto, sessão desktop
crates/talune-engine-dispatch  despacho de domínio portátil (planejado)
crates/talune-engine-pipe  transporte do engine: pipe, framing, sessão, supervisor
crates/talune-playback  decode, DASH, streaming por segmento, fila e cache
crates/talune-library   SQLite, sync, filtros, labels, histórico, fila
crates/talune-player    player compartilhado: fila, preload, gapless, recuperação
crates/talune-cli       binário talune
docs/specs              specs vivas
docs/specs/tidal        operações da API TIDAL
docs/adr                decisões
workspace               manifesto e bootstrap dos repos irmãos
```

## 9. Armadilhas conhecidas

- Token INTERNAL expira em ~4 h e não tem refresh. Abra o TIDAL desktop e rode
  `talune sync-token`.
- O dispositivo padrão desta máquina é o HDMI Odyssey, que falha. Use
  `--device "Alto-falantes (Realtek(R) Audio)"` ou um DAC.
- Realtek recusa 24/96 exclusivo (`UnsupportedFormat`).
- `target/` e caches locais não entram no Git.
- O controller é só Windows; comandos do CLI falham em outro SO.
- Docs antigos podem citar clientes nativos; a decisão vigente está nos ADRs
  0001, 0002 e 0004 da raiz.
