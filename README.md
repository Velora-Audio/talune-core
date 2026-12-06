# Talune Core

> Repositório privado: https://github.com/Velora-Audio/talune-core

Núcleo portátil do Talune: autenticação, catálogo, biblioteca, fila,
resolução de playback e decoding. Não contém UI, janela, dispositivo de áudio
ou ciclo de vida de aplicativo.

Versão atual: `1.4.5` (workspace `crates/`, ver `Cargo.toml`).

## Escopo

| Domínio | Responsabilidade |
| --- | --- |
| Autenticação | OAuth PKCE, refresh, armazenamento de token via `SecretStore` |
| Catálogo | busca, faixa, álbum, playlist, letras, rádio e mixes |
| Biblioteca | SQLite local, favoritos, downloads, histórico e fila |
| Fila | planejamento, shuffle com seed, repeat e persistência |
| Playback | resolução de fonte, manifesto e ticket opaco |
| Decoding | FLAC/AAC para PCM, usado apenas por adapters desktop |
| Coleções | playlists, pastas, guardar-depois, favoritos e capa |
| Conta | `account.me`, atividade, letras tipadas e scrobble Last.fm |
| Uploads | criação/remoção de releases e faixas, eventos, loja de downloads |
| Qualidade | fila, EQ, limiter e qualidade adaptativa |
| Contrato | tipos públicos em `talune-protocol` e despacho de domínio |

Fora do escopo: WASAPI, CoreAudio, ALSA, Media3, AVPlayer, shell Tauri, UI,
notificações, tray, media keys e empacotamento.

## Crates

```
crates/talune-api        OAuth, v1/v2, manifests, sessão desktop
crates/talune-library    SQLite: favoritos, downloads, labels, histórico, fila
crates/talune-playback   download, cache, decode, fila e controller
crates/talune-player     player compartilhado: fila, preload, gapless e recuperação
crates/talune-engine-pipe     transporte do engine: pipe, framing, sessão e supervisor
crates/talune-engine-dispatch despacho de domínio portátil: auth, catálogo, biblioteca, fila, conta, atividade, uploads
crates/talune-cli        binário talune, cliente de desenvolvimento
```

O sidecar WASAPI, o servidor do named pipe e o DPAPI vivem em
`talune-audio/windows`. O CoreAudio vive em `talune-audio/apple`. O core mantém
apenas decode portátil, catálogo, biblioteca, fila, cache, transporte e
despacho de domínio.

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
- O WebView do cliente não importa tipo interno do core; fala por comando Tauri.
- O composition root em Rust injeta o dispatch do core; não mapeia método de
  domínio.

## Repositórios

| Repo | Papel |
| --- | --- |
| `talune-protocol` | contrato versionado, schema e fixtures |
| `talune-core` | este repo |
| `talune-audio` | áudio nativo: sidecar WASAPI, pipe, DPAPI e CoreAudio |
| `talune-design` | tokens, tipografia e assets |
| `talune-app` | canal de distribuição; `client/` Svelte 5 + Tauri 2 (shell, UI, `engine/`) |

As antigas plataformas nativas foram aposentadas e não fazem parte do
workspace.

A raiz `Velora Audio/` é um repo meta; só versiona configuração e skills.
`workspace/bootstrap.ps1` clona os irmãos nos
tags conhecidos.

## Segurança

- Nenhum token, JWT ou URL assinada em commit, log ou fixture.
- Nenhum bypass de Widevine, PlayReady ou FairPlay.
- `OLD_AES` foi removido; BTS/DASH só tocam em claro. Conteúdo protegido recusa
  com erro tipado, sem licença, CDM ou chave.
- Código GPL/AGPL não entra no binário.

## Como testar playback

Pré-requisitos: `TIDAL_CLIENT_ID` no `.env` (PKCE público, sem secret) e uma
conta com assinatura.

```bash
cargo run --release -p talune-cli -- login          # padrão: PKCE mobile, colar URL
cargo run --release -p talune-cli -- login --device # device code (link.tidal.com)
cargo run --release -p talune-cli -- login --paste  # PKCE com redirect externo
cargo run --release -p talune-cli -- status         # confirma sessão e validade
cargo run --release -p talune-cli -- probe 251380837 --quality LOSSLESS
cargo run --release -p talune-cli -- playback 251380837 --quality LOSSLESS
```

`probe` baixa o manifesto, valida a URL e mede o stream. `playback` imprime o
playbackinfo tipado (qualidade pedida, qualidade devolvida, apresentação).

Qualidade: `LOW`, `HIGH`, `LOSSLESS` ou `HI_RES_LOSSLESS`. O servidor rebaixa em
silêncio quando a conta não cobre o nível; compare sempre o campo
`audioQuality` da resposta com o que foi pedido.

### Cache e download

O `prepare` grava a faixa decodificável em disco antes de tocar. Local:

```bash
cargo run --release -p talune-cli -- cache path
cargo run --release -p talune-cli -- cache stats
cargo run --release -p talune-cli -- cache clear
```

No macOS: `~/Library/Caches/Talune`. Cada faixa vira `<id>-<qualidade>.<ext>`
(`.m4a` para DASH, `.flac` para BTS). Não há streaming por range ainda: o
arquivo inteiro é baixado.

### Sessão legada (opcional, experimental)

Só para teste local com o app oficial aberto. Não tem refresh e expira em ~4 h:

```bash
cargo run --release -p talune-cli -- sync-token
```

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
