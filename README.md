# Talune Core

> Repositório privado: https://github.com/Velora-Audio/talune-core

Núcleo portátil do Talune: autenticação, catálogo, biblioteca, fila,
resolução de playback e decoding. Não contém UI, janela, dispositivo de áudio
ou ciclo de vida de aplicativo.

## Escopo

| Domínio | Responsabilidade |
| --- | --- |
| Autenticação | OAuth PKCE, refresh, armazenamento de token via `SecretStore` |
| Catálogo | busca, faixa, álbum, playlist, letras, rádio e mixes |
| Biblioteca | SQLite local, favoritos, downloads, histórico e fila |
| Fila | planejamento, shuffle com seed, repeat e persistência |
| Playback | resolução de fonte, manifesto e ticket opaco |
| Decoding | FLAC/AAC para PCM, usado apenas por adapters desktop |
| Contrato | tipos públicos em `talune-protocol` e superfície FFI |

Fora do escopo: WASAPI, CoreAudio, ALSA, Media3, AVPlayer, WinUI, SwiftUI,
Compose, notificações, tray, media keys e empacotamento.

## Crates

```
crates/talune-api        OAuth, v1/v2, manifests, sessão desktop
crates/talune-library    SQLite: favoritos, downloads, labels, histórico, fila
crates/talune-playback   download, cache, decode, fila e controller
crates/talune-cli        binário talune, cliente de desenvolvimento
crates/taluned           engine Windows em migração para talune-windows
```

`talune-playback` ainda contém `win.rs` e `mac.rs`. A migração para os repos de
plataforma está na rota. Até lá, trate esses arquivos como código em trânsito.

## Comandos

```powershell
$u=[Environment]::GetEnvironmentVariable('PATH','User'); $env:PATH="$u;$env:PATH"

cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release -p talune-cli

.\target\release\talune.exe status
.\target\release\talune.exe search "bob dylan" --limit 3
.\target\release\talune.exe library sync
.\target\release\talune.exe library stats
```

Áudio exige build release. Debug decodifica devagar demais.

## Fronteiras

- Core não conhece UI nem device de áudio.
- Core não grava token em arquivo: recebe um `SecretStore` da plataforma.
- Core não devolve URL assinada para a UI. Devolve ticket opaco ao adapter.
- Nenhum crate do workspace depende de crate de UI.
- Nenhum cliente importa tipo interno do core; só o contrato.

## Repositórios

| Repo | Papel |
| --- | --- |
| `talune-protocol` | contrato versionado, schema e fixtures |
| `talune-core` | este repo |
| `talune-windows` | engine WASAPI + app WinUI 3 |
| `talune-apple` | apps macOS e iOS |
| `talune-android` | apps Android e Android TV |
| `talune-design` | tokens, tipografia e assets |

A raiz `Velora Audio/` é um repo meta; só versiona configuração e skills.
`workspace/bootstrap.ps1` clona os irmãos nos
tags conhecidos.

## Segurança

- Nenhum token, JWT ou URL assinada em commit, log ou fixture.
- Nenhum bypass de Widevine, PlayReady ou FairPlay.
- `OLD_AES` existe apenas no modo legado experimental, opt-in e sem
  redistribuição.
- Código GPL/AGPL não entra no binário.

## Licença

Proprietária. Ver [LICENSE](LICENSE) e
[ADR 0004](docs/adr/0004-proprietary-license.md).

## Documentação

- [Rota](docs/route.md): estado real e próximo passo.
- [Arquitetura](docs/specs/architecture.md).
- [Decoding](docs/specs/decoding.md).
- [Status](docs/status.md).
- [Roadmap](docs/roadmap.md).
- [Índice](docs/README.md).
