# Auth spec

Última atualização: 2026-10-31. Código: `crates/talune-api/src/auth.rs`,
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

`Auth::login_external(redirect)` é o caminho de clientes mobile cujo redirect
está registrado em domínio da TIDAL:

1. Gera `code_verifier`, `code_challenge` S256 e `state`.
2. Abre o authorize no navegador do sistema.
3. O usuário cola a URL final (`...?code=...&state=...`).
4. Valida `state` e `error`, extrai `code` e troca com o mesmo `redirect_uri` e
   o `code_verifier`.
5. Persiste e mantém a sessão como no fluxo 2.1.

É o caminho padrão do CLI quando o redirect não é loopback. Nenhum WebView
embutido é usado.

### 2.3 Device code

`Auth::login_device` implementa RFC 8628:

```
POST https://auth.tidal.com/v1/oauth2/device_authorization
  client_id=<cliente de device>
  scope=r_usr w_usr w_sub

→ device_code, user_code, verificationUri, verificationUriComplete, expiresIn, interval
```

O usuário aprova em `link.tidal.com/<código>`; o app faz polling no token
endpoint com `grant_type=urn:ietf:params:oauth:grant-type:device_code` e trata
`authorization_pending`, `slow_down` e expiração.

Limite: o cliente de device não recebe o escopo `playback`. Use device apenas
para catálogo, validação de sessão e TV. Não use para tocar.

### 2.4 Refresh

`Auth::refresh` usa `grant_type=refresh_token` no mesmo endpoint, com
`client_id`/Basic e `client_unique_key` quando configurado. Preserva o refresh
antigo quando a resposta não traz um novo. Só existe para tokens do fluxo PKCE;
o token legado do desktop não tem refresh.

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

Implementado em `desktop_session::find_desktop_token` (ADR 0002):

1. Localiza `IndexedDB/...indexeddb.leveldb` do TIDAL desktop (Windows:
   `%APPDATA%\TIDAL\IndexedDB`; macOS: `~/Library/Application Support/TIDAL/`).
2. Lê `.log`/`.ldb` como texto e extrai JWTs por regex.
3. Aceita apenas JWT não expirado com `at: INTERNAL` ou `PARTNER`.
4. Guarda o token com `exp` mais distante; `client_id` vem do claim `cid` da
   sessão (client interno do desktop; nunca citar o ID em docs ou logs).
5. `sync-token` persiste esse token no cofre.

Sem refresh token: quando expira (~4 h), rodar `sync-token` de novo. O token
legado não é redistribuído e não entra no caminho de release.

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
  erro. Nunca cai em client credentials.
- `logout` revoga no servidor quando há access, limpa o cofre e descarta a
  sessão em memória.
- Refresh token e access token nunca vão para logs.

### 3.1 Cofre

`secret::SecretStore` é injetado em `Auth::new(config, store)`:

| Plataforma | Backend |
| --- | --- |
| macOS (CLI/dev) | Keychain via `security` (serviço `Talune`) |
| outros (CLI/dev) | arquivo `tokens.secret` com permissão `0600` |
| Windows (app) | DPAPI/Credential Manager, dono `talune-windows` |
| macOS/iOS (app) | Keychain nativo, injetado pelo app |
| Android | Keystore + EncryptedSharedPreferences, injetado pelo app |
| Linux (app) | Secret Service, injetado pelo app |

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
- migração de `tokens.json`, cofre corrompido com e sem legado;
- remoção do legado em save/clear;
- loopback válido e inválido.

## 9. Pendências

- `talune-windows`: `SecretStore` com DPAPI/Credential Manager antes do MVP.
- `talune-apple`: injetar Keychain nativo e usar `ASWebAuthenticationSession`.
- `talune-android`: Custom Tabs, intent filter, EncryptedSharedPreferences e
  device code só para TV/catálogo.
- `talune-ffi`: passar `SecretStore` no init e nunca expor access token à UI.
- Pinning de certificado no host de auth.
- Atualizar apps para a nova assinatura `Auth::new(config, store)`.
