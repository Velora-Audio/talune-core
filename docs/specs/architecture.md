# Arquitetura

Última atualização: 2026-11-01.

## 1. Visão

Talune é um cliente TIDAL third-party, desktop-first, com áudio bit-perfect e
UI nativa por plataforma. O produto é dividido em repositórios independentes
ligados por um contrato versionado.

```
Velora Audio/               repo meta: config e skills
  talune-protocol/          contrato, schema, fixtures
  talune-core/              núcleo Rust portátil
  talune-design/            tokens e assets
  talune-windows/           engine WASAPI + app WinUI 3
  talune-apple/             apps macOS e iOS
  talune-android/           apps Android e Android TV
```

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
- superfície FFI para Apple e Android.

O core não entrega:

- saída WASAPI, CoreAudio, ALSA ou Media3 (as plataformas implementam
  `Output` e `OutputFactory`);
- janela, tray, media keys ou notificação;
- empacotamento, assinatura ou atualização;
- URL assinada para a UI.

## 3. Transportes

| Plataforma | Transporte | Quem toca |
| --- | --- | --- |
| Windows | named pipe + JSON Lines, engine no repo Windows | engine WASAPI (implementa `Output`) |
| Linux | Unix socket + JSON Lines, engine separado | engine de áudio da plataforma (não existe no workspace) |
| macOS | UniFFI, core embutido | CoreAudio no adapter Apple (implementa `Output`) |
| iOS | UniFFI, core embutido | AVPlayer |
| Android/TV | UniFFI, core embutido | Media3 |

O contrato é o mesmo: `talune-protocol`. O transporte muda; a semântica não.
A decisão está na [ADR 0016](../adr/0016-transport-per-platform.md): contrato
único, core único e transporte por plataforma. IPC serve desktop com engine
separado; FFI serve mobile e macOS com o core no processo do app. A conformidade
entre os dois é provada pelos mesmos fixtures, não por compartilhar tipo de wire.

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
talune-design ──► apps
talune-protocol ──► core ──► apps
```

- Core depende de protocol, nunca de app.
- Core depende de protocol por path (`../talune-protocol`).
- App depende de protocol e de artefato do core, nunca de crate interna.
- Design não depende de código.
- Nenhum app depende de outro app.

## 6. Atualização

Core publica por tag:

- biblioteca e binários por plataforma;
- bindings Swift e Kotlin;
- `core.json` com versão, protocolo, capabilities e checksums.

App pina tag e hash. GitHub Actions e GitHub Releases são a única
infraestrutura. Não existe servidor próprio.

Windows pode atualizar o engine sem trocar a UI porque a fronteira é processo.
Mobile atualiza core junto com o app, por regra de loja.

## 7. Estado da migração

Windows e CoreAudio já saíram do core:

- engine, WASAPI, controller e named pipe em `talune-windows/engine`;
- CoreAudio em `talune-apple/native`;
- core mantém decode, player compartilhado, cache, catálogo, biblioteca e auth.

Pendente: validar CoreAudio em macOS real e implementar `talune-ffi` conforme
`docs/specs/2026-11-01-ffi-runtime-auth.md`. O transporte Unix de Linux é IPC,
não o caminho de macOS; macOS, iOS e Android usam FFI in-process
([ADR 0016](../adr/0016-transport-per-platform.md)).

## 8. CI

Core e protocol:

- `cargo fmt --all --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test`

O CI do core faz checkout de `talune-protocol` ao lado do core, com o segredo
`TALUNE_REPOS_TOKEN` (leitura no repo privado do protocolo).

Apps entram com build na primeira fatia de código.
