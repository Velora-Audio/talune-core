# ADR 0016 — Contrato único, transporte por plataforma

- Status: aceito; emendado em 2026-11-04 pelo ADR 0004 da raiz
- Data: 2026-11-01
- Contexto: `docs/specs/architecture.md`,
  `docs/specs/2026-11-01-ffi-runtime-auth.md`,
  `docs/adr/0015-login-manager-in-core.md` e
  `talune-protocol/docs/specs/transport-ipc.md`/`transport-ffi.md`

> Emenda de 2026-11-04: o ADR 0004 da raiz substitui a ponte UniFFI. O cliente
> único é Svelte 5 + Tauri 2; no mobile o core roda no processo, atrás do plugin
> nativo (`media3`, `av-audio-session`), sem `talune-ffi`. A decisão de contrato
> único e transporte por plataforma continua válida, assim como a rejeição de
> tudo-IPC e tudo-FFI. A matriz e o estado abaixo são históricos.

## Contexto

O produto tem quatro clientes sobre o mesmo núcleo: Windows, macOS, iOS e
Android (phone e TV). Windows e Linux usam um engine em processo separado,
ligado por named pipe ou Unix socket. macOS, iOS e Android não têm daemon; o
core precisa rodar dentro do app.

A pergunta recorrente é se todos deveriam usar o mesmo transporte. Unificar o
transporte parece reduzir código, mas conflita com o ciclo de vida de cada
plataforma: áudio, permissões, background e loja de apps não são iguais.

## Decisão

1. **Um contrato, uma implementação, um comportamento.** A regra de auth,
   catálogo, biblioteca, fila e playback vive no core. Nenhum cliente
   reimplementa regra de negócio.
2. **O transporte é detalhe de plataforma.** Windows e Linux usam IPC com o
   engine; macOS, iOS e Android usam FFI in-process com UniFFI.
3. **A conformidade é provada pelos mesmos fixtures.** IPC e FFI não
   compartilham tipo de wire; compartilham casos de teste do
   `talune-protocol` (ADR 0002 do protocolo).
4. **Uma spec por capacidade.** Auth, catálogo, biblioteca, fila e playback têm
   spec própria no core; o transporte não muda a semântica nem os campos.
5. **O wire não muda por causa do transporte.** `talune-protocol` descreve o
   JSON Lines do IPC; a FFI espelha os mesmos campos em DTOs gerados.

## Alternativas rejeitadas

### Tudo FFI no Windows

- o áudio morre com a UI: fechar a janela encerraria o player;
- crash da UI derruba o playback;
- WASAPI exclusive depende da janela e do ciclo de vida do processo de UI;
- o segredo do cofre ficaria no processo da UI;
- tray, mini player e reprodução em background viram um segundo processo, o
  que recria o IPC por baixo.

### Tudo IPC

- iOS não permite daemon de longa duração nem processo separado persistente;
- Android prende o playback a um `MediaSessionService`, não a um socket de
  usuário;
- macOS e iOS assinam e distribuem o core embutido no app; um daemon externo
  quebra sandbox, notarização e ciclo de vida;
- o custo de empacotar um engine por plataforma móvel não se paga.

### Um transporte novo para todos

- exigiria reescrever o engine Windows e os serviços de mídia móveis sem ganho
  de comportamento;
- criaria uma terceira ponte para manter e testar;
- não resolve o problema real, que é contrato e semântica, não framing.

## Consequências

- Matriz de transporte fixa:

  | Plataforma | Transporte | Core no processo |
  | --- | --- | --- |
  | Windows | IPC named pipe + JSON Lines | não |
  | Linux | IPC Unix socket + JSON Lines | não |
  | macOS | FFI UniFFI | sim |
  | iOS | FFI UniFFI | sim |
  | Android/TV | FFI UniFFI | sim |

- Um teste de conformidade IPC × FFI por capacidade, alimentado pelos fixtures
  do protocolo; divergência de campo quebra o teste, não a UI.
- Uma spec por capacidade no core; a ponte FFI não duplica auth, catálogo ou
  fila.
- O engine Windows pode atualizar sem trocar a UI; mobile atualiza core e app
  juntos, por regra de loja.
- `talune-ffi` é dono dos DTOs Swift/Kotlin; `talune-protocol` continua dono do
  wire.

## Estado em 2026-11-01

- **Windows:** transporte IPC ligado no engine e no cliente; a branch
  `feat/catalog-home` do engine serve `auth.*`, `auth.changed` e `catalog.*`,
  com `LoginManager` e `Catalog`. A branch ainda não foi integrada à linha
  principal do repo Windows.
- **Linux:** só contrato; não há engine nem app no workspace.
- **Apple e Android:** bloqueados até existir `talune-ffi`, bindings e o
  serviço que implementa o contrato. A spec
  `docs/specs/2026-11-01-ffi-runtime-auth.md` define a ponte; nada dela está
  implementado.

## Referências

- `docs/specs/2026-11-01-ffi-runtime-auth.md`
- `docs/specs/architecture.md`
- `talune-protocol/docs/specs/transport-ipc.md`
- `talune-protocol/docs/specs/transport-ffi.md`
- `talune-protocol/docs/adr/0002-ffi-type-ownership.md`
