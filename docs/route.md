# Rota do Talune Core

Atualizado em 2026-10-28. Este repositório inicia um histórico novo.

Leia este arquivo antes de qualquer tarefa. Se código e documento divergirem,
o código vence: corrija o documento antes de continuar.

## 1. Fase atual

- Core portátil compilando em Windows e Linux (CI).
- Migração para multi-repo iniciada; nenhuma UI existe.
- Engine Windows, WASAPI, controller e daemon já vivem em `talune-windows`;
  CoreAudio vive em `talune-apple`.
- Contrato inicial criado em `talune-protocol`; o core ainda não o consome.

## 2. Implementado

| Área | Onde | Estado |
| --- | --- | --- |
| OAuth PKCE + refresh | `talune-api/src/auth.rs` | feito |
| Sessão desktop (INTERNAL/PARTNER) | `desktop_session.rs` | feito |
| v1 catálogo/playbackinfo | `v1.rs` | feito |
| v2 search/track/manifest | `v2.rs` | feito |
| BTS + OLD_AES | `manifest.rs`, `decryption.rs` | feito |
| DASH/AAC-LC (`HIGH`) | `talune-playback/src/dash.rs` | feito; `LOW` HE-AAC fora |
| FLAC + AAC-LC (Symphonia 0.6.1) | `talune-playback/src/lib.rs` | feito |
| WASAPI shared/exclusive + bit-perfect | `talune-windows/engine/src/win.rs` | feito |
| Controller (pause/resume/seek/next) | `talune-windows/engine/src/player.rs` | feito |
| SQLite: favoritos/downloads/labels/histórico/fila | `talune-library` | feito |
| Busca multi-entidade + topResult/autocomplete | `search.rs` | feito |
| Shuffle com seed/pivot e escopos | `queue.rs` + CLI | feito |
| `resume` | CLI + library | feito |
| Histórico de reprodução | `talune-windows/engine` | pendente (`record_play` sem chamador) |
| Letras (texto e sincronizada) | `v1.rs` + CLI | feito |
| Cache de faixa LRU | `cache.rs` | feito |
| Prefetch da próxima faixa | `talune-windows/engine` | feito |
| Rádio, mixes e autoplay | `v1.rs` + engine | feito |
| Eventos do motor (broadcast) | `talune-windows/engine/src/player.rs` | feito |
| Shared com fallback + valid bits + volume | `engine/src/win.rs`, `player.rs` | feito |
| DAC por ID, retry, polling, pausa libera | `engine/src/win.rs`, `player.rs` | feito |
| `taluned-win` named pipe + JSON Lines | `talune-windows/engine` | feito |
| Contrato de mensagens | `talune-protocol` | v0.1 |

## 3. Não implementado

Não afirmar que existe:

- UI Windows, macOS, Android, iOS ou TV.
- Core consumindo `talune-protocol`.
- Superfície FFI (`talune-ffi`).
- Sinks Apple/Android nos repos de plataforma.
- Streaming por range e ring buffer.
- Gapless sem sleep de drain.
- macOS compilado ou testado.
- Alertas, notificações e novidades personalizadas.
- Gênero musical (a API não expõe).
- Capa animada na UI.
- Letras por palavra ou sílaba.
- Atmos, DRM, Widevine, PlayReady ou FairPlay.
- HE-AAC/SBR (`LOW`) no núcleo.
- Playlist local própria.
- Gravação de histórico no `taluned-win`.
- Corte por `max_seconds` no `taluned-win`.

## 4. Migração

Windows e CoreAudio já saíram do core:

| Item | Saiu de | Entrou em |
| --- | --- | --- |
| `taluned` | core | `talune-windows/engine` como `taluned-win` |
| `win.rs` | core | `talune-windows/engine` |
| `player.rs` | core | `talune-windows/engine` |
| `mac.rs` | core | `talune-apple/native` |

Pendente: validar CoreAudio em macOS real, criar `talune-ffi` e mover o
transporte Unix/macOS.

## 5. Próximos passos

1. Fechar `talune-protocol` v0.1 com fixtures e schema.
2. Criar `talune-ffi` e gerar bindings Swift e Kotlin.
3. Validar `talune-apple-native` em macOS real.
4. Primeira tela Windows sobre `taluned-win`.
5. Repos Apple e Android só quando houver fatia de UI.

## 6. Comandos

```powershell
$u=[Environment]::GetEnvironmentVariable('PATH','User'); $env:PATH="$u;$env:PATH"

cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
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

## 7. Invariantes

- Nenhum token, JWT, URL assinada ou client secret no Git.
- Nenhum código GPL/AGPL no binário.
- Produto proprietário (ADR 0004).
- O caminho legado viola os Termos de Uso da TIDAL (ADR 0002); não distribuir.
- `genre` está fora de escopo.
- Selo = `providers` do v2 (distribuidora/gravadora).
- Bit-perfect = formato negociado == formato decodificado; sem conversão.
- Sorteio sempre com seed determinístico; nada de `ORDER BY RANDOM()`.
- Core não conhece UI nem device.
- Cliente usa só `talune-protocol`; nunca tipo interno.

## 8. Mapa do repositório

```
crates/talune-api       auth, v1/v2, manifests, cripto, sessão desktop
crates/talune-playback  decode, DASH, fila e cache
crates/talune-library   SQLite, sync, filtros, labels, histórico, fila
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
- `prepare` ainda baixa a faixa mesmo com cache existente.
- Docs antigos podem citar clientes alternativos; a decisão vigente é ADR 0005.
