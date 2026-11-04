# Rota do Talune Core

Atualizado em 2026-11-03. Este repositório inicia um histórico novo.

Leia este arquivo antes de qualquer tarefa. Se código e documento divergirem,
o código vence: corrija o documento antes de continuar.

## 1. Fase atual

- Core portátil compilando em Windows e Linux (CI).
- Migração para multi-repo iniciada; nenhuma UI existe.
- Transporte decidido: contrato único e core único; Windows/Linux por IPC,
  macOS/iOS/Android por FFI in-process ([ADR 0016](adr/0016-transport-per-platform.md)).
- Transporte do engine em `talune-engine-pipe`, dentro do core, com sessão
  versionada, snapshot, `Resync`, `Subscribe` e supervisão do sidecar. O
  servidor do named pipe continua em `talune-audio`.
- Player compartilhado em `talune-player`, sobre traits de saída sem device.
- Engine Windows, WASAPI, controller e daemon já vivem em `talune-windows`;
  CoreAudio vive em `talune-apple`.
- Core consome `talune-protocol` por path, com a versão exigida declarada no
  workspace.

## 2. Implementado

| Área | Onde | Estado |
| --- | --- | --- |
| OAuth PKCE + refresh single-flight + cofre injetado | `talune-api/src/auth.rs`, `store.rs`, `secret.rs` | feito; app ainda precisa injetar store nativo ([ADR 0011](adr/0011-community-auth-policy.md)) |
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
| WASAPI shared/exclusive + bit-perfect | `talune-windows/engine/src/win.rs` | feito |
| Controller (pause/resume/seek/next) | `talune-windows/engine/src/player.rs` | feito; migração para `talune-player` pendente |
| Player compartilhado (fila, preload, gapless, recuperação, origem, tier de qualidade, volume forçado) | `crates/talune-player` | feito; sem saída de plataforma |
| SQLite: favoritos/downloads/labels/histórico/fila + listagem paginada (`library.query`) | `talune-library` | feito; spec em [specs/library.md](specs/library.md) |
| Busca multi-entidade + topResult/autocomplete | `search.rs` | feito |
| Shuffle com seed/pivot e escopos | `queue.rs` + CLI | feito |
| `resume` | CLI + library | feito |
| Histórico de reprodução | `talune-windows/engine` | feito |
| Letras (texto e sincronizada) | `v1.rs` + CLI | feito |
| Cache de faixa LRU | `cache.rs` | feito |
| Preload da próxima faixa (últimos 30 s) | `crates/talune-player` | feito |
| Rádio, mixes e autoplay | `v1.rs` + engine | feito |
| Eventos do motor (broadcast) | `talune-windows/engine/src/player.rs` | feito |
| Shared com fallback + valid bits + volume | `engine/src/win.rs`, `player.rs` | feito |
| DAC por ID, retry, polling, pausa libera | `engine/src/win.rs`, `player.rs` | feito |
| `taluned-win` named pipe + JSON Lines | `talune-windows/engine` | feito |
| Transporte do engine (cliente) | `crates/talune-engine-pipe` | feito; framing, cliente do named pipe, handshake, sessão, snapshot, `seq`, `Resync`, `Subscribe`, encerramento anunciado, supervisão e fake server ([spec](specs/2026-11-04-engine-pipe-session-protocol.md)); lado servidor no `talune-audio` |
| Catálogo v1.6 no core (`home`, `artist`, `album`, `playlist`, `more`) | `talune-api/src/catalog.rs` + CLI `catalog-home` | feito no core; home de usuário usa `pages/for_you` antes de `pages/home`, com fallback `pages/my_collection_my_mixes`; engine/app pendentes ([spec](specs/2026-10-31-catalog-guest.md), [home personalizada](specs/2026-11-01-home-personalized.md)) |
| Contrato de mensagens | `talune-protocol` | v1.12 no protocolo; core consome 0.10.0 |
| Ponte FFI de auth/catálogo | `docs/specs/2026-11-01-ffi-runtime-auth.md` | spec escrita; `talune-ffi` não existe |

## 3. Não implementado

Não afirmar que existe:

- UI Windows, macOS, Android, iOS ou TV.
- Superfície FFI (`talune-ffi`); a spec está em
  `specs/2026-11-01-ffi-runtime-auth.md`, sem código.
- Sinks Apple/Android nos repos de plataforma.
- Streaming BTS por `Range` (DASH FLAC/AAC já existe).
- Alertas, notificações e novidades personalizadas.
- Gênero musical (a API não expõe).
- Capa animada na UI.
- Letras por palavra ou sílaba.
- Atmos, DRM, Widevine, PlayReady ou FairPlay.
- Playlist local própria.
- Detalhe de mix no catálogo: o core resolve o item (`playlist` com
  `subtype=mix`) por `pages/mix?mixId=...` com fallback `playlists/{id}`
  ([home personalizada](specs/2026-11-01-home-personalized.md) §8); capa da
  home segue placeholder com prefetch planejado
  ([mix-covers](specs/2026-11-01-mix-covers.md)); engine expõe, app desenha.

## 4. Migração

Windows e CoreAudio já saíram do core:

| Item | Saiu de | Entrou em |
| --- | --- | --- |
| `taluned` | core | `talune-windows/engine` como `taluned-win` |
| `win.rs` | core | `talune-windows/engine` |
| `player.rs` | core | `talune-windows/engine` |
| `mac.rs` | core | `talune-apple/native` |
| `app/src/engine/{wire,connector,supervisor,exit,fake}.rs` | `talune-windows/app` | `crates/talune-engine-pipe` como transporte; o despacho de domínio (`driver.rs`, `mod.rs`) fica no app até a migração do cliente |

Pendente: implementar `talune-ffi` conforme a spec de runtime/auth e validar
`StreamMode::Streaming` no WASAPI exclusive (shared validado em 2026-10-30).
Linux tem contrato IPC, mas não tem engine nem app no workspace.

## 5. Próximos passos

1. Implementar `talune-ffi` e os bindings Swift/Kotlin conforme
   [spec](specs/2026-11-01-ffi-runtime-auth.md); desbloqueia Apple e Android.
2. Integrar a branch `feat/catalog-home` do engine Windows à linha principal e
   validar `auth.*`/`auth.changed`/`catalog.*` contra o core; app desenha a home
   deslogada e o login real.
3. Engines Windows e Apple implementarem `Output`/`OutputFactory` e usarem `talune-player`.
4. Validar `StreamMode::Streaming` no `talune-windows/engine` em exclusive/DAC
   (shared validado em 2026-10-30; default continua `Buffered`).
5. Primeira tela Windows sobre `taluned-win`.
6. Repos Apple e Android só quando houver fatia de UI.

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
- Cliente usa só `talune-protocol`; nunca tipo interno.
- Transporte não altera contrato: IPC em Windows/Linux, FFI em macOS/iOS/Android
  ([ADR 0016](adr/0016-transport-per-platform.md)).

## 8. Mapa do repositório

```
crates/talune-api       auth, v1/v2, manifests, cripto, sessão desktop
crates/talune-engine-pipe  transporte do engine: pipe, framing, sessão, supervisor
crates/talune-playback  decode, DASH, streaming por segmento, fila e cache
crates/talune-library   SQLite, sync, filtros, labels, histórico, fila
crates/talune-player    player compartilhado: fila, preload, gapless, recuperação
crates/talune-cli       binário talune
crates/talune-ffi       ponte UniFFI (planejada; spec 2026-11-01)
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
- Docs antigos podem citar clientes alternativos; a decisão vigente é ADR 0005.
