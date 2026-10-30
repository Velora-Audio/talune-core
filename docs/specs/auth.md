# Auth spec

Última atualização: 2026-10-30. Código: `crates/talune-api/src/auth.rs`,
`config.rs`, `store.rs`, `desktop_session.rs`.

## 1. Objetivo

Padrão de mercado definido em [ADR 0010](../adr/0010-auth-market-standard.md):
PKCE mobile com redirect externo, escopos `r_usr w_usr`, token no cofre do SO.


Obter e manter credenciais TIDAL para catálogo e playback, sem embutir segredos
no app e sem logar tokens.

## 1.1 Escolha de credencial

A credencial do app é resolvida em um único ponto antes de qualquer fluxo.
Contrato, precedência, fallback e rotação em
[credentials.md](credentials.md) e [ADR 0008](../adr/0008-credential-candidates.md).

## 2. Fluxos implementados

### 2.1 Authorization Code + PKCE (app de desenvolvedor)

Implementado em `Auth::login`:

1. Gera `code_verifier` (64 chars alfanuméricos) e `code_challenge` S256.
2. Sobe listener TCP no endereço loopback do `redirect_uri`: `127.0.0.1`,
   `localhost` (mapeado para `127.0.0.1` sem DNS) ou `[::1]`. Sem
   `SO_REUSEADDR`.
3. Monta `https://login.tidal.com/authorize` com:

   ```
   response_type=code
   client_id
   redirect_uri
   code_challenge_method=S256
   code_challenge
   state
   scope=<TIDAL_SCOPES>
   client_unique_key=<TIDAL_CLIENT_UNIQUE_KEY>   (se configurado)
   ```

4. Abre o navegador (`webbrowser`), aguarda callback por até 300 s.
5. Callback só aceita o path do redirect. Path errado recebe 404; URL
   inválida, `state` inválido ou callback sem `code`/`error` recebe 400. Em
   todos os casos o loop continua. Conexão ociosa é fechada em 5 s.
6. Valida `state`, extrai `code`.
7. Troca em `https://auth.tidal.com/v1/oauth2/token` com Basic
   `client_id:client_secret`, incluindo `client_unique_key` no form quando
   configurado.
8. Salva os tokens em `%APPDATA%\Talune\tokens.json` (escrita atômica via
   `.tmp` + rename).

**Requisitos do app de desenvolvedor:**

- `client_unique_key` obrigatório; sem ele o authorize falha com 1002.
- Scopes pedidos: `playback user.read collection.read playlists.read
  search.read entitlements.read`.
- Resultado: token com `at: THIRD_PARTY`. O v1 exige `r_usr`, que é
  internal-only, então este token entrega apenas preview 30 s
  (`FULL_REQUIRES_HIGHER_ACCESS_TIER` no v2).

### 2.2 Sessão legado experimental (desktop oficial)

Implementado em `desktop_session::find_desktop_token` (ADR 0002):

1. Localiza `IndexedDB/...indexeddb.leveldb` do TIDAL desktop (Windows:
   `%APPDATA%\TIDAL\IndexedDB`; macOS: `~/Library/Application Support/TIDAL/`).
2. Lê `.log`/`.ldb` como texto e extrai JWTs por regex.
3. Aceita apenas JWT não expirado com `at: INTERNAL` ou `PARTNER`.
4. Guarda o token com `exp` mais distante; `client_id` vem do claim `cid` da
   sessão (client interno do desktop; nunca citar o ID em docs ou logs).
5. `sync-token` persiste esse token no mesmo `tokens.json`.

Sem refresh token: quando expira (~4 h), rodar `sync-token` de novo.

### 2.3 Refresh

`Auth::refresh` usa `grant_type=refresh_token` no mesmo endpoint, com Basic e
`client_unique_key` se configurado. Preserva o refresh antigo quando a resposta
não traz um novo. Só existe para tokens do fluxo PKCE; o token legado não tem
refresh token.

### 2.3.1 Renovação sob 401

`talune_api::TokenSource` é o contrato mínimo de credencial: `access_token()`
devolve o token atual e `refresh()` devolve um token novo ou erro. O
`V1Client` guarda `Option<Arc<dyn TokenSource>>` e o token em estado
compartilhado entre clones. `new(token, country)` continua sem refresh;
`with_token_source(source)` liga a renovação.

Quando `playback_info` ou `get_json` recebe 401 e existe source, o cliente
chama `refresh()` uma vez, troca o token e repete a requisição uma vez. Um
segundo 401 devolve `PlaybackError::CredentialRevoked` (ou o erro de status)
sem novo refresh. Falha no refresh devolve o 401 original. O lock do token não
atravessa `.await`.

### 2.4 Client credentials

`Auth::client_credentials` existe, mas o token **não é persistido**: o fluxo
`valid_tokens` só o usa em memória quando não há tokens salvos. Não serve para
v1 playback (401/6004) nem para full playback.

### 2.5 Device login

Indisponível para apps externos. Não implementar.

## 3. Tokens

`StoredTokens` (`store.rs`):

```json
{
  "access_token": "...",
  "refresh_token": "null ou string",
  "expires_at": 0,
  "token_type": "Bearer",
  "scope": "null ou string",
  "client_id": "..."
}
```

Regras:

- `is_expired()`: faltam < 60 s.
- `valid_tokens()`: token válido → usa; expirado com refresh → renova; expirado
  sem refresh → erro `token expirado; faça login novamente`; sem tokens →
  client credentials em memória.
- Refresh token e access token nunca vão para logs.
- `logout` remove o arquivo de tokens.

## 4. Storage

| Plataforma | Storage |
| --- | --- |
| Windows (hoje) | `%APPDATA%\Talune\tokens.json` |
| Windows (planejado) | DPAPI/Credential Manager antes do MVP gráfico |
| macOS/iOS | Keychain (planejado) |
| Linux | Secret Service (planejado) |
| Android | Keystore + EncryptedSharedPreferences (planejado) |

## 5. Configuração

`.env` local (nunca commitado). Variáveis lidas em `Config::from_env`:

| Variável | Obrigatória | Uso |
| --- | --- | --- |
| `TIDAL_CLIENT_ID` | sim | app de desenvolvedor |
| `TIDAL_CLIENT_SECRET` | sim | troca de código/refresh |
| `TIDAL_REDIRECT_URI` | não | default `http://127.0.0.1:8788/callback` |
| `TIDAL_SCOPES` | não | lista de scopes no authorize |
| `TIDAL_COUNTRY` | não | default `BR` |
| `TIDAL_CLIENT_UNIQUE_KEY` | sim para scopes | exigido pelo authorize |

O redirect URI precisa estar registrado no TIDAL Developer.

## 6. Erros

| Erro | Situação | Ação |
| --- | --- | --- |
| `invalid_client` | id/secret errados | conferir `.env` |
| `invalid_grant` | code/verifier inválido | refazer login |
| `invalid_redirect_uri` | URL não registrada | registrar no dashboard |
| 1002 no authorize | faltou `client_unique_key` ou scope não permitido | revisar `.env` |
| 401/6004 | sem access tier para v1 | usar sessão legado ou aceitar preview |
| `login expirou` | callback não chegou em 300 s | rodar de novo |
| `state inválido` | mismatch de state | abortar |
| `token expirado; faça login novamente` | token sem refresh | `login` ou `sync-token` |
| `IndexedDB ... não encontrado` | desktop não instalado/logado | logar no desktop oficial |

## 7. Segurança

- Client secret só no CLI/dev; app distribuído não carrega secret.
- Token importado só via stdin (`import-token`), nunca por argumento.
- Rotacionar secret se exposto em chat, log ou commit.
- PKCE obrigatório; sem implicit flow; sem device login.
- Token legado expira em ~4 h; nunca redistribuir.

## 8. Critérios de aceite

- Login PKCE completo em < 60 s.
- Refresh automático sem intervenção quando há refresh token.
- Token expirado sem refresh gera erro claro, não crash.
- `logout` remove tokens do disco.
- Nenhum segredo em `git status`.

## 2.6 Device code (padrão de mercado)

`Auth::login_device` implementa RFC 8628:

```
POST https://auth.tidal.com/v1/oauth2/device_authorization
  client_id=<cliente de device>
  scope=r_usr w_usr w_sub

→ device_code, user_code, verificationUri, verificationUriComplete, expiresIn, interval
```

O usuário aprova em `link.tidal.com/<código>`; o app faz polling no token
endpoint com `grant_type=urn:ietf:params:oauth:grant-type:device_code`,
tratando `authorization_pending`, `slow_down` e expiração.

Limite conhecido: o cliente de device não recebe o escopo `playback`; o
`playbackinfo` v1 exige `playback r_usr`. Use device para catálogo e validação
de sessão, não para tocar.

## 2.7 PKCE com redirect externo (colar URL)

`Auth::login_external(redirect)`:

1. Gera `code_verifier`/`code_challenge` S256 e `state`.
2. Abre `login.tidal.com/authorize` com o `redirect_uri` do client.
3. O usuário autoriza e cola a URL final (`...?code=...&state=...`).
4. Valida `state`, extrai `code` e troca no token endpoint com o mesmo
   `redirect_uri` e o `code_verifier`.

Existe porque clientes mobile registram redirect em `tidal.com/android/login/auth`
e não aceitam loopback. É o caminho usado por `tidash`, `riptide` e `mare`.

CLI: `talune login --paste` com `TIDAL_REDIRECT_URI` do client.

## 2.8 Cofre do token

`secret::SecretStore`:

| Plataforma | Backend |
| --- | --- |
| macOS | Keychain via `security` (`add/find/delete-generic-password`, serviço `Talune`) |
| outros | arquivo `tokens.secret` com permissão `0600` |

`store::load_tokens` lê o cofre primeiro e migra token antigo em JSON para lá,
apagando o arquivo em claro. `save_tokens` grava só no cofre.

## 2.9 Client id padrão

Sem `TIDAL_CLIENT_ID`, o core usa o client de device conhecido
(`DEFAULT_CLIENT_ID`). É identificador, não segredo; sobrescreva por env para
usar app próprio ou de outro fluxo.
