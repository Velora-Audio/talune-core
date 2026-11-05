# Arquitetura

Última atualização: 2026-11-04.

## 1. Visão

Talune é um cliente TIDAL third-party com áudio bit-perfect, construído em
Svelte 5 + Tauri 2 para os cinco alvos. O produto é dividido em repositórios
independentes ligados por um contrato versionado.

```
Velora Audio/               repo meta: config e skills
  talune-protocol/          contrato, schema, fixtures
  talune-core/              núcleo Rust portátil e transporte
  talune-audio/             áudio nativo: sidecar WASAPI, cofre e CoreAudio
  talune-design/            tokens e assets
  talune-client/            shell Tauri, UI Svelte e composition root
```

`talune-windows`, `talune-apple` e `talune-android` estão arquivados e servem
de referência de comportamento.

## 2. Fronteira do core

Regra: **precisa de device de áudio, janela ou permissão de sistema? Não é
core.**

O core entrega:

- autenticação e sessão;
- catálogo, busca, letras, rádio e mixes;
- biblioteca SQLite;
- fila e planejamento;
- resolução de playback em ticket opaco;
- decoding portátil para PCM;
- player compartilhado (`talune-player`): fila, preload, gapless e recuperação
  de device, sobre os traits `Output` e `OutputFactory`;
- transporte do engine (`talune-engine-pipe`): pipe, framing, sessão,
  reconexão e supervisão do sidecar;
- despacho de domínio (`talune-engine-dispatch`, planejado): método do wire
  para API do core, parâmetro, erro e snapshot;
- normalização de dados do engine, incluindo `trackResult` e `lyricsResult`.

O core não entrega:

- saída WASAPI, CoreAudio, ALSA ou Media3 (`talune-audio` no desktop e o plugin
  do cliente no mobile);
- janela, tray, media keys ou notificação;
- empacotamento, assinatura ou atualização;
- URL assinada para a UI.

## 3. Transportes

| Plataforma | Transporte | Quem toca |
| --- | --- | --- |
| Windows | named pipe + JSON Lines; servidor em `talune-audio`, root em `talune-client` | sidecar WASAPI (`talune-audio`) |
| Linux | Unix socket + JSON Lines, sem engine no workspace | nenhum |
| macOS | core no processo do cliente Tauri; CoreAudio por `talune-audio` | `talune-audio/apple` |
| iOS | core no processo do plugin Tauri | `AVAudioSession`/`AVPlayer` no cliente |
| Android/TV | core no processo do plugin Tauri | Media3 no cliente |

O contrato é o mesmo: `talune-protocol`. O transporte muda; a semântica não.
O [ADR 0016](../adr/0016-transport-per-platform.md) fixou contrato único e
transporte por plataforma. O ADR 0004 da raiz emenda o mobile: in-process atrás
do plugin Tauri, sem UniFFI. O despacho de domínio é portátil e não vê socket,
pipe ou sessão.

## 4. Contrato

`talune-protocol` define:

- envelope JSON Lines (`hello`, `request`, `response`, `event`);
- versão `major.minor`;
- métodos e códigos de erro estáveis;
- capabilities;
- fixtures de conformidade.

Regras de evolução:

- minor adiciona campo opcional, método ou capability;
- major quebra e mantém janela de suporte;
- valor extensível usa código string, não enum fechado;
- cliente ignora campo desconhecido e consulta `capabilities`;
- toda mudança de semântica atualiza fixture.

## 5. Dependências

```
talune-protocol ──► talune-core ──► talune-client
talune-audio    ──► talune-client
talune-design   ──► talune-client
```

- Core depende de protocol, nunca de cliente.
- Core depende de protocol por path (`../talune-protocol`).
- `talune-audio` não depende de protocol nem de core; o adapter entre a porta
  de áudio e o contrato mora no consumidor.
- O composition root do cliente depende de protocol, core e áudio. O WebView
  não importa tipo interno do core.
- Design não depende de código.
- Não existe segundo cliente; `talune-client` é o único consumidor da UI.

## 6. Atualização

Core e áudio publicam por tag:

- crates do core e artefatos de áudio por plataforma;
- `talune-client` pina a tag do protocolo, a do core e a do áudio.

GitHub Actions e GitHub Releases são a única infraestrutura. Não existe
servidor próprio.

Windows pode atualizar o root sem trocar a UI porque a fronteira é processo.
Mobile atualiza core, áudio e app juntos, por regra de loja.

## 7. Estado da migração

Windows e CoreAudio já saíram do core:

- sidecar WASAPI, servidor do named pipe e DPAPI em `talune-audio/windows`;
- CoreAudio em `talune-audio/apple/apple-audio`;
- transporte do engine em `crates/talune-engine-pipe`;
- core mantém decode, player compartilhado, cache, catálogo, biblioteca e auth.

Pendente: implementar `talune-engine-dispatch` e o composition root do
`talune-client`, extrair os adaptadores portáteis do engine arquivado e validar
`StreamMode::Streaming` no WASAPI exclusive. Linux tem só contrato IPC.

## 8. CI

Core e protocol:

- `cargo fmt --all --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test`
- `cargo build --release`
- `cargo check --target aarch64-apple-darwin` (job `targets` em
  `macos-latest`; target instalado via toolchain; `x86_64-apple-darwin`
  omitido, fora dos alvos)

Matriz do job `test`: `ubuntu-latest`, `windows-latest`, `macos-latest`.

O CI do core faz checkout de `talune-protocol` ao lado do core, com o segredo
`TALUNE_REPOS_TOKEN` (leitura no repo privado do protocolo).

O cliente entra com build na primeira fatia de código: `npm run check`,
`vitest` e o workspace Rust do `src-tauri`.
