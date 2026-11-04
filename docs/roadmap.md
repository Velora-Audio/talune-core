# Roadmap

Última atualização: 2026-11-04. Rota: [route](route.md).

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

## Fase 3 — Multi-repo, contrato e cliente Tauri (em andamento)

- `talune-protocol` com schema e fixtures; wire 1.12.
- Core consumindo o contrato.
- `talune-engine-pipe` como transporte e `talune-engine-dispatch` como despacho
  de domínio portátil.
- Áudio nativo separado em `talune-audio`.
- `talune-client` com Svelte 5 e Tauri 2; composition root sobre o dispatch.

Saída: cliente Tauri no Windows sobre o root, com core portátil e contrato
estável.

## Fase 4 — Cliente nos cinco alvos

- macOS com CoreAudio de `talune-audio`.
- iOS com `AVAudioSession` e `AVPlayer` no plugin do cliente.
- Android e Android TV com Media3 no plugin do cliente.
- Design tokens compartilhados em CSS.

Saída: mesma conta, mesma biblioteca e mesma fila nos cinco alvos.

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
- Electron, Chromium embutido ou Node no runtime.
