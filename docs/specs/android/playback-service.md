# Playback service Android

Última atualização: 2026-10-28. Estado: planejado.

## 1. Papel

O Android não usa um daemon em processo separado como o Windows. O equivalente
é um `MediaSessionService` em primeiro plano, dono do player e do device.

Nome do componente: `TalunePlaybackService`.
Módulo: `android/playback`.
Crate nativo: `talune-android-playback` via UniFFI.

## 2. Modelo

```
Compose phone/TV
      │
TalunePlaybackService (MediaSessionService)
      ├── Media3 ExoPlayer
      ├── TalunePlaybackService USB audio opcional
      └── talune-android-playback (Rust, FFI)
```

O serviço sobrevive à tela. A UI não abre device, não decodifica áudio e não
recebe token nem URL assinada.

## 3. Responsabilidades

- Sessão de mídia, notificação, lock screen, Android Auto e Bluetooth.
- Foco de áudio, interrupções e `AudioBecomingNoisy`.
- Fila e comandos de transporte.
- Device de saída: padrão do sistema, Bluetooth ou USB.
- USB host opcional: permissão, enumeração e backend USB.
- Bit-perfect só quando o formato negociado for igual ao decodificado; sem
  promessa universal em Android.

## 4. USB audio

O Android declara `android.hardware.usb.host` quando o build inclui USB audio.
O serviço roda em primeiro plano `mediaPlayback`.

A implementação é própria; nenhum código, asset ou layout de terceiro entra no
produto.

1. `UsbManager` enumera dispositivos.
2. Permissão explícita do usuário.
3. Interface de áudio USB é aberta em modo exclusivo quando possível.
4. Formato real é exposto na UI; fallback do sistema é visível.
5. Sem bypass de DRM.

## 5. Contrato

O serviço consome `talune-protocol`/FFI. Métodos e eventos são os mesmos do
resto do produto. A UI não fala com Media3 diretamente para lógica de catálogo.

## 6. Fora de escopo

- Processo residente separado.
- Bit-perfect universal.
- Bypass de Widevine.
- UI web ou runtime híbrido.
