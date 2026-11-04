# Spec: runtime FFI, auth e catálogo compartilhados

Data: 2026-11-01. Status: superada em 2026-11-04 pelo ADR 0004 da raiz.
`talune-ffi` não será criado: o cliente é Svelte 5 + Tauri 2 e o mobile usa a
metade Rust do plugin (`media3`, `av-audio-session`), sem UniFFI. O texto fica
como histórico da ponte planejada e não deve ser implementado.
Base do core: `5d30998`. Protocolo: v1.6 (`fc710ef`). Decisões:
[ADR 0015](../adr/0015-login-manager-in-core.md),
[ADR 0016](../adr/0016-transport-per-platform.md) e ADR 0002 do protocolo
(dono dos tipos FFI). Código de referência:
`crates/talune-api/src/auth/manager.rs`, `auth/device.rs`, `catalog.rs` e
`crates/talune-api/src/lib.rs`.

## 1. Objetivo

Definir a ponte FFI que falta para macOS, iOS e Android consumirem o mesmo
core de Windows e Linux. A regra de negócio é uma só; o transporte é detalhe de
plataforma:

| Plataforma | Transporte | Core no processo? |
| --- | --- | --- |
| Windows | IPC, named pipe + JSON Lines | não; engine separado |
| Linux | IPC, Unix socket + JSON Lines | não; engine separado |
| macOS | FFI, UniFFI in-process | sim |
| iOS | FFI, UniFFI in-process | sim |
| Android e Android TV | FFI, UniFFI in-process | sim |

Esta spec cobre `init`, ciclo de vida, auth e catálogo. Biblioteca, fila,
letras, playback e ticket opaco ficam para specs próprias; a superfície FFI não
os anuncia enquanto não existirem.

Fora de escopo:

- implementar o crate nesta tarefa;
- fluxo PKCE (`external`) e decisão de playback;
- `auth.cancel` no wire;
- cache offline de catálogo;
- tipos de UI, janela, device de áudio e Media3/AVPlayer/CoreAudio.

## 2. Estado atual e divergências registradas

O código vence o documento. O que foi verificado em 2026-11-01:

| Camada | Estado |
| --- | --- |
| Core | `LoginManager`, `DeviceLogin` e `Catalog` existem; `talune-ffi` não está no workspace (`Cargo.toml` lista cinco crates, sem FFI) |
| Protocolo | v1.6, 34 métodos e 12 eventos; `auth.*`, `auth.changed` e `catalog.*` definidos |
| Windows | transporte IPC e cliente do engine ligados; a branch `feat/catalog-home` do engine serve `auth.login`/`auth.status`/`auth.logout`, `auth.changed` e `catalog.*`, com `LoginManager` e `Catalog`; a branch ainda não foi integrada à linha principal do repo Windows |
| Linux | contrato IPC definido; sem engine ou app no workspace |
| Apple | `TaluneService` Swift e serviços de preview existem; sem crate, binding ou serviço FFI real |
| Android | somente documentação; sem Gradle, código ou binding |

A premissa de que o engine Windows implementa auth e catálogo confere na branch
`feat/catalog-home`: ela tem `LoginManager`, `auth.rs`/`catalog.rs` e serve os
métodos do contrato. A linha principal do repo Windows ainda não integrou essa
fatia; o cliente de login roda contra `fake-daemon` até a integração. Esta spec
trata a branch como estado medido, não como merge concluído.

Divergências entre core e protocolo que a ponte precisa resolver sem inventar
campo:

1. `LoginChallenge.user_code` é `Option<String>` no core; `AuthChallenge.user_code`
   é string obrigatória no protocolo. O device flow sempre tem código; a FFI
   devolve `Some` nesse fluxo. `external`, que pode não ter código, exige revisão
   do protocolo antes de entrar.
2. `LoginFlow` é enum fechado com `Device`; o protocolo trata `flow` como string
   extensível. A FFI recebe string, faz `LoginFlow::parse` e devolve
   `unsupported_capability` para valor desconhecido.
3. `AuthState` do protocolo tem `tier` e `expires_at` opcionais. O core não
   expõe tier nem expiração por `LoginManager::status`; a FFI devolve `None`
   nesses dois campos nesta fatia. Não inferir tier de `scope`.
4. `CatalogError` tem `InvalidRequest`, além dos cinco códigos pedidos. A FFI
   expõe `invalid_request`; escondê-lo viraria `internal` e perderia a distinção
   de cursor/limite inválido.
5. O app Apple atual faz polling de `auth.status` no `AppModel`. Isso é
   provisório: a regra desta spec é polling no core, evento na UI. O polling sai
   quando `auth_changed` existir.
6. O `default_store` do core usa o CLI `security` no macOS e arquivo no resto.
   iOS não executa processo externo. O app Apple precisa injetar Keychain nativo
   pelo `SecretStore` do `init`; nenhum caminho de auth usa `default_store`.

## 3. Crate e propriedade dos tipos

`talune-ffi` é um crate do workspace do core:

```
crates/talune-ffi/
  src/lib.rs          init, runtime, auth, catálogo, erros
  src/dto.rs          DTOs lógicos espelhando o protocolo v1.6
  src/secret.rs       adaptador do SecretStore da plataforma
  uniffi.toml         namespaces Swift e Kotlin
  tests/              conformidade com fixtures do protocolo
```

Requisitos:

- membro do workspace; `crate-type = ["cdylib", "staticlib"]`;
- depende de `talune-api`, `talune-protocol`, `tokio` e `uniffi`; não depende de
  `talune-windows`, `talune-apple`, `talune-android` nem de tipo de UI;
- UniFFI é gerado a partir de `talune-ffi`, nunca de `talune-protocol`
  (ADR 0002 do protocolo);
- `talune-ffi` é dono dos DTOs Swift e Kotlin; `talune-protocol` continua dono
  do wire JSON, do schema e dos fixtures;
- a conversão DTO ↔ wire é testada com os fixtures do protocolo; a UI não
  recebe tipo de wire;
- nenhum segredo, token, JWT, `device_code` ou URL assinada entra em DTO,
  `Debug`, log, teste ou fixture.

Build:

| Alvo | Saída |
| --- | --- |
| macOS | `.xcframework` com fatia macOS |
| iOS | `.xcframework` com fatias device e simulator |
| Android | `.so` por ABI (`arm64-v8a`, `armeabi-v7a`, `x86_64`) + bindings Kotlin |

CI publica artefato por tag com checksum. O app pina tag e checksum; não existe
hot swap em mobile.

## 4. `init` e ciclo de vida

Assinatura alvo. `init` é síncrona: cria o runtime antes de qualquer chamada
assíncrona e pode ser chamada uma vez no startup do app.

```rust
pub fn init(
    config: FfiConfig,
    secret_store: Box<dyn FfiSecretStore>,
    data_dir: String,
    cache_dir: String,
    locale: String,
) -> Result<RuntimeInfo, FfiError>;
```

`FfiConfig` espelha `talune_api::Config`, sem valor fixo em doc:

```rust
pub struct FfiConfig {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub scopes: String,
    pub country: String,
    pub client_unique_key: Option<String>,
}
```

`client_secret` é credencial de build do app, não credencial de usuário. Ela só
existe para habilitar catálogo guest; nunca é devolvida, logada ou persistida
pela FFI. Se o produto decidir que o app mobile não a carrega, o campo fica
`None` e `catalog.guest` não é anunciada.

`FfiSecretStore` é uma callback interface implementada pelo app:

```rust
pub trait FfiSecretStore: Send + Sync {
    fn load(&self, account: String) -> Result<Option<String>, SecretStoreError>;
    fn save(&self, account: String, value: String) -> Result<(), SecretStoreError>;
    fn clear(&self, account: String) -> Result<(), SecretStoreError>;
}

pub struct SecretStoreError {
    pub message: String,
}
```

- `account` é chave opaca escolhida pelo core; o app não interpreta.
- `value` é o blob opaco de tokens do core; o app não faz parse, não loga e não
  mostra.
- Keychain no Apple, Keystore/EncryptedSharedPreferences no Android, DPAPI no
  Windows quando houver FFI. O core não escolhe cofre e não usa `default_store`
  no app.
- erro do cofre é curto, sem valor e sem conta; a FFI o converte em `internal`.

`init`:

1. valida `data_dir` e `cache_dir` (existem ou podem ser criados, são
   graváveis); caminho inválido devolve `invalid_request`;
2. cria o runtime tokio multi-thread do core, se ainda não existir;
3. monta `Auth::new(config, store)`, `LoginManager::new(auth)` e
   `Catalog::new(auth)`;
4. registra o gancho de perda de sessão do `LoginManager`;
5. abre a assinatura de eventos interna, sem iniciar polling;
6. devolve `RuntimeInfo` com o snapshot inicial.

`init` não faz rede. Pode chamar `load` do `FfiSecretStore` uma vez, porque
`LoginManager::new` consulta `Auth::has_session()`; o app deve estar com o cofre
disponível antes de chamar `init`.

`RuntimeInfo`:

```rust
pub struct RuntimeInfo {
    pub core_version: String,
    pub protocol_major: u32,
    pub protocol_minor: u32,
    pub ffi_abi: u32,
    pub capabilities: Vec<String>,
    pub locale: String,
    pub country: String,
    pub auth: AuthState,
}
```

- `core_version` é a versão do crate; `ffi_abi` é inteiro incrementado a cada
  quebra de assinatura; `protocol_major`/`protocol_minor` são os do protocolo
  consumido (hoje 1/6).
- `capabilities` é ordenada, sem duplicata, e só anuncia o que funciona:
  `auth`, `auth.device`, `catalog`, `catalog.browse`; `catalog.guest` só quando
  `Catalog::guest_available()` for verdadeiro.
- `locale` é o efetivo; string vazia usa o padrão do core (`pt-BR`). `country`
  vem da config.
- `auth` é o snapshot; nunca contém token.

Ciclo de vida:

| Estado | Chamada | Resultado |
| --- | --- | --- |
| não iniciado | `init` | inicia e devolve `RuntimeInfo` |
| pronto | `init` com a mesma config | devolve o mesmo `RuntimeInfo`, sem reiniciar |
| pronto | `init` com config diferente | `invalid_request`, runtime atual intacto |
| pronto | `shutdown` | cancela login pendente, encerra assinaturas e para o runtime |
| encerrado | `shutdown` | ok, idempotente |
| encerrado | qualquer comando | `invalid_request` até novo `init` |
| qualquer | `init` concorrente | serializado; um inicia, o outro observa o resultado |

`shutdown` não apaga tokens; o próximo `init` restaura a sessão pelo cofre.
Assinaturas canceladas não recebem eventos depois do retorno. Uma chamada em voo
pode terminar antes do encerramento; o resultado dela é descartado.

## 5. Auth

### 5.1 Chamadas

```rust
pub async fn auth_login(flow: Option<String>) -> Result<AuthChallenge, FfiError>;
pub fn auth_status() -> Result<AuthState, FfiError>;
pub async fn auth_logout() -> Result<(), FfiError>;
pub fn auth_changed(listener: Box<dyn AuthChangedListener>) -> Result<AuthSubscription, FfiError>;
```

`auth_login`:

- `flow` ausente, vazio ou `"device"` vira `LoginFlow::Device`;
- valor desconhecido devolve `unsupported_capability` com `capability:
  "auth.<valor>"`, sem chamar o serviço;
- chama `LoginManager::login(flow)` e devolve o `LoginChallenge` convertido;
- é idempotente com pendente não expirado: devolve o mesmo desafio, sem novo
  `Pending` e sem nova chamada ao serviço;
- com sessão ativa, inicia novo login sem derrubar a sessão; ela só é
  substituída se o novo login concluir;
- não imprime, não abre navegador e não faz polling na UI.

`auth_status`:

- lê `LoginManager::status()` sem `await`;
- `logged_in` reflete a sessão; `pending` é `Some(true)` quando há login
  pendente e ausente caso contrário;
- `country` vem da config; `tier` e `expires_at` são `None` nesta fatia
  (divergência 3);
- é barato e não faz rede.

`auth_logout`:

- chama `LoginManager::logout()`;
- cancela login pendente, revoga a sessão de forma best-effort, apaga os tokens
  do cofre injetado e emite `logged_out` só quando havia sessão ou pendente;
- é idempotente: sem sessão e sem pendente, devolve ok e não emite evento.

DTOs de auth:

```rust
pub struct AuthChallenge {
    pub login_id: String,
    pub flow: String,
    pub user_code: Option<String>,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

pub struct AuthState {
    pub logged_in: bool,
    pub tier: Option<Quality>,
    pub expires_at: Option<u64>,
    pub country: Option<String>,
    pub pending: Option<bool>,
}
```

`flow` é string extensível na FFI; `user_code` é opcional porque o core o
representa assim. `expires_in` e `interval` são segundos, como no protocolo.

### 5.2 Evento `auth_changed`

```rust
pub struct AuthChanged {
    pub state: String,
    pub login_id: Option<String>,
    pub reason: Option<String>,
    pub auth: Option<AuthState>,
}

pub trait AuthChangedListener: Send + Sync {
    fn on_auth_changed(&self, event: AuthChanged);
}
```

Mapeamento de `LoginEvent`:

| `LoginEvent` | `auth_changed` |
| --- | --- |
| `Pending { login_id }` | `state: "pending"`, `login_id` |
| `LoggedIn` | `state: "logged_in"`, `auth` com snapshot |
| `LoggedOut` | `state: "logged_out"`, `auth` com snapshot |
| `Failed { login_id, error }` | `state: "failed"`, `login_id`, `reason: error.reason()` |

- `state` e `reason` são strings extensíveis do protocolo; a FFI não inventa
  valor fora de `auth_states`/`auth_failures`.
- Evento só sai quando o estado muda, na ordem das transições; a ordem vem do
  `broadcast` do `LoginManager`.
- `auth_changed` não reenvia o passado. O app lê `auth_status` ao iniciar, ao
  voltar do background e ao reconectar a assinatura.
- O listener roda em thread do runtime, sem lock do core. Ele deve retornar
  rápido e despachar para a main actor/`Dispatchers.Main`; não pode bloquear,
  fazer I/O ou panic. Exceção do listener não vira erro de auth.
- `broadcast` tem capacidade 32. Receptor atrasado perde eventos intermediários;
  a FFI descarta a lacuna e o app reconcilia com `auth_status`. O estado final
  não depende do evento.
- `AuthSubscription::cancel()` é idempotente e para as chamadas ao listener;
  dropar a assinatura também cancela.

O polling é sempre do core (`DeviceLogin::poll` dentro do `LoginManager`). A UI
nunca chama `auth_status` em laço para descobrir conclusão.

### 5.3 Cancelamento

Esta fatia não expõe `auth_cancel`: o protocolo v1.6 não tem o método. Regras:

- fechar a tela de login no app é cancelamento local; o core segue com o login
  pendente até expirar, concluir ou ser substituído;
- `auth_logout` cancela o pendente e desloga; é o único cancelamento remoto
  desta superfície;
- um novo `auth_login` com pendente vivo devolve o mesmo desafio;
- `shutdown` cancela o pendente sem gravar tokens.

`auth.cancel` entra em spec própria quando o protocolo o tiver; a FFI não cria
um método fora do contrato.

## 6. Catálogo

### 6.1 Chamadas

```rust
pub async fn catalog_home(params: CatalogHomeParams) -> Result<CatalogPage, FfiError>;
pub async fn catalog_artist(params: CatalogDetailParams) -> Result<CatalogPage, FfiError>;
pub async fn catalog_album(params: CatalogDetailParams) -> Result<CatalogPage, FfiError>;
pub async fn catalog_playlist(params: CatalogDetailParams) -> Result<CatalogPage, FfiError>;
pub async fn catalog_more(params: CatalogMoreParams) -> Result<CatalogPage, FfiError>;
```

Params, com os mesmos campos e padrões do protocolo v1.6:

| Tipo | Campos |
| --- | --- |
| `CatalogHomeParams` | `limit: Option<u32>`, `country: Option<String>`, `locale: Option<String>`, `seed: Option<String>` |
| `CatalogDetailParams` | `id: String`, `limit: Option<u32>`, `country: Option<String>`, `locale: Option<String>` |
| `CatalogMoreParams` | `cursor: String`, `limit: Option<u32>` |

Regras:

- `limit` de 1 a 100; padrão 20 em home/detalhe e 50 em `catalog.more`;
- `id` vazio ou cursor fora de 1–2048 caracteres devolve `invalid_request`;
- `country`/`locale` ausentes usam config e locale do `init`; `country` é
  normalizado para maiúsculas;
- `seed` é ecoado em `CatalogPage.seed`; a ordem é do serviço;
- `catalog.more` devolve uma página com uma seção de mesmo `id` e o novo
  `next_cursor`; o cliente nunca interpreta o cursor;
- `catalog.home` sem sessão e sem guest devolve `unauthorized`, não página vazia;
- `catalog.guest` só é anunciada quando `guest_available()` é verdadeiro;
- o core usa `client_credentials` em memória quando não há sessão e há
  `client_secret`; esse token não cruza a FFI nem é persistido;
- imagens viajam como `image_id` opaco + `ImageTemplate`; a FFI nunca devolve URL
  assinada;
- `requires_session`, `audience`, `ttl_seconds` e tipos desconhecidos seguem o
  protocolo; a UI degrada sem erro.

### 6.2 DTOs

Os DTOs lógicos espelham o protocolo v1.6; a FFI é dona dos nomes idiomáticos
gerados. Campos:

`CatalogPage`: `sections: Vec<CatalogSection>`, `item: Option<CatalogItem>`,
`audience: Option<String>`, `country: Option<String>`, `locale: Option<String>`,
`seed: Option<String>`, `ttl_seconds: Option<u64>`, `images: Option<ImageTemplate>`.

`CatalogSection`: `id`, `kind`, `title`, `items: Vec<CatalogItem>`,
`subtitle`, `layout`, `next_cursor`, `total: Option<u64>`,
`requires_session: Option<bool>`.

`CatalogItem`: `item_type` (nome lógico `type`), `id`, `title`, `subtitle`,
`image_id`, `duration_ms: Option<u64>`, `explicit`, `available`, `quality`,
`subtype`, `release_date`, `item_count: Option<u32>`,
`track_number: Option<u32>`, `volume_number: Option<u32>`, `artist_id`,
`album_id`, `followers: Option<u64>`, `description`.

`ImageTemplate`: `url: String`, `sizes: Vec<u32>`, público, `https`, com `{id}`
e `{size}`, sem usuário, query ou fragmento.

`Quality` é enum aberto: `Low`, `High`, `Lossless`, `HiResLossless`,
`Unknown(String)`. `Unknown` preserva código futuro e não vence seleção
automática.

## 7. Erros tipados

```rust
pub enum FfiError {
    Unauthorized { message: String },
    NotFound { message: String },
    RateLimited { message: String, retry_after_seconds: Option<u64> },
    InvalidRequest { message: String },
    UnsupportedCapability { capability: String },
    Internal { message: String },
    Unknown { code: String, message: String },
}
```

| Caso | Código | `retryable` |
| --- | --- | --- |
| sessão ausente/inválida em catálogo | `unauthorized` | sim, após login |
| entidade inexistente/removida | `not_found` | não |
| limite do serviço | `rate_limited` | sim, com backoff |
| cursor, `limit`, `id` ou `init` inválido | `invalid_request` | não |
| flow/capability ausente | `unsupported_capability` | não |
| falha de rede, cofre, decode de resposta ou runtime | `internal` | sim |
| código futuro do protocolo | `unknown` | não |

- `message` é curta, fixa por código e sem corpo de resposta, caminho de arquivo,
  token, JWT, `device_code` ou URL assinada. Detalhe interno não cruza a FFI.
- `retry_after_seconds` só existe em `rate_limited`, com teto de 30 s do core.
- `Unknown` existe para o protocolo adicionar código sem quebrar bindings; a
  FFI atual não o produz.
- Erro de `auth_login` que o core classifica como `LoginError::Network` vira
  `internal` retentável. O core ainda não distingue 429 no início do login
  (decisão em aberto 3 da spec de auth); `rate_limited` fica reservado ao
  catálogo até essa distinção existir.
- `unsupported_capability` usa o nome da capability, nunca um payload.

## 8. O que nunca cruza a FFI

| Nunca cruza | Onde fica |
| --- | --- |
| access token, refresh token, JWT | sessão em memória + cofre da plataforma |
| `device_code` | campo privado de `DeviceLogin`, sem `Debug` |
| authorization code, code verifier PKCE | core, quando `external` existir |
| URL assinada de mídia | adapter de playback/ticket opaco |
| corpo de resposta HTTP cru | core |
| valor do cofre e blob de tokens | `FfiSecretStore`, opaco |
| stack trace | log interno; erro tem código e mensagem curta |

Pode cruzar: `login_id`, `user_code`, `verification_uri` e
`verification_uri_complete` (públicos pelo RFC 8628), `AuthState`,
`AuthChallenge`, `AuthChanged`, ids e títulos de catálogo, `image_id`,
`ImageTemplate` público, capabilities e códigos de erro.

`verification_uri` e `ImageTemplate.url` são validados como `https`; a UI não
abre nem baixa URL com usuário, query, `#` ou `@`. `image_id` com `://` é
tratado como ausente.

## 9. Concorrência, threads e cancelamento

- Um runtime tokio multi-thread por processo, criado no `init`. Nenhuma função
  exportada cria runtime, thread ou `block_on` por chamada.
- Chamadas FFI podem vir de qualquer thread; `init`, `shutdown`, `auth_login`,
  `auth_logout` e as assinaturas são serializados pelo estado global.
- `LoginManager` é `Clone`; clones compartilham estado. Um login pendente por
  vez; `login` idempotente; `logout` cancela e limpa.
- `auth_status` é síncrono e toma lock curto; não faz `await`. As demais
  chamadas são `async` e rodam no runtime do core.
- O listener de `auth_changed` é chamado fora do lock de estado. Ele pode
  chamar `auth_status` e `auth_login` sem deadlock; a UI deve evitar trabalho
  pesado no callback.
- Cancelamento de task Swift/Kotlin não é prometido como aborto do HTTP. O core
  tem teto de 8 s por chamada de catálogo e o polling respeita
  `expires_in`/`interval`; `shutdown` e `auth_logout` são os cancelamentos
  explícitos.
- Nenhuma chamada bloqueia a main thread; o app usa `async`/`suspend` e
  despacha o callback para a main actor/`Dispatchers.Main`.

## 10. Versão e compatibilidade de bindings

- Bindings e biblioteca precisam da mesma versão e do mesmo `ffi_abi`; o
  checksum gerado pelo UniFFI é a barreira de carregamento. Mismatch falha no
  carregamento, não em runtime de UI.
- Bump do core exige regerar Swift/Kotlin e rebuildar o app. Não existe hot swap
  em mobile.
- `init` devolve `protocol_major`/`protocol_minor`; a FFI desta spec consome
  v1.6. Major diferente é `invalid_request` non-retryable; minor diferente é
  aceito e o app consulta `capabilities`.
- Campo novo de DTO é opcional e aditivo; código de erro novo cai em `Unknown`;
  valor de `state`/`reason`/`kind`/`layout` desconhecido é preservado.
- App antigo com biblioteca nova não é suportado; o app pina tag e checksum.

## 11. Matriz Windows (IPC) x Apple/Android (FFI)

| Aspecto | Windows/Linux (IPC) | macOS/iOS/Android (FFI) |
| --- | --- | --- |
| Contrato | wire JSON v1.6 | DTOs FFI espelhando v1.6 |
| `auth.login` | request/response `auth.login` | `auth_login(flow)` |
| `auth.status` | request/response `auth.status` | `auth_status()` |
| `auth.logout` | request/response `auth.logout` | `auth_logout()` |
| Evento de auth | `auth.changed` JSON Lines | callback `auth_changed` |
| Catálogo | `catalog.*` | `catalog_home/artist/album/playlist/more` |
| Erro | `error.code` estável | `FfiError` com o mesmo código |
| Cofre | DPAPI/Secret Service no engine | Keychain/Keystore no app |
| Token | nunca no wire | nunca no DTO |
| Conformidade | fixtures do protocolo | os mesmos fixtures |

A regra de negócio, a ordem de eventos e os códigos são idênticos. O wire não
muda por causa da FFI. A conformidade é provada pelos mesmos fixtures, não por
compartilhar tipo de wire (ADR 0002 do protocolo).

## 12. Testes e critérios de aceite

Testes sem rede real, com `MemorySecretStore`, catálogo falso e fixtures do
protocolo:

| Teste | Cobre |
| --- | --- |
| `init_is_idempotent_and_rejects_different_config` | ciclo de vida |
| `init_reads_session_once_from_secret_store` | cofre injetado |
| `shutdown_cancels_pending_and_blocks_calls` | encerramento |
| `auth_login_returns_challenge_without_polling` | desafio |
| `auth_login_is_idempotent_while_pending` | idempotência |
| `auth_changed_order_matches_manager` | eventos |
| `auth_logout_cancels_pending_and_clears_store` | logout |
| `auth_status_maps_pending_and_logged_in` | snapshot |
| `catalog_*_match_protocol_fixtures` | DTO ↔ wire |
| `catalog_errors_map_to_stable_codes` | erros |
| `catalog_guest_capability_only_with_secret` | capabilities |
| `no_secret_in_debug_error_or_event` | invariante |
| `concurrent_calls_are_serialized` | threads |

Critérios de aceite (implementação futura):

- [ ] `talune-ffi` no workspace, `cargo fmt --all --check`,
      `cargo clippy --all-targets -- -D warnings` e `cargo test` verdes.
- [ ] Bindings Swift e Kotlin gerados com checksum; `init` devolve
      `RuntimeInfo` com capabilities corretas.
- [ ] `auth_login` devolve desafio e o core faz o polling; nenhum laço de
      `auth_status` na UI.
- [ ] Eventos `pending`, `logged_in`, `logged_out` e `failed` na ordem do
      `LoginManager`, com `reason` do core.
- [ ] `catalog.*` devolve os mesmos campos e erros do protocolo v1.6, provado
      pelos fixtures.
- [ ] Nenhum token, refresh, JWT, `device_code` ou URL assinada em DTO, log,
      erro ou teste.
- [ ] `shutdown` idempotente e sem callback após o retorno.
- [ ] Windows continua no IPC; Apple/Android usam FFI. Nenhum cliente ganha
      regra própria.

## 13. Decisões em aberto

1. **PKCE (`external`) para playback.** O device flow é catálogo/TV até prova
   real; `external` exige revisão do protocolo (`user_code` opcional) e uma
   `LoginFlow::External`. Não implementar nesta fatia.
2. **`rate_limited` no início do login.** `LoginError::Network` não distingue
   429; o core precisa expor `Retry-After` para a FFI mapear `rate_limited`.
3. **Cancelamento remoto.** `auth.cancel` não existe no wire v1.6; a UI só
   cancela localmente ou chama `auth_logout`. Spec própria quando o protocolo
   mudar.
4. **`tier` e `expires_at`.** O core não os expõe; a FFI devolve `None`. Não
   derivar de `scope` nem inventar assinatura.
5. **`client_secret` no mobile.** Se o app não puder carregar a credencial de
   guest, `catalog.guest` não é anunciada e o catálogo deslogado responde
   `unauthorized`. Decisão de produto, não de transporte.
6. **Superfície de playback/biblioteca/fila.** Ficam para specs próprias; a FFI
   não anuncia `playback`, `library`, `queue` ou `lyrics` antes de existirem.

## 14. Referências

- `docs/specs/2026-10-31-auth-device-login-split.md`
- `docs/specs/2026-10-31-catalog-guest.md`
- `docs/adr/0015-login-manager-in-core.md`
- `docs/adr/0016-transport-per-platform.md`
- `talune-protocol/docs/specs/2026-10-31-auth-device-flow.md`
- `talune-protocol/docs/specs/2026-10-31-catalog-browse.md`
- `talune-protocol/docs/adr/0002-ffi-type-ownership.md`
