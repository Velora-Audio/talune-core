# Talune Core

> Crate consumida pelo [talune-app](https://github.com/Velora-Audio/talune-app), fixada por tag.

Núcleo portátil do Talune em Rust: autenticação, catálogo, biblioteca, fila,
resolução de playback e decode. Não contém UI, janela, dispositivo de áudio nem
ciclo de vida de app.

## Crates

| Crate | Papel |
| --- | --- |
| `talune-api` | OAuth PKCE, APIs do serviço e manifestos |
| `talune-library` | biblioteca local em SQLite |
| `talune-playback` | download, cache e decode FLAC/AAC |
| `talune-player` | fila, preload, gapless e recuperação |
| `talune-engine-pipe` | transporte do engine: framing, sessão e supervisor |
| `talune-engine-dispatch` | despacho dos métodos do protocolo |
| `talune-cli` | CLI de desenvolvimento (`talune`) |

## Fronteiras

- Não conhece UI nem dispositivo de áudio.
- Não grava token em arquivo: recebe um `SecretStore` da plataforma.
- Não entrega URL assinada à UI, só um ticket opaco ao adapter de áudio.
- Conteúdo protegido por DRM é recusado com erro tipado.

## Build

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release -p talune-cli
```

Use build release para tocar áudio: em debug o decode é lento demais.

## Testar playback

Requer `TIDAL_CLIENT_ID` no `.env` e uma conta com assinatura.

```sh
cargo run --release -p talune-cli -- login           # ou --device
cargo run --release -p talune-cli -- status
cargo run --release -p talune-cli -- probe <track-id> --quality LOSSLESS
```

O servidor rebaixa a qualidade em silêncio quando a conta não cobre o nível
pedido. Confira o campo `audioQuality` da resposta.

Mais comandos: `talune --help`.

## Documentação

[docs/README.md](docs/README.md) é o índice; [docs/route.md](docs/route.md) traz
o estado atual.

## Licença

FSL-1.1-ALv2 (source-available; cada versão vira Apache 2.0 dois anos após publicada). Ver [LICENSE](LICENSE).
