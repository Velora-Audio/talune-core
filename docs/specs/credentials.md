# Credenciais de app

Última atualização: 2026-10-31. Código alvo:
`crates/talune-api/src/credential.rs`, `auth.rs`, `store.rs` e `secret.rs`.
Decisão em [ADR 0008](../adr/0008-credential-candidates.md) e
[ADR 0011](../adr/0011-community-auth-policy.md).

## 1. Objetivo

Escolher, usar e trocar a credencial OAuth do app sem espalhar constantes,
sem vazar segredo em log e sem depender de release para corrigir revogação.

## 2. Modelo

```rust
pub struct Credential {
    pub id: &'static str,              // rótulo interno, não é o client_id
    pub client_id: &'static str,
    pub client_secret: Option<&'static str>,
    pub flow: Flow,
    pub redirect: Redirect,
    pub ceiling: Quality,              // hipótese até a primeira medição
}

pub enum Flow { Pkce, Device, Session }

pub enum Redirect {
    Loopback,
    Scheme(&'static str),
    External,
}
```

O `id` é o que aparece em log e telemetria. `client_id` e `client_secret` nunca
aparecem.

### 2.1 Client ID e tier

`client_id` é identificador OAuth, não token. O default do core é o client ID
Android público já adotado pelo projeto, com override por `TIDAL_CLIENT_ID`.
Nenhum valor de outro cliente de referência, desktop oficial ou outro app de
terceiro é usado ou documentado. O tier é concedido ao client, não à conta:
client de terceiro pode receber preview; o client mobile oficial entrega FULL. O risco de ToS,
impersonação e rotação está no [ADR 0011](../adr/0011-community-auth-policy.md).

## 3. Resolução

Ordem, do maior para o menor peso:

1. Configuração remota (`credential_override`), por fluxo.
2. Variável de ambiente (`TIDAL_CLIENT_ID`, `TIDAL_CLIENT_SECRET`).
3. Candidato embarcado, na ordem da lista.

Regras:

- Override remoto inválido é ignorado com aviso; nunca bloqueia o app.
- A resolução é feita uma vez por sessão e memorizada.
- Trocar de candidato derruba a sessão atual: token pertence ao client que o
  emitiu.

## 4. Fluxos por plataforma

| Plataforma | Redirect | Callback |
| --- | --- | --- |
| Windows | `Loopback` | listener local, automático |
| macOS | `Loopback` | listener local, automático |
| Android | `Scheme` | intent filter |
| iOS | `Scheme` | `ASWebAuthenticationSession` |
| iOS com credencial de terceiro | `External` | usuário cola a URL de retorno |

`External` existe porque `redirect_uri` pertence ao client_id. Credencial de
terceiro aponta para página da TIDAL e o app não recebe callback.

## 5. Seleção e fallback

```
tentar candidato[i]
  sucesso                      -> memoriza, mede teto, segue
  401 invalid_client           -> próximo candidato
  4005 credencial sem acesso   -> próximo candidato
  4033 assinatura insuficiente -> NÃO é falha de credencial; reporta ao usuário
  erro de rede                 -> retry com backoff, não troca candidato
```

`4033` e `4010` são estados de conta, não de app. Trocar de credencial nesses
casos só esconde o problema e gera mais erro.

## 6. Medição de teto

O teto efetivo é o maior `audioQuality` que a conta entrega com aquele
candidato. Medir uma vez por conta e por candidato:

| Candidato | Fluxo | Pedido | Devolvido | Teto |
| --- | --- | --- | --- | --- |
| `<a preencher na primeira execução>` | | `HI_RES_LOSSLESS` | | |

Regras:

- A medição usa uma faixa lossless conhecida e grava apenas o resultado.
- Rebaixamento silencioso (pedido hi-res, devolvido `HIGH`) atualiza o teto e
  desliga novos pedidos acima dele para aquela sessão.
- O teto medido manda na UI. O teto declarado é só ponto de partida.

## 7. Rotação

Procedimento quando um candidato para de funcionar:

1. Confirmar o sintoma em log: índice do candidato e código de erro.
2. Publicar override remoto com o próximo candidato.
3. Se não houver candidato, publicar release com lista atualizada.
4. Registrar data, sintoma e candidato no changelog do repo.

Nunca: mudar `client_id` em código sem atualizar a lista, testar troca em
produção sem override, ou logar o identificador para "diagnosticar".

## 8. Segurança

- `client_secret`, quando existir, vive apenas em build local e em
  configuração remota autenticada. Nunca em repositório, fixture ou doc.
- `Auth::new(config, store)` recebe o `SecretStore` da plataforma; o core não
  escolhe cofre para app distribuído. `default_store()` é só CLI/dev.
- Access token só em memória. O cofre guarda refresh + metadados e omite o
  access quando há refresh; token sem refresh mantém o access por exceção
  legada documentada.
- Backends hoje: Keychain no macOS (CLI/dev) e `FileStore` (`0600`) fora dele,
  só para CLI/dev. DPAPI no Windows pertence a `talune-audio/windows/secret`;
  Keychain nativo Apple e EncryptedSharedPreferences Android são injetados pelo
  cliente. O core expõe
  `store::{load,save,clear}_tokens_with` e, para o engine migrar o cofre do
  CLI, `secret::file_store()`, marcado `doc(hidden)`: API de ponte/dev sem
  ACL no Windows, não para app distribuído.
- Nenhum log recebe token, URL assinada, `client_id` ou secret.
- Credencial de terceiro não é padrão em release e não é documentada com
  valor. A exceção é o client ID Android público já adotado, registrado no
  ADR 0011 sem valor literal.

## 9. Contrato futuro (`talune-protocol`)

Tipos que o adapter precisa receber, sem conhecer credencial:

```rust
pub struct AuthState {
    pub logged_in: bool,
    pub tier: Option<Quality>,
    pub expires_at: Option<u64>,
}

pub struct PlaybackDenial {
    pub reason: DenialReason,   // Preview | TierTooLow | NotEntitled | GeoBlocked | DrmUnavailable
    pub detail: Option<String>,
}
```

Nenhum tipo do contrato carrega `client_id`, secret ou URL assinada.

## 10. Testes

- Resolução: remoto vence env, env vence embarcado.
- Override inválido é ignorado.
- `401` e `4005` trocam candidato; `4033` não troca.
- `4033` chega ao usuário como `TierTooLow`.
- Log de seleção contém índice e teto, e não contém identificador.
- Medição de teto grava o devolvido, não o pedido.

## 11. Ciclo de vida do token

| Credencial | Access token | Refresh | Re-login |
| --- | --- | --- | --- |
| PKCE mobile (padrão) | 4 h (`expires_in` 14400), só memória | sim, rotativo no cofre | só se revogado |
| PKCE de app próprio | prévia, só memória | sim | — |
| PKCE de usuário (client de terceiro) | 4 h, só memória | sim | só se revogado |
| Sessão do desktop (`sync-token`) | ~4 h | **não existe** | a cada ~4 h |
| `client_credentials` | 1 h, não persistido | não | irrelevante: não toca playback |

Não existe chave de 15 minutos. O menor TTL observado é o de
`client_credentials`, que não serve para áudio. O caminho de playback usa token
de usuário com refresh; enquanto o refresh valer, o app renova sozinho e nunca
pede senha de novo. O refresh é single-flight e o access não é gravado no cofre
quando há refresh.

Comparação com os clientes de referência:

| Prática | Concorrentes | Talune |
| --- | --- | --- |
| client_id | embutido no binário | default Android público, override por env |
| client_secret | embutido (quando há) | opcional, nunca em commit |
| refresh | sim | sim, single-flight |
| rotação | release novo | env/config, sem recompilar |
| access em disco | comum | não no caminho refreshable |

## 12. Verificação

```bash
cargo run -p talune-cli -- status     # logged_in, país, validade
cargo run -p talune-cli -- login      # PKCE
cargo run -p talune-cli -- logout     # revoga e apaga o token
```
