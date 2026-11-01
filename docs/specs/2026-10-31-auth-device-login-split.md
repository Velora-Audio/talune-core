# Spec: login por device flow em duas etapas e gerenciador de login

Data: 2026-10-31. Status: proposta implementada na branch
`feat/core-device-login-split`. Base: `develop` `41d6cff`.
Contrato: `talune-protocol` v1.5, spec
`talune-protocol/docs/specs/2026-10-31-auth-device-flow.md` (seção 6, itens 1 a
4). Decisão estrutural: [ADR 0015](../adr/0015-login-manager-in-core.md).
Código: `crates/talune-api/src/auth.rs`, `auth/device.rs`, `auth/manager.rs`.

## 1. Objetivo

Hoje `Auth::login_device` faz tudo de uma vez: chama `device_authorization`,
imprime com `println!`, abre o navegador e faz polling bloqueante. Nenhum cliente
que não seja o CLI consegue usar isso, e o contrato v1.5 exige que o core
devolva o desafio, faça o polling por conta própria e emita estados.

Esta spec separa o fluxo em **iniciar** (devolve o desafio) e **concluir**
(polling cancelável) e adiciona um **gerenciador de login** reutilizável que
guarda o estado, aplica idempotência e publica eventos. A mesma API serve ao
IPC (Windows e Linux) e ao FFI (macOS, iOS e Android). O core não imprime em
stdout, não abre navegador e não conhece pipe, Swift, Kotlin, janela ou tipo de
UI.

Fora de escopo desta spec (o external foi implementado depois, em
`docs/specs/auth.md` seção 2.2):

- fluxo com redirect (`external`), PKCE sobre o gerenciador: o desenho abaixo o
  comporta, e a v1.7 o implementa;
- mapear `LoginEvent` para o tipo de evento do protocolo: é trabalho do engine
  e da ponte FFI (ADR 0002 do protocolo: sem tipo compartilhado);
- `auth.cancel` no wire: o contrato v1.5 não tem; o core oferece
  `cancel_login()` para quando existir.

## 2. Decisões

| Decisão | Escolha | Motivo |
| --- | --- | --- |
| Onde vive a lógica de login | `talune-api` | estado, idempotência, cancelamento e polling são multiplataforma |
| Fluxo | valor `LoginFlow` (`Device` agora), `#[non_exhaustive]` | o protocolo trata `flow` como string extensível; `External` entra sem quebrar |
| Desafio | `LoginChallenge`, com `user_code` opcional | serve a device (código) e a external (só URL) |
| Segredo do device flow | `device_code` em campo privado de `DeviceLogin`, sem `Debug` | invariante: nunca cruza a fronteira nem vai para log |
| Cancelamento | `LoginCancel`, sobre `tokio::sync::watch` | evita dependência nova (`tokio-util` não está no workspace) |
| Eventos | `tokio::sync::broadcast` | N consumidores (IPC e FFI), sem bloquear o emissor |
| Persistência | só pelo `SecretStore` injetado em `Auth::new` | invariante do produto |
| Perda de sessão | gancho síncrono em `Auth`, registrado pelo gerenciador | funciona sem runtime tokio na construção (FFI) |

### 2.1 Desvios em relação ao pedido original

| Pedido | Entregue | Motivo |
| --- | --- | --- |
| `DeviceChallenge` | `LoginChallenge` | o mesmo tipo atende `external`; `flow` diz qual é |
| `start_device_login() -> Result<DeviceLogin>` | `Result<DeviceLogin, LoginError>` | erro tipado é parte do contrato; `anyhow` esconde o `reason` |
| `login_device()` imprime e abre navegador | `login_device()` não tem efeito colateral; o CLI chama as duas etapas | o core não imprime nem abre navegador; o CLI mantém a saída idêntica |
| intervalo sem piso | piso de 1 s no polling | servidor com `interval: 0` não deve ser martelado; o padrão RFC 8628 é 5 s |
| só `login`/`logout` no gerenciador | `cancel_login()` extra | `failed` com `reason: cancelled` precisa de um produtor fora do logout |
| estado único `logged_out\|pending\|logged_in` | `state()` e `status()` | o wire tem `logged_in` e `pending` independentes (login novo com sessão ativa) |

## 3. API pública

Tudo reexportado em `talune_api`.

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LoginFlow {
    Device,
}

impl LoginFlow {
    pub const fn as_str(self) -> &'static str;
    pub fn parse(value: &str) -> Option<Self>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginChallenge {
    pub login_id: String,
    pub flow: LoginFlow,
    pub user_code: Option<String>,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    Expired,
    Denied,
    Cancelled,
    Network(String),
    Internal(String),
}

impl LoginError {
    pub fn reason(&self) -> &'static str;
}

#[derive(Clone)]
pub struct LoginCancel { /* watch::Sender<bool> */ }

impl LoginCancel {
    pub fn new() -> Self;
    pub fn cancel(&self);
    pub fn is_cancelled(&self) -> bool;
}

pub struct DeviceLogin { /* auth, challenge, device_code, deadline */ }

impl DeviceLogin {
    pub fn challenge(&self) -> &LoginChallenge;
    pub async fn complete(self, cancel: &LoginCancel) -> Result<StoredTokens, LoginError>;
}

impl Auth {
    pub async fn start_device_login(&self) -> Result<DeviceLogin, LoginError>;
    pub async fn login_device(&self) -> Result<StoredTokens>;
    pub async fn end_session(&self) -> Result<()>;
    pub fn on_session_lost(&self, handler: Arc<dyn Fn() + Send + Sync>);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginState {
    LoggedOut,
    Pending,
    LoggedIn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginStatus {
    pub logged_in: bool,
    pub pending: Option<LoginChallenge>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginEvent {
    Pending { login_id: String },
    LoggedIn,
    LoggedOut,
    Failed { login_id: String, error: LoginError },
}

#[derive(Clone)]
pub struct LoginManager { /* Arc<Inner> */ }

impl LoginManager {
    pub fn new(auth: Auth) -> Self;
    pub fn state(&self) -> LoginState;
    pub fn status(&self) -> LoginStatus;
    pub fn subscribe(&self) -> broadcast::Receiver<LoginEvent>;
    pub async fn login(&self, flow: LoginFlow) -> Result<LoginChallenge, LoginError>;
    pub async fn cancel_login(&self);
    pub async fn logout(&self) -> Result<(), LoginError>;
}
```

`LoginError::reason` mapeia 1:1 para o `reason` do protocolo: `expired`,
`denied`, `cancelled`, `network`, `internal`. `Network` e `Internal` carregam um
texto só para log; o texto nunca inclui corpo de resposta, `device_code`, token
ou URL assinada.

### 3.1 `start_device_login`

1. Faz `POST device_authorization` com `client_id` e `scope` da `Config` (e
   Basic quando há `client_secret`).
2. Valida a resposta e gera `login_id` aleatório e opaco.
3. Devolve `DeviceLogin` com o desafio e o `device_code` privado.

Não imprime, não abre navegador, não faz polling. `expires_in` assume 300 s e
`interval` assume 5 s quando o serviço omite.

### 3.2 `DeviceLogin::complete`

Faz polling no token endpoint com `grant_type=urn:ietf:params:oauth:grant-type:device_code`:

| Resposta | Efeito |
| --- | --- |
| 2xx com tokens | grava no `SecretStore` injetado, define a sessão em memória, devolve `StoredTokens` |
| `authorization_pending` | espera `interval` e repete |
| `slow_down` | soma 5 s ao intervalo e repete |
| `expired_token`, ou prazo local vencido | `Expired` |
| `access_denied` | `Denied` |
| falha de transporte, 429 ou 5xx | `Network` |
| 2xx ilegível, outro 4xx, falha ao gravar | `Internal` |
| `LoginCancel::cancel()` | `Cancelled`, inclusive durante a espera e durante a requisição |

O polling é do core: o cliente não faz polling. `complete` consome o
`DeviceLogin`: um `device_code` só tem uma conclusão.

### 3.3 `Auth::login_device`

Fica como invólucro fino: `start_device_login` seguido de `complete` com um
`LoginCancel` novo, sem saída. Quem precisa mostrar o desafio chama as duas
etapas. O CLI faz isso e imprime e abre o navegador exatamente como antes.

## 4. Estados e eventos

```
              login()                       conclui
 logged_out ───────────▶ pending ───────────────────────▶ logged_in
     ▲                      │  falha / cancela                 │
     │                      ▼                                  │
     │                 (failed, estado anterior)               │
     └─────────────── logout() · refresh inválido ◀────────────┘
```

`state()`: `Pending` se há login pendente; senão `LoggedIn` se há sessão; senão
`LoggedOut`. `status()` expõe os dois fatos separados, como `AuthState` do
protocolo (`logged_in` e `pending`).

Um login com sessão ativa não derruba a sessão: ela só é substituída se o novo
login concluir (protocolo, seção 4, item 7). Em falha, o estado volta ao
anterior e o evento é `Failed`.

| Gatilho | Evento | Quando não emite |
| --- | --- | --- |
| `login()` abre login novo | `Pending { login_id }` | pendente não expirado já existe (idempotente) |
| polling conclui | `LoggedIn` | login foi cancelado ou substituído antes |
| polling falha | `Failed { login_id, error }` | login foi cancelado por `logout()` |
| `cancel_login()` com pendente | `Failed { login_id, Cancelled }` | sem pendente |
| `logout()` com sessão ou pendente | `LoggedOut` | sem sessão e sem pendente |
| refresh rejeitado (`invalid_grant`) | `LoggedOut` | não havia sessão |

Evento só sai quando o estado muda. A emissão acontece sob o mesmo lock que
altera o estado, então a ordem dos eventos é a ordem das transições.

`broadcast` tem capacidade 32. Receptor atrasado recebe `Lagged`; o consumidor
deve reler `status()`. `subscribe()` não reenvia o passado: o novo assinante lê
`status()` e passa a receber eventos.

## 5. Concorrência

- `LoginManager` é `Clone`; clones compartilham o mesmo estado.
- Um `tokio::sync::Mutex` (portão) serializa `login`, `cancel_login` e
  `logout`. Duas chamadas simultâneas a `login()` resultam em uma só chamada ao
  serviço e o mesmo desafio.
- O estado vive atrás de um `std::sync::Mutex` curto, sem `await` sob o lock.
  `state()` e `status()` são síncronos.
- A tarefa de polling é um `tokio::spawn` por login. Ela consulta o estado ao
  terminar; se o `login_id` não é mais o pendente, descarta o resultado e não
  grava nada.
- A gravação dos tokens do login pendente acontece sob o lock de estado, depois
  de confirmar que o `login_id` ainda é o pendente. Isso fecha a corrida entre
  `logout()` e a conclusão: tokens de um login cancelado nunca chegam ao cofre.
- `Auth::refresh` segue single-flight (`refresh_lock`). O gancho de sessão
  perdida roda sob esse lock e só toma o lock de estado; o gerenciador nunca
  espera `refresh_lock` com o lock de estado tomado. Sem inversão.

## 6. Cancelamento

- `LoginCancel` é um valor clonável. `cancel()` é idempotente.
- `complete` observa o cancelamento durante a espera do intervalo e durante a
  requisição de polling (`select!`), sem esperar o fim do intervalo.
- `LoginManager::logout()` e `cancel_login()` cancelam o login pendente e
  removem o pendente do estado antes de qualquer `await`.
- Dropar a tarefa de `complete` (cancelamento por abort) também é seguro: nada
  é gravado antes da resposta de sucesso.

## 7. Erros tipados

| `LoginError` | `reason` | Origem |
| --- | --- | --- |
| `Expired` | `expired` | `expired_token` ou prazo local |
| `Denied` | `denied` | `access_denied` |
| `Cancelled` | `cancelled` | `LoginCancel`, `cancel_login()` |
| `Network` | `network` | transporte, 429, 5xx |
| `Internal` | `internal` | resposta ilegível, 4xx inesperado, falha no cofre |

Falha ao iniciar (`start_device_login`) não abre login, então não gera
`Failed`: o chamador responde o erro do método. O engine mapeia `Network` para
`internal` ou `rate_limited` no wire (decisão em aberto 3).

## 8. O que o engine e o FFI consomem

Engine Windows e Linux (IPC), na inicialização:

1. Montar `Auth::new(config, store_da_plataforma)` e `LoginManager::new(auth)`.
2. Se nenhuma sessão existe, `state()` é `LoggedOut`; o engine sobe e responde
   `ping`, `status`, `auth.*`, `devices.list` e `cache.*`.
3. Uma tarefa lê `subscribe()` e converte cada `LoginEvent` em `auth.changed`
   (`Pending` e `Failed` com `login_id`; `Failed.error.reason()`; `LoggedIn` e
   `LoggedOut` com `AuthState`).

| Método do contrato | Chamada do core |
| --- | --- |
| `auth.login` (`flow` default `device`) | `LoginFlow::parse(flow)`; `None` vira `unsupported_capability`; `login(flow)` devolve o desafio |
| `auth.logout` | `logout()` |
| `auth.status` | `status()`: `logged_in`, `pending.is_some()` |

FFI (macOS, iOS e Android): `auth_login()` chama `login(Device)` e devolve o
desafio; o callback de eventos é um laço sobre `subscribe()`. Quem abre
`verification_uri` é o app. O runtime tokio é do FFI; o `LoginManager::new` não
exige runtime.

O engine deve parar de regravar o token depois de `Auth::refresh` (seção 9.3).

## 9. Investigação

### 9.1 Qual fluxo o CLI `talune login` usa

| Comando | Fluxo | Código |
| --- | --- | --- |
| `talune login` com redirect default | PKCE com redirect externo e colagem da URL | `Auth::login_external` |
| `talune login` com redirect loopback em `TIDAL_REDIRECT_URI` | PKCE com loopback | `Auth::login` |
| `talune login --paste` | PKCE com colagem | `Auth::login_external` |
| `talune login --device` | device flow | `Auth::login_device` |

O `DEFAULT_REDIRECT_URI` é `https://tidal.com/android/login/auth`, que não é
loopback; portanto o `talune login` padrão é PKCE com colagem. É o único fluxo
que a documentação do core (`docs/specs/auth.md`, ADR 0011) trata como caminho
para playback.

### 9.2 Device flow e escopo de playback

Fatos, sem login real:

- ADR 0011 e `labs/auth-specs/tidal-auth-e-playback.md` (seção 2.1 e tabela da
  seção 3): em nenhum dos refs o client de device recebe escopo de playback; o
  token serve catálogo e preview, e o playback v1 responde `401`/`6004` ou
  preview de 30 s.
- O `device_authorization` do código usa `config.client_id` (o client Android
  público, o mesmo do PKCE) e `config.scopes`. `docs/specs/auth.md` seção 2.3
  descreve um "cliente de device" com `w_sub`. Doc e código divergem.
- O comportamento documentado de client de terceiro é usar um client próprio de
  device. Isso foi lido só como comportamento; nada foi copiado.
- Não foi possível provar, sem credencial real, se o client Android público
  aceita `device_authorization` nem qual tier o token resultante recebe.

Conclusão para o projeto (C-01, resolvido na v1.7): device fica em catálogo/TV;
`external` (PKCE) é o login de playback. O protocolo v1.7 separa
`auth.login { flow: "external" }` de `auth.complete`, e o core implementa
`LoginFlow::External` com `start_external_login` + `complete_external` sem
polling. Device continua no wire para TV e catálogo. Nada do device flow
descrito nesta spec muda.

### 9.3 Pendência do refresh

`Auth::refresh` já grava só pelo `SecretStore` injetado: o caminho é
`refresh_locked` → `accept_tokens` → `save_stored` → `save_tokens_to(self.store)`.
`default_store` aparece em `auth.rs` apenas no CLI e nos exemplos, que o
injetam. Nenhum caminho de `Auth` chama `store::load_tokens`, `save_tokens` ou
`clear_tokens` (as versões sem `_with`, que usam `default_store`; estão
`#[deprecated]` e sem chamador no workspace do core).

A regravação dupla vem do engine Windows: `AuthRefresher::refresh` em
`talune-windows/engine/src/session.rs` chama `Auth::refresh` e em seguida grava
de novo com `save_tokens_with`. Se o `Auth` do engine foi criado com o store
padrão e não com o cofre, a primeira escrita cai fora do cofre. Esta spec fixa o
invariante com teste (`refresh_writes_only_through_the_injected_store`) e pede
ao engine para criar `Auth::new(config, cofre)` e remover a segunda gravação.

## 10. Riscos

| Risco | Impacto | Mitigação |
| --- | --- | --- |
| Device flow sem playback (9.2) | login "ok" mas o app só toca preview | desenho extensível (`LoginFlow`); engine e UI devem tratar `PlaybackError` de tier; validar com credencial real antes de anunciar `auth.device` como login principal |
| Client de device não registrado para o grant | `start_device_login` falha com `Internal` | erro tipado; decisão em aberto 1 |
| Formato do erro de refresh inválido não verificado no servidor real | refresh rejeitado não vira `LoggedOut` | gancho só dispara em 400/401 com `invalid_grant` no corpo; ampliar após observar caso real |
| `broadcast` com consumidor lento | evento perdido | `Lagged` documentado; `status()` é a fonte de verdade |
| `logout()` sem rede | revogação não ocorre | best-effort por desenho; tokens locais sempre apagados |
| Falha de transporte no meio do polling encerra o login | usuário refaz o login | comportamento atual preservado; decisão em aberto 4 |
| `webbrowser` continua em `auth.rs` | `login` e `login_external` (PKCE) ainda imprimem e abrem navegador | os invólucros do CLI mantêm o efeito; `LoginManager` não imprime nem abre navegador |

## 11. Decisões em aberto

1. **Client e escopos do device flow.** Recomendação: adicionar `device_client_id`
   e `device_scopes` opcionais em `Config`, com default igual ao atual, para
   trocar o client de device sem mexer no PKCE. Só decidir o default depois de
   testar com credencial real; hoje usa o client Android, o mesmo do PKCE.
2. **Qual fluxo o app oferece primeiro (C-01).** Resolvido na v1.7: o app
   oferece external como padrão e device como opção secundária “Entrar com
   código (TV/catálogo)”.
3. **`rate_limited` no início do login.** O protocolo pede `rate_limited` quando
   a origem é 429. `LoginError::Network` não distingue. Recomendação: expor
   `Retry-After` em uma variante própria quando o engine precisar.
4. **Tolerância a falha de rede durante o polling.** Recomendação: repetir até
   três falhas de transporte consecutivas antes de devolver `Network`.
5. **Remover `store::load_tokens`, `save_tokens` e `clear_tokens`.** Recomendação:
   remover no próximo bump de versão do crate, depois de confirmar que
   `talune-apple` e `talune-android` não os chamam.
6. **Valor de `expires_in` quando o serviço omite.** Hoje 300 s, como antes.
   Recomendação: manter.

## 12. Testes

Sem rede real: servidor HTTP local de teste com roteiro de respostas
(`auth/test_support.rs`), `MemoryStore` que conta gravações e
`with_token_path` para não tocar o diretório real do usuário.

| Teste | Cobre |
| --- | --- |
| `start_returns_challenge_without_polling` | só `device_authorization`; sem polling; `Debug` sem `device_code` |
| `complete_returns_tokens_and_saves_once` | sucesso; gravação única no cofre injetado |
| `pending_then_success` | `authorization_pending` seguido de sucesso |
| `slow_down_increases_the_interval` | intervalo cresce após `slow_down` |
| `local_deadline_expires` e `expired_token_maps_to_expired` | expiração |
| `access_denied_maps_to_denied` | negação |
| `cancel_stops_polling` | cancelamento durante a espera |
| `start_network_failure` | `Network` sem servidor |
| `unreadable_success_maps_to_internal` | resposta ilegível |
| `login_is_idempotent_while_pending` | mesmo desafio, uma chamada ao serviço, um `Pending` |
| `concurrent_logins_share_one_request` | corrida de duas chamadas |
| `completion_emits_logged_in` | `LoggedIn` e estado |
| `failure_emits_failed_and_keeps_state` | `Failed` e estado anterior |
| `logout_is_idempotent` | segundo `logout` sem evento |
| `logout_cancels_pending_and_discards_tokens` | cancela, não grava |
| `events_only_on_state_change` | sequência exata de eventos |
| `cancel_login_emits_failed_cancelled` | `cancel_login()` |
| `invalid_refresh_emits_logged_out` | perda de sessão |
| `refresh_writes_only_through_the_injected_store` | uma gravação no store injetado |
| `manager_starts_logged_out_with_empty_or_corrupt_store` | sem sessão não derruba |

## 13. Critérios de aceite

- [ ] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` e
      `cargo test` verdes.
- [ ] `start_device_login` não escreve em stdout nem abre navegador.
- [ ] `login()` com pendente não expirado devolve o mesmo desafio.
- [ ] `logout()` é idempotente, cancela o pendente e apaga o cofre injetado.
- [ ] Evento só quando o estado muda.
- [ ] `Auth::refresh` grava só pelo `SecretStore` injetado.
- [ ] `device_code`, token e URL assinada ausentes de log, erro, `Debug`,
      teste e fixture.
- [ ] CLI `talune login --device` preserva a saída e a abertura de navegador.
- [ ] `CHANGELOG.md`, `docs/status.md`, `docs/route.md` e `docs/specs/auth.md`
      atualizados.

## 14. Atualização 2026-11-01: external sobre o gerenciador

O contrato v1.7 e o core implementam o fluxo external sem duplicar a regra do
device:

| Peça | Implementação |
| --- | --- |
| `LoginFlow` | `External` além de `Device`, `#[non_exhaustive]` |
| Início | `Auth::start_external_login(redirect)` gera verifier, challenge S256, state e URL; sem rede |
| Fim | `ExternalLogin::finish(callback_url)` valida state/error e troca o code; não grava |
| Gerenciador | `login(External)` guarda `ExternalLogin` no pendente e emite `Pending`; sem polling |
| Conclusão | `complete_external(login_id, callback_url)` valida id e prazo, conclui, grava pelo `SecretStore` e emite `LoggedIn` uma vez |
| Invólucro CLI | `Auth::login_external(redirect)` inicia, imprime, abre navegador, lê a URL e grava |
| Erros | state inválido/sem code → `Internal` antes da rede; `access_denied` → `Denied`; `expired`/`invalid_grant` → `Expired`; 429/5xx/transporte → `Network` |
| Cancelamento | `cancel_login()` e `logout()` descartam o pendente external e emitem `Failed`/`LoggedOut` |

O `ExternalLogin` não deriva `Debug`; o `Debug` manual mostra só o desafio e
omite verifier, state e redirect. A URL de callback não é logada nem
persistida. Testes novos em `auth/external_tests.rs` e
`auth/manager_tests.rs`: URL PKCE, troca com verifier, state errado, URL vazia,
URL sem code, negado, expirado, rede, corpo ilegível, idempotência do pendente,
evento único, conclusão repetida, `login_id` desconhecido, cancelamento e
logout.
