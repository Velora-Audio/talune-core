# Testes

## Core e FFI

- Testes Rust no `talune-core`.
- Fixtures de `talune-protocol`.
- Smoke de bindings Kotlin.

## Phone

- ViewModel unitário.
- Compose UI test.
- Media3 instrumentado.
- Teste em device real.

## TV

- Navegação por D-pad.
- Foco e overscan.
- Player em TV real ou emulador com áudio desabilitado.

## Matriz manual

| Caso | Esperado |
| --- | --- |
| Play/pause/seek | ok |
| Fone desconectado | pausa |
| Chamada recebida | pausa |
| Bluetooth | continua |
| Notificação | capa e controles |
| TV D-pad | foco sempre visível |
