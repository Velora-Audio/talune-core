# ADR 0001 — Dois provedores de playback

Status: superado em parte. Em 2026-10-25 o projeto passou a ser TIDAL-only;
o trait `PlaybackProvider` não foi implementado e o código usa `V1Client` com
`play_queue` (ver [0003](0003-ui-ipc.md)).

## Contexto

O TIDAL tem três caminhos distintos:

1. SDK oficial Android/iOS: playback completo com login de usuário, DRM, Atmos,
   offline. Licença Apache-2.0. Não existe SDK desktop.
2. API v1 legada: usada por clientes de terceiros. Entrega manifest BTS + FLAC,
   sem CDM no caminho de áudio. Não documentada.
3. Desktop oficial: cliente desktop com player nativo e Widevine.

## Decisão

Abstrair playback em `PlaybackProvider` com duas implementações iniciais:

- `LegacyV1Provider` — desktop (Windows primeiro), API v1 + FLAC, saída
  bit-perfect. Sem DRM/Atmos.
- `OfficialSdkProvider` — Android/iOS, SDK oficial, DRM/Atmos/offline.

`ConnectProvider` fica previsto para desktop remoto.

## Consequências

- O app não depende de um único caminho.
- Se o v1 quebrar, o mobile continua no SDK.
- Desktop não terá Atmos/DRM no MVP.
- O v1 é não oficial; risco de ToS/ban.
