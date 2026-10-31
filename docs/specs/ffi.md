# FFI

## 1. Papel

Superfície do núcleo para apps Apple e Android. Windows não usa FFI: usa o
engine com named pipe.

```
talune-core
   └── talune-ffi (UniFFI)
          ├── Swift
          └── Kotlin
```

## 2. API

Pequena e estável:

- `init(Config)` devolve `RuntimeInfo`.
- Comandos de auth, catálogo, biblioteca, fila e letras.
- `resolve(track, quality)` devolve `PlaybackTicket` opaco.
- Eventos por callback.
- Erro tipado com código string.

## 3. Config

Recebida da plataforma:

- `data_dir`;
- `cache_dir`;
- `SecretStore` (Keychain, Keystore ou DPAPI);
- locale.

`Auth::new(config, store)` usa o `SecretStore` recebido no init. O core não
escolhe cofre, não usa `default_store` no app e não grava token em arquivo. O
access token fica na sessão em memória do core; a UI recebe apenas estado de
login, tier e expiração. Refresh e metadados ficam no cofre.

## 4. Ticket

- Opaco para a UI.
- Resolvido pelo adapter no serviço de mídia.
- Nunca contém token.
- iOS: AVPlayer.
- Android: Media3 no `MediaSessionService`.

## 5. Async e eventos

- Runtime do core, não da UI.
- Callback converte para `AsyncStream` no Swift e `Flow` no Kotlin.
- Cancelamento propaga para o core.
- Nenhum evento carrega URL assinada.

## 6. Compatibilidade

- Bindings e biblioteca precisam da mesma versão.
- Bump de core exige regerar bindings e rebuildar o app.
- Não existe hot swap em mobile.
- Protocolo `major.minor` é negociado no init.

## 7. Build

| Alvo | Saída |
| --- | --- |
| macOS | `.xcframework` |
| iOS | `.xcframework` |
| Android | `.so` por ABI + bindings Kotlin |

CI publica artefato por tag com checksum.
