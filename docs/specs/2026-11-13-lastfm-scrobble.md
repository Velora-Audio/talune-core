# Spec: scrobble Last.fm (fluxo desktop)

Data: 2026-11-13. Branch: `feat/lastfm-scrobble` (de `release/1.1.0`).
Repo: `talune-core`. Contrato atual: wire 1.24.
Skills: `spec-driven-development`, `api-and-interface-design`,
`security-best-practices`, `documentation-and-adrs`.

## Status

APROVADA PELO DONO em 2026-11-14 (wire 1.25). Em implementação na branch
`feat/lastfm-scrobble` (de `release/1.1.0`).

## 0. Contexto e divergência da spec antiga

`docs/specs/2026-11-09-videos-lastfm-explore.md` recomenda Last.fm **IR com
opt-in** (o "não ir" dela cobre playback de vídeo e capas animadas, não o
scrobble) e o §8 registra implementação com fluxo **web** com callback de
loopback, proibindo `auth.getToken`. O `LastFmClient` e o `ScrobbleService`
anteriores seguiam esse fluxo.

Esta spec muda o fluxo por decisão do dono: **fluxo desktop**
(`auth.getToken` → autorização no navegador → `auth.getSession`). O request
token aparece na URL de autorização e é de uso único e curta duração; nunca
é persistido — só a session key vai ao cofre. Tarefa de migração cobre
ajustar `talune-api/src/lastfm.rs`, `talune-engine-dispatch/src/scrobble.rs`
e o `FakeDaemon` do protocolo.

## 1. Objetivo

Scrobble opt-in das faixas tocadas no Last.fm, nos cinco alvos, com regra
oficial de elegibilidade, fila offline persistida e segredo fora do WebView.

## 2. Fluxo de auth (desktop)

1. `scrobble.login` chama `auth.getToken` (`api_key`, `api_sig`, `format=json`).
2. Core abre no navegador do sistema:
   `https://www.last.fm/api/auth/?api_key=<key>&token=<request_token>`.
   O usuário autoriza o app na página do Last.fm.
3. `scrobble.complete { login_id }` chama `auth.getSession`
   (`token`, `api_key`, `api_sig`) e grava `{ key, username }` no
   `SecretStore` sob a conta `lastfm.session`. Antes da autorização responde
   `unauthorized` retryable; login desconhecido/expirado responde
   `invalid_request` (TTL 300 s, igual ao atual `LOGIN_TTL_SECS`).
4. `scrobble.logout` limpa cofre, login pendente e invalida callbacks em voo.

Proibições: session key nunca no wire, banco, log, fixture ou doc; nunca
cruza para o WebView (R1/R8, invariante 10 do core); `api_sig`/shared secret
nunca sai do Rust nem aparece em URL.

## 3. Regra de envio (R1, no core)

- Faixa precisa de 30 s ou mais (`duration_ms >= 30_000`).
- `track.updateNowPlaying` (`artist`, `track`, `album`, `duration`, `sk`)
  no início da faixa com metadado usável.
- `track.scrobble` (mesmos + `timestamp` = início da execução) entra na fila
  quando a posição passa de 50% da duração ou 4 min, o que vier primeiro.
- Metadados vêm do `TrackStarted` do player; sem eles, o core resolve por
  `track { id }` da API. Sem metadado usável, nada é enfileirado.
- Opt-in desligado = nenhum envio e nenhuma rede Last.fm.

## 4. Fila offline e retry

- Fila persistida em `talune-library` (tabela `scrobbles`, aditiva).
- Envio em background com backoff exponencial de 60 s a 1 h.
- Batch de até 50 por chamada `track.scrobble` (parâmetros indexados
  `artist[0..49]`, `track[0..49]`, `timestamp[0..49]`, ...). Baseline atual
  `BATCH_LIMIT = 10` sobe para 50.
- Só envia com sessão conectada; item enviado marca `sent`, falha marca
  `failed` e para a leva (tenta no próximo ciclo).

## 5. Assinatura e erros

- `api_sig` = MD5 dos parâmetros ordenados por nome (nome+valor
  concatenados) mais o shared secret. MD5 próprio já existe em `lastfm.rs`;
  sem dependência nova.
- Erros do Last.fm (`error` no JSON) e HTTP:
  - 9 (sessão inválida/expirada) → limpa sessão, publica desconectado,
    exige novo login. Não é retry cego.
  - 11/16 (indisponível/temporário) → retryable, volta à fila com backoff.
  - 29 (rate limit) e HTTP 429 → retryable, honra `Retry-After` (teto 1 h).
  - 14/15 (token não autorizado) → pendente, retryable no `complete`.
  - Demais 4xx → rejeição dura, sem retry.

## 6. Contrato (MINOR, wire 1.24 → 1.25)

Só adição de campo opcional, método ou capability (regra 2 do protocolo):

- `ScrobbleStatus` ganha opcionais `pending: Option<u32>` (itens na fila) e
  `enabled: Option<bool>` (opt-in). `connected`/`username` inalterados.
- Métodos `scrobble.status`, `scrobble.login`, `scrobble.complete`,
  `scrobble.logout` e capability `scrobble` inalterados.
- Toggle: `settings.get`/`settings.set` com chave de scrobble
  (ex.: `scrobble.enabled`, padrão `false`); sem biblioteca/settings o
  serviço segue inativo.
- Fixtures novas no protocolo para status com pendentes e login desktop;
  `FakeDaemon` acompanha o fluxo `getToken`.

## 7. Divisão por repo

| Repo | Papel |
| --- | --- |
| `talune-protocol` | tipos (`pending`, `enabled`), fixtures, `FakeDaemon`, bump MINOR 1.25 + changelog |
| `talune-core` | `talune-api/src/lastfm.rs` (getToken/getSession desktop, batch 50, erro 9), `talune-engine-dispatch/src/scrobble.rs` (login/complete/logout, fila, backoff), `talune-library` (tabela `scrobbles`, contagem de pendentes), settings toggle |
| `talune-audio` | nada novo: `SecretStore`/DPAPI já injetado pelo composition root; validar conta `lastfm.session` no cofre Windows |
| `talune-client` | tela de configurações (toggle + conectar/desconectar + usuário + pendentes), composition root injeta `with_scrobble` + store nativo; só encena o estado da wire |

## 8. Plano de tarefas

1. Protocolo: `pending`/`enabled` em `ScrobbleStatus`, fixtures desktop, `FakeDaemon`, bump 1.25.
2. Core `lastfm.rs`: fluxo `getToken`/`getSession`, batch 50, erro 9 limpa sessão.
3. Core `scrobble.rs`: login desktop (abre navegador com token), `complete`, fila 50, backoff, `status` com pendentes.
4. Core `talune-library`: contagem de pendentes para o `status`.
5. Settings: chave `scrobble.enabled` (default `false`), gate no worker.
6. Testes: elegibilidade 30 s/50%/4 min, assinatura MD5, batch 50, erro 9/11/16/29, opt-in desligado sem rede, `complete` pendente/expirado.
7. Docs: `route.md`, `status.md`, spec do protocolo.
8. Gate: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo build --release`.

## 9. Decisões do dono (2026-11-14)

1. Fluxo desktop com `auth.getToken` confirmado — substitui o fluxo web.
2. Chave da API em `talune-core/.env` (`TALUNE_LASTFM_API_KEY`, `TALUNE_LASTFM_API_SECRET`); binário distribuído embute via `option_env!`, workflows de release passam `secrets.*`.
3. Toggle próprio: `scrobble.enabled` (padrão `false`) em `settings.get/set`.
