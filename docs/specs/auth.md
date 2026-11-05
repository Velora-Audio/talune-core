# Auth spec

Última atualização: 2026-11-04. Código: `crates/talune-api/src/auth.rs`,
`config.rs`, `store.rs`, `secret.rs`, `desktop_session.rs`. Decisão de política:
[ADR 0011](../adr/0011-community-auth-policy.md).

## 1. Objetivo

Obter e manter credenciais TIDAL para catálogo e playback sem embutir segredo
no app, sem gravar access token em disco no caminho refreshable e sem logar
token.

O fluxo padrão é Authorization Code + PKCE público S256, com redirect externo
ou loopback e `state` validado. Device code fica restrito a catálogo e TV.
Client credentials não serve para playback. A sessão legada do desktop continua
como diagnóstico opt-in, fora do caminho distribuído.

## 2. Fluxos

### 2.1 Authorization Code + PKCE com loopback

`Auth::login`:

1. Gera `code_verifier` (64 chars alfanuméricos) e `code_challenge` S256.
2. Sobe listener TCP no loopback do `redirect_uri`: `127.0.0.1`, `localhost`
   (mapeado para `127.0.0.1`, sem DNS) ou `[::1]`. Sem `SO_REUSEADDR`.
3. Monta `https://login.tidal.com/authorize` com `response_type=code`,
   `client_id`, `redirect_uri`, `code_challenge_method=S256`,
   `code_challenge`, `state`, `scope` e `client_unique_key` quando configurado.
4. Abre o navegador do sistema (`webbrowser`) e aguarda callback por até 300 s.
5. Callback só aceita o path do redirect. Path errado recebe 404; URL inválida,
   `state` inválido ou callback sem `code`/`error` recebe 400. Em todos os casos
   o loop continua. Conexão ociosa fecha em 5 s.
6. Valida `state`, extrai `code`.
7. Troca em `/v1/oauth2/token` com `client_id` no corpo (cliente público) ou
   Basic (cliente confidencial de desenvolvimento), incluindo
   `client_unique_key` quando configurado.
8. Persiste refresh + metadados no `SecretStore` injetado e mantém o access
   token só na sessão em memória.

### 2.2 PKCE com redirect externo e colagem

Implementado em `auth/external.rs` e dividido em iniciar/concluir:

- `Auth::start_external_login(redirect)` gera `code_verifier` (64 chars),
  `code_challenge` S256, `state` e a URL de autorização; devolve `ExternalLogin`
  com `LoginChallenge` (`flow: external`, sem `user_code`, `interval: 0`,
  `expires_in: 300`). Não chama a rede, não imprime e não abre navegador.
- `ExternalLogin::finish(callback_url)` valida prazo, `state` e `error`, extrai
  o `code` e troca em `/v1/oauth2/token` com o mesmo `redirect_uri` e o
  `code_verifier`. Não grava; devolve `StoredTokens` para o chamador.
- `Auth::login_external(redirect)` segue como invólucro do CLI: inicia, imprime
  a URL, abre o navegador, lê a URL colada e grava pelo `SecretStore` injetado.
- `LoginManager::login(External)` guarda o pendente com o `ExternalLogin` e
  emite `Pending`. `LoginManager::complete_external(login_id, callback_url)`
  valida o `login_id`, conclui a troca, grava pelo `SecretStore`, atualiza a
  sessão e emite `LoggedIn` uma vez. Não há polling.
- Erros mapeiam para `LoginError`: `state` divergente e URL sem `code` viram
  `Internal` sem chamada de rede; `error=access_denied` vira `Denied`;
  `error=...expired...` ou `invalid_grant` viram `Expired`; 429/5xx/transporte
  viram `Network`; o resto vira `Internal` sem vazar corpo.
- O `code` é de uso único: o segundo `complete_external` com o mesmo
  `login_id` falha e não emite outro `LoggedIn`. A URL de callback não é
  logada nem persistida.

É o caminho padrão do cliente Windows e do CLI quando o redirect não é loopback.
Nenhum WebView embutido é usado. O protocolo v1.7 expõe esse fluxo em
`auth.login { flow: "external" }` + `auth.complete`.

### 2.3 Device code em duas etapas e gerenciador de login

O device flow é dividido em iniciar e concluir (spec
`2026-10-31-auth-device-login-split.md`, ADR 0015):

- `Auth::start_device_login` faz `POST device_authorization` com `client_id` e
  `scope` da `Config` (Basic quando há `client_secret`), valida a resposta
  (`verification_uri` e `verification_uri_complete` precisam ser URL absoluta
  `https` com host; caso contrário `Internal` sem polling) e devolve
  `DeviceLogin` com o `LoginChallenge` (`login_id` opaco, `flow: device`,
  `user_code`, `verification_uri`, `verification_uri_complete`,
  `expires_in`, `interval`). Não imprime, não abre navegador, não faz polling.
- `DeviceLogin::complete` faz o polling no token endpoint com
  `grant_type=urn:ietf:params:oauth:grant-type:device_code`, cancelável por
  `LoginCancel`. Sucesso grava no `SecretStore` injetado e define a sessão em
  memória. `authorization_pending` repete após `interval` (piso 1 s);
  `slow_down` soma 5 s; `expired_token` vira `Expired`; `access_denied` vira
  `Denied`; transporte/429/5xx vira `Network`; resto vira `Internal`. O
  `device_code` fica em campo privado, sem `Debug`, e nunca cruza a fronteira.
- `Auth::login_device` segue como invólucro fino (start + complete com
  `LoginCancel` novo) para o CLI. O CLI (`talune login --device`) imprime o
  desafio e abre o navegador; o core não imprime nem abre navegador.

`LoginManager` guarda no máximo um login pendente e publica `LoginEvent` por
`broadcast` só quando o estado muda: `login(Device)` é idempotente (pendente
não expirado devolve o mesmo desafio, uma chamada ao serviço);
`cancel_login()` e `logout()` cancelam o pendente e descartam tokens tardios
sem gravar; `state()`/`status()` expõem `logged_in` e `pending` separados;
falha com sessão ativa volta ao estado anterior. `Auth` opera sem sessão; perda
de sessão por refresh rejeitado (`invalid_grant` em 400/401) limpa o cofre
injetado e chega ao gerenciador por gancho síncrono, sem exigir runtime na
construção. Nenhum caminho de `Auth` grava fora do `SecretStore` injetado em
`Auth::new`.

Limite (C-01, resolvido): device fica em catálogo/TV; `external` (PKCE) é o
login de playback no cliente Windows e no CLI. O protocolo v1.7 separa
`auth.login { flow: "external" }` de `auth.complete`. Device continua no wire.

### 2.4 Refresh

`Auth::refresh` usa `grant_type=refresh_token` no mesmo endpoint, com
`client_id`/Basic e `client_unique_key` quando configurado. Preserva o refresh
antigo quando a resposta não traz um novo. Só existe para tokens do fluxo PKCE;
o token legado do desktop não tem refresh.

Sessões irrecuperáveis derrubam a sessão (`lose_session`: limpa o cofre, zera
a sessão em memória e dispara o gancho de perda, virando `LoggedOut` no
`LoginManager`):

- refresh sem refresh token;
- sessão de outro `client_id` (diferente da `Config`), que falha fechado: sem
  POST nem uso do token, mesmo se não expirado;
- `valid_tokens` com token expirado e sem refresh.

O refresh é single-flight por instância de `Auth`: chamadas concorrentes de
clones compartilham um `tokio::sync::Mutex`, e a segunda chamada reutiliza a
sessão recém-renovada em vez de disparar outro POST. A sessão é mantida em
memória e o cofre guarda refresh + metadados. `Auth` implementa `TokenSource`,
então `V1Client::with_token_source` pode renovar em 401.

### 2.5 Renovação sob 401 e 429

`talune_api::TokenSource` é o contrato mínimo de credencial:
`access_token()` devolve o token atual e `refresh()` devolve um token novo ou
erro. O `V1Client` guarda `Option<Arc<dyn TokenSource>>` e o token em estado
compartilhado entre clones. `new(token, country)` continua sem refresh;
`with_token_source(source)` liga a renovação.

Quando `playback_info` ou `get_json` recebe 401 e existe source, o cliente chama
`refresh()` uma vez, troca o token e repete a requisição uma vez. Um segundo 401
devolve `PlaybackError::CredentialRevoked` (ou o erro de status) sem novo
refresh. Falha no refresh devolve o 401 original. O lock do token não atravessa
`.await`.

`playback_info` e `get_json` tratam 429 com `Retry-After`, limitado a 10 s e a
três tentativas. `playback_info` devolve `PlaybackError::RateLimited` quando o
limite persiste. O token endpoint não faz retry automático de 429: erro de
credencial deve aparecer para o chamador, sem máscara.

### 2.6 Client credentials

`Auth::client_credentials` existe, mas o token não é persistido e
`valid_tokens` não cai nesse fluxo. Não serve para v1 playback (401/6004) nem
para full playback.

### 2.7 Sessão legado experimental

Implementado em `desktop_session::find_desktop_token` (ADR 0002), atrás da
feature `legacy-desktop-session`, desligada por padrão. O módulo e o comando
`sync-token` não entram no build padrão nem no release.

1. Localiza `IndexedDB/...indexeddb.leveldb` do TIDAL desktop (Windows:
   `%APPDATA%\TIDAL\IndexedDB`; macOS: `~/Library/Application Support/TIDAL/`).
2. Lê `.log`/`.ldb` como texto e extrai JWTs por regex.
3. Aceita apenas JWT não expirado com `at: INTERNAL` ou `PARTNER`.
4. Guarda o token com `exp` mais distante; `client_id` vem do claim `cid` da
   sessão (client interno do desktop; nunca citar o ID em docs ou logs).
5. `sync-token` persiste esse token no cofre.

Sem refresh token: quando expira (~4 h), rodar `sync-token` de novo. O token
legado não é redistribuído e não entra no caminho de release: só existe no build
com `--features legacy-desktop-session`.

## 3. Tokens e storage

`StoredTokens` (`store.rs`) tem `access_token`, `refresh_token`, `expires_at`,
`token_type`, `scope` e `client_id`.

Regras:

- `has_access_token()` indica se há access em memória.
- `is_expired()`: sem access ou faltam < 60 s.
- Access token só vive na sessão em memória de `Auth`.
- O cofre grava refresh + metadados e omite o access quando há refresh.
- Token sem refresh (`sync-token`, `import-token`) não pode ser reemitido; para
  não quebrar o diagnóstico legado, esse registro mantém o access no cofre. É
  exceção explícita e isolada, removida quando o modo legado sair.
- `valid_tokens()`: sessão em memória válida → usa; senão lê o cofre, renova se
  houver refresh, devolve erro claro se expirou sem refresh; sem tokens →
  erro. Tokens com `client_id` diferente da `Config` falham fechado: sem
  chamada de rede e com a sessão derrubada (`lose_session`). Token expirado
  sem refresh derruba a sessão em vez de zumbi no gerenciador. Nunca cai em
  client credentials.
- `logout` revoga no servidor quando há access, limpa o cofre e descarta a
  sessão em memória.
- Refresh token e access token nunca vão para logs.

### 3.1 Cofre

`secret::SecretStore` é injetado em `Auth::new(config, store)`:

| Plataforma | Backend |
| --- | --- |
| macOS (CLI/dev) | Keychain via `security` (serviço `Talune`) |
| outros (CLI/dev) | arquivo `tokens.secret` com permissão `0600` |
| Windows (cliente) | DPAPI, dono `talune-audio` |
| macOS/iOS (cliente) | Keychain nativo, injetado pelo cliente |
| Android | Keystore + EncryptedSharedPreferences, injetado pelo cliente |
| Linux (cliente) | Secret Service, injetado pelo cliente |

`default_store()` existe só para CLI e desenvolvimento. O core não escolhe
cofre para o app distribuído e não usa o default em `Auth` quando o chamador
injeta um store. `store::{load,save,clear}_tokens_with` são a API canônica;
as variantes sem store estão depreciadas.

### 3.2 Migração e erros

`load_tokens_with`:

1. Lê o cofre.
2. Se o cofre tem JSON válido, usa e remove `tokens.json` legado.
3. Se o cofre está corrompido e existe `tokens.json` válido, migra e remove o
   arquivo em claro.
4. Se o cofre está corrompido e não há legado, devolve erro
   `cofre de tokens corrompido`.
5. Se não há cofre nem legado, devolve `None`.

`save_tokens_with` grava no cofre e remove o `tokens.json` legado.
`clear_tokens_with` limpa o cofre e remove o legado, mesmo se uma das operações
falhar.

## 4. Configuração

`.env` local (nunca commitado). Variáveis lidas em `Config::from_env`:

| Variável | Obrigatória | Uso |
| --- | --- | --- |
| `TIDAL_CLIENT_ID` | não | override do client; default é o client Android público já adotado |
| `TIDAL_CLIENT_SECRET` | não | só cliente confidencial de desenvolvimento |
| `TIDAL_REDIRECT_URI` | não | default `https://tidal.com/android/login/auth` |
| `TIDAL_SCOPES` | não | default `r_usr w_usr` |
| `TIDAL_COUNTRY` | não | default `BR` |
| `TIDAL_CLIENT_UNIQUE_KEY` | não | exigido por alguns clients no authorize |

O redirect URI precisa estar registrado no client usado. O client ID é
identificador OAuth, não token. O risco de ToS, tier e rotação está no
[ADR 0011](../adr/0011-community-auth-policy.md); nenhum valor de client ID é
documentado, logado ou usado como segredo.

## 5. Erros

| Erro | Situação | Ação |
| --- | --- | --- |
| `invalid_client` | id/secret errados ou client revogado | conferir `.env`, trocar client ou aguardar rotação |
| `invalid_grant` | code/verifier/refresh inválido | refazer login |
| `invalid_redirect_uri` | URL não registrada | registrar no client ou usar paste/loopback |
| 1002 no authorize | faltou `client_unique_key` ou scope não permitido | revisar config |
| 401/6004 | sem access tier para v1 | usar sessão legado, v2 ou aceitar preview |
| `login expirou` | callback não chegou em 300 s | rodar de novo |
| `state inválido` | mismatch de state | abortar |
| `token expirado; faça login novamente` | token sem refresh | `login` ou `sync-token` |
| `sessão de outro client; faça login` | cofre guarda token de `client_id` diferente | refazer login com o client da `Config` |
| `cofre de tokens corrompido` | JSON inválido e sem legado | refazer login |
| `IndexedDB ... não encontrado` | desktop não instalado/logado | logar no desktop oficial |

## 6. Segurança

- Client secret só no CLI/dev; app distribuído não carrega secret.
- Token importado só via stdin (`import-token`), nunca por argumento.
- Rotacionar secret se exposto em chat, log ou commit.
- PKCE obrigatório; sem implicit flow; sem WebView de login.
- `state` validado em loopback e colagem.
- Access token só em memória no caminho refreshable.
- Redirect loopback só aceita `http` em endereço loopback.
- Token legado expira em ~4 h; nunca redistribuir.
- Client ID Android público não é segredo, mas é identificador de terceiro:
  risco de impersonação/ToS, tier concedido ao client e quebra por rotação.
- Nenhum log recebe token, URL assinada, client ID ou secret.
- Nenhum código GPL/AGPL no binário.

## 7. Critérios de aceite

- Login PKCE completo em < 60 s.
- Callback com `state` errado não troca código.
- Refresh automático sem intervenção quando há refresh token.
- Refresh concorrente dispara um único POST.
- Token expirado sem refresh gera erro claro, não crash.
- Access token não aparece no cofre quando há refresh.
- `logout` revoga, limpa o cofre e descarta a sessão em memória.
- Cofre corrompido com legado válido migra; sem legado, erro claro.
- Nenhum segredo em `git status`.

## 8. Testes

`crates/talune-api` cobre:

- login externo com state válido e state errado;
- iniciar/concluir external com mock HTTP: URL PKCE, troca com `code_verifier`,
  URL vazia, URL sem `code`, `access_denied`, `invalid_grant`, 5xx e corpo
  ilegível sem vazamento;
- `LoginManager` external: idempotência do pendente, evento único, conclusão
  repetida, `login_id` desconhecido, state errado, cancelamento e logout;
- persistência de refresh sem access;
- refresh single-flight com oito chamadas concorrentes;
- `valid_tokens` após reinício com oito chamadas concorrentes;
- sessão em memória sem leitura do cofre;
- preservação do refresh antigo quando a resposta não traz novo;
- erro sem refresh token;
- `TokenSource` renovando a sessão atual;
- `TokenSource` renovando token rejeitado que ainda não expirou;
- logout com revogação e limpeza;
- token expirado sem refresh;
- sessão sem refresh derrubada ao expirar, com o cofre limpo e o gancho de
  perda disparado;
- refresh sem refresh token derruba a sessão;
- sessão de outro client falha fechado, com rede zero, tanto não expirada
  quanto expirada, no `valid_tokens` e no `refresh`;
- `LoginManager` cai para `LoggedOut` quando a sessão fica irrecuperável
  sem refresh;
- desafio de device com `verification_uri`/`verification_uri_complete` fora de
  `https` absoluto falha em `start`, sem polling e sem gravar;
- migração de `tokens.json`, cofre corrompido com e sem legado;
- remoção do legado em save/clear;
- loopback válido e inválido.

## 9. Pendências

- `talune-audio`: `SecretStore` com DPAPI antes do MVP (feito em
  `windows/secret`); o root repassa o cofre ao core.
- Cliente Apple: injetar Keychain nativo e usar `ASWebAuthenticationSession`.
- Cliente Android: Custom Tabs, intent filter, EncryptedSharedPreferences e
  device code só para TV/catálogo.
- Pinning de certificado no host de auth.
- O cliente injeta `Auth::new(config, store)`; nunca expor access token à UI.
