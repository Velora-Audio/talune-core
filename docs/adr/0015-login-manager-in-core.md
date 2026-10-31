# ADR 0015 — Gerenciador de login no core, com fluxo como valor

- Status: aceito
- Data: 2026-10-31
- Contexto: `docs/specs/2026-10-31-auth-device-login-split.md`,
  `talune-protocol/docs/specs/2026-10-31-auth-device-flow.md`,
  [ADR 0011](0011-community-auth-policy.md)

## Contexto

O contrato v1.5 define `auth.login`, `auth.logout`, `auth.status` e o evento
`auth.changed`. Os clientes de IPC (Windows e Linux) e de FFI (macOS, iOS e
Android) precisam da mesma semântica: um login pendente por vez, idempotência,
cancelamento, ordem de eventos.

`Auth::login_device` era um bloco só: chamava o serviço, imprimia, abria o
navegador e bloqueava no polling. Isso serve ao CLI e a mais ninguém.

## Decisão

1. A lógica de login (estado, idempotência, cancelamento e polling) fica em
   `talune-api`. Cada cliente só traduz `LoginEvent` e `LoginChallenge` para o
   seu transporte.
2. O device flow se divide em `Auth::start_device_login` (devolve
   `DeviceLogin` com o `LoginChallenge`) e `DeviceLogin::complete` (polling
   cancelável). O `device_code` fica em campo privado, sem `Debug`.
3. O fluxo é o valor `LoginFlow`, `#[non_exhaustive]`, e o desafio é
   `LoginChallenge` com `user_code` opcional, para que `External` (PKCE com
   redirect) entre sem quebrar a API.
4. `LoginManager` guarda no máximo um login pendente, publica `LoginEvent` por
   `tokio::sync::broadcast` só quando o estado muda e cancela o pendente no
   `logout`.
5. `LoginError` tem cinco variantes e mapeia 1:1 para o `reason` do protocolo.
6. Cancelamento por `LoginCancel` sobre `tokio::sync::watch`, sem dependência
   nova.
7. Perda de sessão por refresh rejeitado chega ao gerenciador por um gancho
   síncrono em `Auth`, que não exige runtime na construção.
8. Nenhum caminho de `Auth` grava fora do `SecretStore` injetado.

## Alternativas

| Alternativa | Por que não |
| --- | --- |
| Lógica de login em cada engine | duplica estado e idempotência por plataforma; fixtures divergem |
| `tokio-util` `CancellationToken` | dependência nova sem ganho: `watch` cobre o uso |
| Canal `mpsc` de eventos | um consumidor só; IPC e FFI podem coexistir no mesmo processo |
| `Auth` imprime e abre navegador por callback | abrir URL é ação de plataforma; o contrato manda o cliente fazer |
| Enum fechado de fluxos | quebra clientes quando `external` chegar |

## Consequências

- O CLI chama as duas etapas e passa a ser dono da impressão e da abertura de
  navegador do device flow. `login` e `login_external` (PKCE) ainda imprimem em
  `auth.rs`; viram `LoginFlow::External` em spec própria.
- O engine Windows troca o login pré-existente por `LoginManager` e converte
  eventos. Ele deixa de regravar o token depois de `Auth::refresh`.
- Não está provado que o device flow produza sessão com playback (spec, seção
  9.2). A API não promete tier; o fluxo `External` é a rota para playback.
- `LoginEvent` é tipo do core, não do protocolo: a conformidade entre IPC e FFI
  continua provada por fixtures (ADR 0002 do protocolo).
