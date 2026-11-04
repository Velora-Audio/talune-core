# Community auth — implementação no core

Data: 2026-10-31. Branch: `feat/community-auth`, base `main` `d1db6dd`.
Escopo: `talune-core` apenas. Sem push, merge ou delete. Decisão de política em
[ADR 0011](../adr/0011-community-auth-policy.md).

## 1. O que mudou

### 1.1 `Auth` com `SecretStore` injetado

`Auth::new(config, store: Arc<dyn SecretStore>)` substitui o construtor que
usava `default_store`. O core não escolhe mais cofre no caminho de biblioteca.
O CLI e o exemplo de benchmark injetam `secret::default_store()` de forma
explícita, porque são ferramentas de desenvolvimento.

`Auth` mantém:

- `session`: access token em memória, compartilhado entre clones;
- `refresh_lock`: `tokio::sync::Mutex` para refresh single-flight;
- `token_path`: opcional, só para testes; produção usa o caminho padrão do
  cofre.

O CLI passou a usar `load_tokens_with`, `save_tokens_with` e
`clear_tokens_with`. `logout` agora revoga no servidor e limpa o cofre.

### 1.2 Access token fora do disco

O cofre grava um registro com refresh, `expires_at`, `token_type`, `scope` e
`client_id`. Quando há refresh, o access token é omitido na serialização.
`StoredTokens::has_access_token` e `is_expired` tratam a ausência de access.

Token sem refresh (`sync-token`, `import-token`) mantém o access no cofre por
exceção documentada: sem refresh, o token não pode ser reemitido e a sessão
legada deixaria de funcionar entre comandos. A exceção está registrada no
ADR 0011 e em `auth.md`.

### 1.3 Migração e erros

`load_tokens_with`:

- cofre válido vence e remove `tokens.json` legado;
- cofre corrompido com legado válido migra e remove o arquivo em claro;
- cofre corrompido sem legado devolve `cofre de tokens corrompido`;
- ausência dos dois devolve `None`.

`save_tokens_with` remove o legado. `clear_tokens_with` remove cofre e legado
mesmo quando uma das operações falha, para não deixar token em claro.

### 1.4 Refresh e retry

- Refresh single-flight por instância de `Auth`; oito chamadas concorrentes
  disparam um POST.
- `valid_tokens` reutiliza a sessão em memória e só lê o cofre quando necessário.
- `Auth` implementa `TokenSource`; o `V1Client` pode renovar em 401.
- `get_json` ganhou retry de 429 com `Retry-After`, teto de 10 s e três
  tentativas, igual ao `playback_info`.
- Token endpoint continua sem retry automático de 429.

### 1.5 Assinatura pública

Mudança necessária: `Auth::new(config)` → `Auth::new(config, store)`.
Chamadas internas ajustadas em `talune-cli` e
`crates/talune-playback/examples/ttfs_bench.rs`. Apps precisam passar o
`SecretStore` nativo.

## 2. Arquivos tocados

| Arquivo | Mudança |
| --- | --- |
| `crates/talune-api/src/auth.rs` | store injetado, sessão, single-flight, `TokenSource`, migração, testes |
| `crates/talune-api/src/store.rs` | registro de cofre sem access, migração, erros, testes |
| `crates/talune-api/src/secret.rs` | `SecretStore: Send + Sync`, `default_store` em `Arc`, cofre de memória para teste |
| `crates/talune-api/src/v1.rs` | retry de 429 em `get_json`, testes |
| `crates/talune-cli/src/main.rs` | construtor novo, cofre explícito, logout com revogação |
| `crates/talune-playback/examples/ttfs_bench.rs` | construtor novo |
| `docs/adr/0011-community-auth-policy.md` | política, risco ToS, limites, proveniência |
| `docs/specs/auth.md` | spec reescrita para o comportamento atual |
| `docs/specs/credentials.md` | client ID, storage, ciclo de vida |
| `docs/specs/security.md` | access em memória, cofre, risco de client ID |
| `docs/specs/ffi.md` | `SecretStore` no init, access não cruza a UI |
| `docs/specs/cli.md` | storage e logout |
| `docs/status.md`, `docs/route.md` | estado e pendências |
| `CHANGELOG.md` | entradas da mudança |

## 3. Testes

Comandos executados no worktree:

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```

Resultado: 177 testes verdes. `talune-api`: 66. O restante: library 3,
playback 54 + 2 de decode + 14 de stream, player 7 + 4 de payload + 27 de
integração.

Cobertura nova de auth/cofre:

- login externo com state válido;
- state errado não faz requisição nem grava;
- acesso só em memória após login;
- refresh single-flight com oito chamadas;
- `valid_tokens` após reinício com oito chamadas;
- sessão em memória sem leitura do cofre;
- preservação do refresh antigo;
- erro sem refresh token;
- `TokenSource` renovando a sessão;
- `TokenSource` renovando token rejeitado que ainda não expirou;
- logout revoga, limpa cofre e sessão;
- token expirado sem refresh;
- migração de `tokens.json`;
- cofre corrompido com e sem legado;
- remoção do legado em save/clear;
- 429 em `get_json` com e sem limite.

## 4. Pendências por plataforma

### Windows

- Implementar `SecretStore` com DPAPI/Credential Manager em `talune-windows`.
- Injetar o store no `Auth`; remover dependência de `default_store`.
- Abrir o authorize no browser do sistema e tratar retorno no app.

### Apple

- Injetar Keychain nativo, não o `security` do CLI.
- Usar `ASWebAuthenticationSession` para o redirect externo.
- Expor auth pelo `talune-ffi` sem entregar access token à UI.

### Android

- Custom Tabs para o authorize; intent filter para o redirect.
- EncryptedSharedPreferences/Keystore como `SecretStore`.
- Device code só em TV/catálogo, nunca playback.
- Atualizar bindings para `Auth::new(config, store)`.

### Core

- Pinning de certificado no host de auth.
- Avaliar retry de 429 no token endpoint.
- Remover a persistência do token legado sem refresh quando o modo sair.
- `credential.rs` e medição de teto continuam pendentes de outra frente.

## 5. Limites e riscos

- O client ID Android público não pertence ao Talune. Risco de ToS,
  impersonação, rotação e bloqueio; tier é do app dono do ID.
- Nenhum valor de outro cliente de referência, desktop oficial ou outro
  terceiro foi copiado, documentado ou embutido.
- Nenhum segredo, token, fixture ou URL assinada foi adicionado.
- O core não implementa DPAPI, Keychain nativo de app, Custom Tabs nem
  `ASWebAuthenticationSession`.
- O modo legado continua experimental, sem refresh, e viola ToS (ADR 0002).
- Nenhum código GPL/AGPL foi usado.
