# Roadmap

Última atualização: 2026-10-27. Rota: [route](route.md).

## Fase 0 — Protocolo (concluída)

Login, playbackinfo v1, manifest FLAC, descriptografia e probe validados pelo
CLI. ADR 0001 e 0002 aceitos.

## Fase 1 — Catálogo e fila (concluída)

SQLite, favoritos, busca multi-entidade, shuffle e fila persistida.

## Fase 2 — Áudio Windows (concluída)

Download em claro, cache FLAC, Symphonia, WASAPI exclusive, seleção de
dispositivo, prefetch e indicador de bit-perfect.

Pendências de qualidade: gapless auditável, 96/24 validado, recuperação de DAC
removido e streaming por range.

## Fase 3 — Multi-repo e contrato (em andamento)

- `talune-protocol` v0.1 com schema e fixtures.
- Core consumindo o contrato.
- `talune-ffi` com bindings Swift e Kotlin.
- Separação de engine e sinks: Windows e CoreAudio concluídos; FFI pendente.
- Primeira UI Windows.

Saída: app Windows usável no dia a dia, com core portátil e contrato estável.

## Fase 4 — Apple e Android

- macOS com CoreAudio.
- iOS com AVPlayer.
- Android e Android TV com Media3.
- Design tokens compartilhados.

Saída: mesma conta, mesma biblioteca e mesma fila em todas as plataformas.

## Fase 5 — Linux

- ALSA e PipeWire.
- Flatpak.
- Bit-perfect condicional ao grafo, com indicador honesto.

## Fase 6 — Saída de licenças MPL

- Remover `option-ext`/`dirs` do grafo normal.
- Trocar `symphonia` por decoder permissivo com paridade de FLAC, AAC-LC,
  HE-AAC, trim e DASH.
- Só remover a exceção do `THIRD-PARTY.md` quando o gate de licença estiver
  verde e a suíte de áudio não regredir.

Ver [ADR 0014](adr/0014-license-exceptions-and-exit.md).

## Fora do roadmap

- MQA.
- Atmos no modo legado.
- Bypass de Widevine, PlayReady ou FairPlay.
- Download de conteúdo protegido.
- Webview como UI principal.
