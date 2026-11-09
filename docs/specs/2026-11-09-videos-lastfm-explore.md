# Vídeos, Last.fm, Explorar (videos-lastfm-explore)

Data: 2026-11-09. Branch: `docs/specs-fase-10`. Repo: `talune-core`.
Contrato atual: wire 1.18. Skill: `spec-driven-development`.

## 1. Problema

Três frentes abertas: clipes de vídeo (metadados existem, playback é
incerto), scrobble Last.fm (auth e morada indefinidas) e aba Explorar.
Esta spec avalia cada uma com evidência e dá recomendação de ir/não ir,
incluindo ToS de fontes de terceiros e capas animadas da Apple Music.

## 2. Endpoints TIDAL (v1/v2) com evidência

| Necessidade | Endpoint | Evidência |
| --- | --- | --- |
| Metadados de vídeo | `GET v1 videos/{id}` | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:3242-3248` |
| Stream de vídeo | `GET v1 videos/{id}/playbackinfopostpaywall?videoquality=HIGH&playbackmode=STREAM&assetpresentation=FULL` → manifesto HLS (`application/vnd.apple.mpegurl`, master m3u8, variantes H.264 + AAC ADTS em TS) | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:3250-3273`; `docs/_reference/tidal-api.md:490` |
| Regra de proteção (vídeo) | DASH em vídeo, `EXT-X-KEY` diferente de `NONE`, `encryptionType` ≠ `NONE` → recusar, nunca descriptografar | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/manifest.rs:185-235` |
| Vídeos similares | openapi `videos/{id}/relationships/suggestedVideos?include=suggestedVideos,suggestedVideos.thumbnailArt,suggestedVideos.artists` (20/página), fallback `artists/{id}/videos` | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:3275-3304`; `docs/_reference/tidal-api.md:491` |
| Créditos de vídeo | existem (`videos/{id}/credits`, `contributors`), mas nenhum vídeo com conteúdo confirmou a forma | `docs/_reference/tidal-api.md:217,491` |
| Explorar | `GET v1 pages/explore` (módulo `PAGE_LINKS`: New → `pages/explore_new_music`, Top → `pages/explore_top_music`, Videos → `pages/videos`) | `docs/_reference/tidal-api.md:359` |
| Vídeos novos | `VIDEO_LIST` em New Arrivals; `pages/videos` com `MULTIPLE_TOP_PROMOTIONS type: VIDEO` | `docs/_reference/tidal-api.md:359` |
| Uploads à venda | `pages/UPLOAD_PAGE_PAYGATED_ALBUMS/view-all?vibe=uploads` ("Uploads for Purchase") | `docs/_reference/tidal-api.md:331` |
| Scrobble (referência 3º) | `POST https://ws.audioscrobbler.com/2.0/` `track.scrobble`/`updateNowPlaying` com API key do usuário, sessão via browser, fila em `scrobbles.json` | `labs/refs/pherber3__riptide/src/lastfm.rs:10,74,97-113` (MIT, `refs.json`); `src/app/playback.rs:69-102`; `README.md:68-70` |

## 3. Mudança de contrato proposta (MINOR, wire 1.19, sem bump nesta spec)

Só o que é navegação (ir). Playback de vídeo não entra na wire:

- Novo método `catalog.explore` (mesmos params da home, sem `feed`) —
  `pages/explore` normalizada como a home; capability `catalog.browse`
  (já existe) cobre.
- Novo método `catalog.video { id }` (detalhe + seção `similar_videos`)
  e seção `videos` em `catalog.artist` (`artists/{id}/videos`).
- Last.fm: novos métodos `scrobble.status`, `scrobble.login { }` (inicia
  auth por browser, devolve desafio como o login externo), `scrobble.complete`,
  `scrobble.logout`, capability `scrobble`. Nenhuma credencial Last.fm na
  wire além de fluxo opaco (mesmo padrão de `auth.device`).

## 4. Regra no core

- Explorar/vídeo-navegação: mesma normalização v1 da home (módulos
  desconhecidos omitidos, dedupe, teto, `image_id` 16:9 de vídeo sem
  padronizar tamanho — item sem `image_id` quando fora do molde).
- Last.fm mora no core (R6: vale para os cinco alvos): cliente de
  scrobble atrás de opt-in explícito (`settings`), fila persistente em
  SQLite (tabela `scrobbles` aditiva), envio em background com retry,
  `updateNowPlaying` + `scrobble` após ≥30 s ou 50% (mesma tolerância do
  §recents). API key: a do usuário (conta própria em
  `last.fm/api/account/create`, padrão da referência); segredo no cofre
  injetado (`SecretStore`), nunca em banco, log ou fixture.
- Playback de vídeo: NÃO no core. O core não tem demuxer HLS/TS nem saída
  de vídeo, e a invariante 9 proíbe devolver URL assinada ao adapter. Sem
  desenho de ticket opaco de vídeo (análogo ao `image_ticket` de 30 min),
  não há caminho honesto — fica WIP fora do core.

## 5. Fixtures e testes

- Fixtures: `explore` (PAGE_LINKS + 3 submódulos), `video-detail`
  (metadados + `suggestedVideos` 1 página + fallback `artists/{id}/videos`),
  `video-protegido` (manifesto com `EXT-X-KEY` → recusa), `scrobble`
  (fila com 2 pendentes, envio parcial).
- Testes: normalização do explore, fallback de similares, recusa de vídeo
  protegido sem rede de mídia, fila de scrobble com retry e opt-in
  desligado = nenhum envio.

## 6. Riscos/ToS e recomendação

- **Vídeo playback: NÃO IR no core.** Motivos: sem pipeline HLS/H.264 no
  workspace; URL assinada não cruza para o adapter (invariante 9); DRM
  (FairPlay/EXT-X-KEY) recusa tipada sem CDM. Ir só navegação
  (metadados + similares).
- **Last.fm: IR com opt-in.** API pública e documentada; chave do usuário;
  referência MIT (`pherber3__riptide`, `refs.json`) como padrão de fluxo,
  sem copiar código. Risco baixo; custo é fila + retry.
- **Explorar: IR.** Só leitura de página v1 já normalizada; risco mínimo.
- **Capas animadas da Apple Music: NÃO IR.** As refs `animart`,
  `fetchanimated`, `sully` e `apple-music-animated-artworks` estão no disco
  sem ficha em `refs.json` (44 entradas, nenhuma cobre esses caminhos):
  origem e licença não avaliadas. Regra do labs (`labs/AGENTS.md` §2: nada
  do diretório entra em produto) e ToS da Apple (artwork proprietário)
  vedam cópia, download ou redistribuição. Capa animada do produto é o
  `videoCover` do TIDAL (wire 1.18, já implementado).
- **Fontes GPL** (`lullabyX__sone`, `rojnwa__tidash`, `sonora-tui` em
  `refs.json`): só leitura, sem reutilização — nenhuma proposta desta spec
  depende delas.

## 7. WIP

- Playback de vídeo (ticket opaco de mídia + player nativo por alvo:
  decisão de arquitetura com o cliente, fora do core).
- `videos/{id}/credits` (sem dado real confirmado).
- `pages/videos` completo (MULTIPLE_TOP_PROMOTIONS) após `catalog.explore`.
- Report de perfil/conteúdo (`POST openapi userReports`): forma não
  confirmada (`docs/_reference/tidal-api.md:469`); sem escrita.

## 8. Implementado (wire 1.19)

- `catalog.explore` lê `pages/explore` com a normalização v1 da home. Para
  entregar novidades, segue até 2 links `pages/explore_*` do módulo
  `PAGE_LINKS` (New/Top), com dedupe de seção `(kind, id)`, dedupe de item,
  teto de 24 seções e caminho restrito a `pages/` fora de `pages/data/`.
  Gêneros em `PAGE_LINKS_CLOUD` ficam WIP: o contrato não tem tipo de item
  para link de página e o core não inventa seção.
- `catalog.video { id }` lê `videos/{id}` (título, artistas, duração,
  `explicit`, `releaseDate`) e monta `similar_videos` com
  `openapi videos/{id}/relationships/suggestedVideos?include=suggestedVideos,suggestedVideos.thumbnailArt,suggestedVideos.artists`
  em 1 página, removendo o próprio vídeo; lista vazia ou falha cai para
  `artists/{id}/videos` do artista do vídeo. Sem playback e sem URL assinada.
- Thumbnail de vídeo não vira `image_id`: o molde da wire é quadrado e o vídeo
  é 16:9; o item fica sem imagem até o contrato ganhar molde por proporção.
- `catalog.artist` emite `videos` por `artists/{id}/videos` (limite da
  página, grade).
## 8. Last.fm no core (implementado em 2026-11-09)

`scrobble.status`, `scrobble.login`, `scrobble.complete` e `scrobble.logout`
vivem no `talune-engine-dispatch`, com o cliente HTTP em
`talune-api/src/lastfm.rs`, a fila em `talune-library` (tabela aditiva
`scrobbles`) e a sessão no `SecretStore` injetado. Capability `scrobble`.

Endpoints públicos do Last.fm (`https://ws.audioscrobbler.com/2.0/`, POST de
formulário, `format=json`, `api_sig` = MD5 dos parâmetros ordenados mais o
segredo):

| Operação | Método | Parâmetros |
| --- | --- | --- |
| Trocar token por sessão | `auth.getSession` | `token`, `api_key`, `method`, `api_sig`, `format` |
| Now playing | `track.updateNowPlaying` | `artist`, `track`, `album`, `duration`, `sk` |
| Scrobble | `track.scrobble` | os mesmos mais `timestamp` |

Autorização pelo fluxo **web** do Last.fm, com callback de loopback no core:
`scrobble.login` sobe um `TcpListener` em `127.0.0.1:0`, monta
`https://www.last.fm/api/auth/?api_key=<chave>&cb=http://127.0.0.1:<porta>/lastfm/<login_id>`
e abre o navegador do sistema nessa URL. `verification_uri` no wire é essa
mesma URL: só a chave pública e o `cb`, sem token, assinatura ou sessão. O
fluxo desktop (`auth.getToken`, que põe o token de requisição na URL) é
proibido. O Last.fm redireciona o navegador para o `cb` com `?token=<token>`;
o token chega só ao callback do core, que chama `auth.getSession` com `api_sig`
assinado pelo segredo e grava `{ key, username }` em `SecretStore` sob a conta
`lastfm.session` — nunca no wire, banco, log ou fixture. O callback responde
uma página local e encerra; expira em 300 s. `scrobble.complete { login_id }`
confirma com `{ connected, username }`; antes do callback responde
`unauthorized` retryable, login desconhecido ou expirado responde
`invalid_request`. `scrobble.logout` limpa cofre, login pendente e invalida o
callback em voo por época.

Configuração: `TALUNE_LASTFM_API_KEY` e `TALUNE_LASTFM_API_SECRET` no ambiente
(ou `.env` local, fora do Git). Sem os dois, `Dispatcher::with_scrobble` não
cria o serviço: `scrobble.*` responde `unsupported_method` com motivo e a
capability não é anunciada. A conta de API é a do usuário, criada em
`https://www.last.fm/api/account/create`.

Regra de envio (R1, no core): a faixa precisa de 30 s ou mais; o scrobble entra
na fila quando a posição passa de 50% da duração ou de 4 min, o que vier
primeiro. `now playing` é enviado ao iniciar a faixa. A fila grava `played_at`,
tenta de novo com backoff exponencial de 60 s a 1 h e só envia com sessão
conectada. Metadados vêm do `TrackStarted` do player; sem eles, o core resolve
por `track { id }` da API. O worker só roda com o serviço ligado e não faz rede
sem sessão.
