# FFI

Status: superada em 2026-11-04 pelo ADR 0004 da raiz. `talune-ffi` não será
criado: o cliente é Svelte 5 + Tauri 2 e o mobile usa a metade Rust do plugin
(`media3`, `av-audio-session`), sem UniFFI. O texto abaixo fica como histórico
da ponte planejada e não deve ser implementado.

## 1. Papel

Superfície do núcleo para apps Apple e Android. Windows e Linux não usam FFI:
usam o engine com IPC. A decisão está na
[ADR 0016](../adr/0016-transport-per-platform.md); a spec normativa da ponte é
[2026-11-01-ffi-runtime-auth.md](2026-11-01-ffi-runtime-auth.md).

```
talune-core
   └── talune-ffi (UniFFI)
          ├── Swift  (macOS e iOS)
          └── Kotlin (Android e TV)
```

O crate `talune-ffi` não existe e não será criado (ver status acima). Esta
página resume o contrato planejado; assinatura,
campos, erros e ciclo de vida ficam na spec normativa.

## 2. API

Superfície pequena e estável:

- `init(config, secret_store, data_dir, cache_dir, locale) -> RuntimeInfo`;
- auth: `auth_login(flow)`, `auth_status()`, `auth_logout()`;
- evento `auth_changed` por callback;
- catálogo: `catalog_home`, `catalog_artist`, `catalog_album`,
  `catalog_playlist`, `catalog_more`, com os mesmos campos do protocolo v1.6;
- erros tipados com código estável;
- playback, biblioteca, fila e letras em specs próprias; não anunciar antes de
  existir.

## 3. Auth e catálogo

- O core faz o polling do device flow (`LoginManager`); a UI nunca faz polling.
- `auth_login` devolve o desafio e é idempotente com pendente vivo.
- `auth_changed` mapeia `Pending`, `LoggedIn`, `LoggedOut` e `Failed` uma vez
  por transição.
- `auth_logout` cancela o pendente, limpa o cofre e é idempotente.
- `catalog.*` usa sessão de usuário e, sem sessão, `client_credentials` em
  memória quando há `client_secret`; `catalog.guest` só é anunciada nesse caso.
- Token, refresh, JWT, `device_code` e URL assinada nunca cruzam a FFI.

Detalhes de campo, erro, concorrência e compatibilidade:
[spec](2026-11-01-ffi-runtime-auth.md).

## 4. Config

Recebida da plataforma:

- `data_dir`;
- `cache_dir`;
- `SecretStore` (Keychain ou Keystore; DPAPI só se houver FFI no Windows);
- locale;
- `Config` do core (`client_id`, `client_secret`, `redirect_uri`, `scopes`,
  `country`, `client_unique_key`).

`Auth::new(config, store)` usa o `SecretStore` recebido no init. O core não
escolhe cofre, não usa `default_store` no app e não grava token em arquivo. O
access token fica na sessão em memória do core; a UI recebe apenas estado de
login, tier e expiração. Refresh e metadados ficam no cofre.

`tier` e `expires_at` são opcionais no protocolo e hoje vêm nulos: o core não os
expõe pelo `LoginManager`. Não derivar de `scope`.

## 5. Ticket

- Opaco para a UI.
- Resolvido pelo adapter no serviço de mídia.
- Nunca contém token.
- iOS: AVPlayer.
- Android: Media3 no `MediaSessionService`.

O ticket não faz parte desta fatia da FFI; entra em spec própria junto com
playback.

## 6. Async e eventos

- Runtime do core, não da UI.
- Callback converte para `AsyncStream` no Swift e `Flow` no Kotlin.
- `auth_changed` não reenvia o passado; o app lê `auth_status` ao iniciar e ao
  voltar do background.
- Cancelamento explícito é `auth_logout` ou `shutdown`; fechar a tela é
  cancelamento local, sem parar o polling do core.
- Nenhum evento carrega URL assinada.

## 7. Compatibilidade

- Bindings e biblioteca precisam da mesma versão e do mesmo `ffi_abi`.
- Bump de core exige regerar bindings e rebuildar o app.
- Não existe hot swap em mobile.
- Protocolo `major.minor` é negociado no init; a FFI desta spec consome v1.6.

## 8. Build

| Alvo | Saída |
| --- | --- |
| macOS | `.xcframework` |
| iOS | `.xcframework` |
| Android | `.so` por ABI + bindings Kotlin |

CI publica artefato por tag com checksum.

## 9. Estado

Superada. `talune-ffi` não está no workspace e não entra nele. O mobile usa a
metade Rust do plugin do cliente sobre o core; o Windows segue no named pipe,
com o despacho de domínio em `talune-engine-dispatch` e o root no
`talune-client`.
