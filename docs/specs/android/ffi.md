# FFI no Android

## 1. Papel

Android e Android TV consomem o core no próprio processo por UniFFI. Não há
daemon nem socket. A decisão de contrato único com transporte por plataforma
está na ADR 0016 do core
(`talune-core/docs/adr/0016-transport-per-platform.md`); a ponte normativa é
`talune-core/docs/specs/2026-11-01-ffi-runtime-auth.md`.

```
talune-core
   └── talune-ffi (UniFFI)
          ├── bindings Kotlin
          └── TaluneService (implementação real, no app)
```

Estado: o repositório Android não tem código, Gradle nem binding. `talune-ffi`
também não existe. Tudo abaixo é alvo, não implementação.

## 2. Camada

- `talune-ffi` é dono dos DTOs Kotlin e dos bindings gerados (ADR 0002 do
  protocolo).
- O app é dono do wrapper `TaluneService` e dos modelos de UI; o wrapper
  converte DTO FFI em modelo de tela.
- A UI não importa tipo de wire nem tipo Rust.
- `TalunePlaybackService` (Media3) continua dono de sessão de mídia, fila e
  device; ticket e playback ficam fora desta fatia.
- Nenhum token, refresh, JWT, `device_code` ou URL assinada chega à UI.

## 3. Mapeamento para o wrapper Kotlin

Assinaturas alvo do wrapper; o binding UniFFI usa os nomes gerados e o wrapper
faz a conversão. Nada disso existe hoje.

| Wrapper Kotlin (alvo) | FFI alvo | Estado |
| --- | --- | --- |
| `TaluneRuntime.init(config, secretStore, dataDir, cacheDir, locale)` | `init(...) -> RuntimeInfo` | a criar |
| `capabilities: Set<String>` | `RuntimeInfo.capabilities` | a criar |
| `suspend fun authStatus(): AuthState` | `auth_status()` | a criar |
| `suspend fun login(flow: String? = null): AuthChallenge` | `auth_login(flow)` | a criar |
| `suspend fun logout()` | `auth_logout()` | a criar |
| `fun authChanged(): Flow<AuthChanged>` | `auth_changed(listener)` | a criar |
| `suspend fun catalogHome(params: CatalogHomeParams): CatalogPage` | `catalog_home(params)` | a criar |
| `suspend fun catalogArtist(params: CatalogDetailParams): CatalogPage` | `catalog_artist(params)` | a criar |
| `suspend fun catalogAlbum(params: CatalogDetailParams): CatalogPage` | `catalog_album(params)` | a criar |
| `suspend fun catalogPlaylist(params: CatalogDetailParams): CatalogPage` | `catalog_playlist(params)` | a criar |
| `suspend fun catalogMore(params: CatalogMoreParams): CatalogPage` | `catalog_more(params)` | a criar |

`init` devolve `RuntimeInfo` com `core_version`, `protocol_major`,
`protocol_minor`, `ffi_abi`, `capabilities`, `locale`, `country` e `auth`. O
wrapper guarda o runtime; o `init` não é método de tela.

### 3.1 Auth

- `login()` chama `auth_login` com `flow` nulo (device) e devolve
  `AuthChallenge`.
- O core faz o polling. O app **não** faz polling de `authStatus`; observa
  `authChanged` e reconcilia com `authStatus()` ao abrir, voltar do foreground e
  reconectar.
- `authChanged` é um `Flow` frio: cada coletor cria uma assinatura FFI e cancela
  no `onCompletion`/`awaitClose`. O callback chega em thread do runtime; o
  wrapper usa `callbackFlow` e `trySend`, e a UI coleta em `Dispatchers.Main`.
- `pending`, `logged_in`, `logged_out` e `failed` mantêm `login_id`, `reason` e
  `auth` do protocolo.
- `AuthChallenge.userCode` é opcional no DTO FFI; no device flow sempre vem
  preenchido. `verificationUri` só abre `https` com host.
- `logout()` é idempotente, cancela o pendente e limpa o Keystore.
- Fechar a tela é cancelamento local; o core segue até expirar, concluir ou ser
  substituído. `auth.cancel` não existe no wire v1.6.
- `AuthState.tier` e `expiresAt` vêm nulos nesta fatia; o core não os expõe.

### 3.2 Catálogo

- Os cinco métodos devolvem `CatalogPage` com os campos do protocolo v1.6:
  `sections`, `item`, `audience`, `country`, `locale`, `seed`, `ttlSeconds`,
  `images`.
- `CatalogSection`: `id`, `kind`, `title`, `items`, `subtitle`, `layout`,
  `nextCursor`, `total`, `requiresSession`.
- `CatalogItem`: `type`, `id`, `title`, `subtitle`, `imageId`, `durationMs`,
  `explicit`, `available`, `quality`, `subtype`, `releaseDate`, `itemCount`,
  `trackNumber`, `volumeNumber`, `artistId`, `albumId`, `followers`,
  `description`.
- `ImageTemplate` público: `url` https com `{id}` e `{size}`, sem usuário,
  query ou fragmento; o app baixa por Coil ou pilha equivalente.
- `type`, `kind`, `layout`, `subtype` e `audience` desconhecidos degradam sem
  erro. `requiresSession` vira convite de login; `available == false` fica
  esmaecido e não toca.
- `catalog.guest` só é anunciada quando o core tem `client_secret`; sem ela,
  deslogado recebe `unauthorized`.
- O wrapper converte `u32`/`u64` do DTO para `Int`/`Long` sem truncar; `limit`
  fora de 1–100 é `invalid_request` e não chega ao core.

### 3.3 Erros

O binding devolve `FfiError` com código estável. O wrapper converte em uma
exceção selada (`TaluneException`) com:

| Campo | Uso |
| --- | --- |
| `code` | `unauthorized`, `not_found`, `rate_limited`, `invalid_request`, `unsupported_capability`, `internal` ou código futuro |
| `message` | curta, sem token, corpo de resposta ou URL |
| `retryable` | orienta retry/backoff |
| `retryAfterSeconds` | só em `rate_limited` |

Código futuro não quebra o app: cai em `unknown(code)`.

## 4. Eventos, threads e ciclo de vida

- Runtime tokio do core; chamadas `suspend` rodam fora da main thread. A UI
  coleta o `Flow` em `Dispatchers.Main`.
- `authChanged` não reenvia o passado; o app lê `authStatus` ao iniciar e ao
  voltar do foreground.
- `Flow` cancelado cancela a assinatura FFI; a assinatura é idempotente.
- `init`/`shutdown` são serializados no core; `shutdown` cancela login pendente
  e para o runtime. O app não recria runtime por tela.
- O listener não deve bloquear; o wrapper só enfileira no `Flow`.
- `authStatus` é barato, mas continua `suspend` para manter a mesma forma do
  FFI.

## 5. Cofre

- O app injeta um `FfiSecretStore` no `init`, implementado com Keystore e
  EncryptedSharedPreferences (ou equivalente da versão mínima).
- O valor é o blob opaco do core; o app não faz parse, não loga e não mostra.
- `default_store` do core não é usado no Android; o adaptador nativo é
  obrigatório.
- Falha de cofre vira `internal`; o app não apaga o item por conta própria.
- Backup automático não pode copiar o blob sem proteção; a política de backup
  fica para a spec de segurança do app.

## 6. TV

- O device flow é o login principal da TV: mostra `user_code` e
  `verification_uri`; o app pode gerar QR a partir de
  `verification_uri_complete` sem novo método no core.
- A TV não depende de navegador embutido nem de deep link para entrar.
- `catalog_home` funciona deslogado quando `catalog.guest` é anunciada; a home
  da TV usa o mesmo `CatalogPage`.
- Navegação por D-pad, foco e overscan são da UI; não cruzam a FFI.
- O `authChanged` mantém a mesma semântica do phone; trocar de tela não cancela
  o login pendente no core.

## 7. O que falta

- crate `talune-ffi` e `uniffi.toml`;
- build `cargo-ndk` para `arm64-v8a`, `armeabi-v7a` e `x86_64`;
- `.so` em `jniLibs` e binding Kotlin gerado;
- projeto Gradle e flavors phone/TV;
- wrapper `TaluneService` e modelos de tela;
- `FfiSecretStore` com Keystore;
- `authChanged` com `callbackFlow`;
- testes de conformidade com os fixtures de auth e catálogo;
- build e teste em device e TV reais.

## 8. Versão e build

- Bindings e `.so` precisam da mesma versão e do mesmo `ffi_abi`.
- Bump do core exige regerar binding, rebuildar as ABIs e o app.
- Sem hot swap; o core vai dentro do APK/AAB.
- O `RuntimeInfo` permite comparar `core_version`, `protocol_major`,
  `protocol_minor` e `ffi_abi` antes de usar.
- `cargo-ndk` gera as ABIs; o binding é gerado no build do core, não escrito à
  mão.

## 9. Fora desta fatia

- playback, ticket opaco e `TalunePlaybackService`;
- biblioteca, favoritos, playlists e fila;
- `search`/`suggest` pelo FFI;
- PKCE (`external`);
- UI Compose, Media3 e USB audio.
