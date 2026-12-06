# Media3

## 1. Serviço

`MediaSessionService` no módulo `playback`.

- ExoPlayer.
- Sessão de mídia.
- Notificação com capa e controles.
- Foco de áudio.
- Interrupções.

## 2. Ticket

O serviço recebe ticket opaco do core.

1. Resolve ticket no adapter.
2. Cria `MediaItem` com URI e headers.
3. Prepara o player.
4. Nunca expõe URI à UI.

## 3. Eventos

O serviço traduz eventos do player para o contrato:

- `playback.state`
- `track.started`
- `position`
- `queue.changed`

## 4. Offline

Download fica no módulo de playback, com `DownloadManager` do Media3.
Proteção de conteúdo é responsabilidade da plataforma.

## 5. Testes

- Play/pause/seek.
- Notificação.
- Fone desconectado.
- Chamada recebida.
- Bluetooth.
- Android Auto quando aplicável.
