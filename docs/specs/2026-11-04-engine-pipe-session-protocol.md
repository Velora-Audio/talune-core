# Protocolo de sessão do engine pipe

Data: 2026-11-04. Status: aprovado para implementação do lado cliente. O lado
servidor é implementado em `talune-audio` (sidecar).

Este documento é a fonte de verdade das mensagens de sessão trocadas por
`talune-engine-pipe` (cliente) e pelo sidecar do engine (servidor). Ele estende
o wire JSON Lines do `talune-protocol` v1.12 sem criar variante nova de
mensagem: tudo usa `request`, `response` e `event`, com métodos reservados no
namespace `session.*`.

A promoção para `talune-protocol` v1.13 é documental: os mesmos métodos ganham
tipos, schema e fixtures. Um servidor v1.12 que não conhece `session.*` responde
`unsupported_method` e o cliente degrada para o modo legado descrito na seção 9.

## 1. Papéis

| Lado | Onde | Responsabilidade |
| --- | --- | --- |
| Cliente | `talune-core/crates/talune-engine-pipe` | Abrir o pipe, fazer o handshake, negociar capacidades, pedir snapshot, assinar famílias, detectar lacuna e pedir `Resync` |
| Servidor | `talune-audio` | Criar o pipe, aceitar a conexão, emitir o id de sessão, montar o snapshot, numerar eventos, anunciar encerramento |
| Fonte de verdade | Servidor | Estado de reprodução, fila, auth e ordem dos eventos |

O id de sessão é emitido exclusivamente pelo servidor. O cliente apenas o ecoa
nas mensagens seguintes.

## 2. Transporte

- Named pipe `\\.\pipe\talune-<SID do usuário>`, no Windows.
- Uma mensagem JSON por linha, terminada em `\n`; `\r\n` é aceito.
- Linha vazia é ignorada.
- Limite de 8 MiB por frame (`MAX_FRAME_BYTES` do protocolo).
- UTF-8 obrigatório.
- O servidor fala primeiro: envia `Hello` antes de qualquer outra mensagem.
- O cliente responde com `Hello` e só então envia `session.open`.

## 3. Handshake e capacidades

O `Hello` já existe no protocolo v1.12 e carrega `capabilities: [string]`. A
negociação usa esse campo; não há campo novo.

Gramática do token de capacidade:

```text
token   = familia [ ".v" versao ]
familia = 1*( ALPHA / "-" / "." )
versao  = 1*DIGIT
```

Sem sufixo `.vN`, a capacidade vale como versão 1. Duas capacidades só casam
quando família e versão são iguais. O servidor anuncia o que suporta; o cliente
anuncia o que sabe falar; a interseção é o contrato efetivo da conexão.

| Capacidade | Significado |
| --- | --- |
| `session.v1` | `session.open` e `session.close` |
| `session.snapshot.v1` | `state` completo na resposta de `session.open` e de `session.resync` |
| `session.resync.v1` | `session.resync` |
| `session.subscribe.v1` | `session.subscribe` |
| `session.shutdown.v1` | evento `session.shutdown` antes de fechar |

O cliente `talune-engine-pipe` anuncia as cinco. O servidor pode anunciar um
subconjunto; cada ausência tem degradação própria na seção 9.

Sem `session.v1`, o cliente não envia `session.open` e opera em modo legado.

## 4. Ciclo de vida

```text
servidor                         cliente
   | Hello(capacidades)             |
   |<------------- Hello(capacidades)
   |<------------- session.open
   | Response(open, snapshot) ----->|
   |<------------- session.subscribe
   | Response(subscribe) ---------->|
   | Event(seq = S+1) ------------->|
   | Event(seq = S+2) ------------->|
   | ...                            |
   | Event(session.shutdown) ------>|
   | fecha                          |
```

O snapshot da conexão vai na resposta de `session.open`. Ele é o estado
completo no instante `seq = S`. O primeiro evento incremental depois dele tem
`seq = S + 1`. O servidor não pode emitir evento incremental entre receber
`session.open` e enviar a resposta.

## 5. Mensagens

Todos os `params` de sessão são objetos JSON. Campos desconhecidos são
ignorados. Erro usa o `ProtocolError` do protocolo, com `code`, `message`,
`retryable` e `details`.

### 5.1 `session.open`

Requisição do cliente.

```json
{
  "type": "request",
  "id": 1,
  "method": "session.open",
  "params": {
    "client": {
      "name": "talune-engine-pipe",
      "version": "0.1.0",
      "pid": 1234
    },
    "protocol": { "major": 1, "minor": 12 },
    "capabilities": [
      "session.v1",
      "session.snapshot.v1",
      "session.resync.v1",
      "session.subscribe.v1",
      "session.shutdown.v1"
    ]
  }
}
```

Resposta de sucesso:

```json
{
  "type": "response",
  "id": 1,
  "result": {
    "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40",
    "seq": 42,
    "state": {
      "status": { "status": "Playing", "track_id": 123, "position_ms": 1000 },
      "queue": { "tracks": [123, 456], "index": 0 }
    },
    "capabilities": [
      "session.v1",
      "session.snapshot.v1",
      "session.resync.v1",
      "session.subscribe.v1",
      "session.shutdown.v1"
    ]
  }
}
```

Regras:

1. `session_id`: string opaca, não vazia, no máximo 128 bytes, sem caractere de
   controle. Não é credencial; não autentica o cliente.
2. `seq`: inteiro sem sinal. `0` é válido quando o servidor ainda não emitiu
   evento.
3. `state`: objeto não nulo. Forma acordada:
   `{"status": <resultado de status>, "queue": <resultado de queue.get>}`.
   O cliente não interpreta o conteúdo; entrega ao chamador.
4. `capabilities`: subconjunto aceito pelo servidor. O cliente usa a interseção
   já negociada no `Hello`; o campo é informativo.
5. O servidor mantém o snapshot e a numeração estáveis durante toda a conexão.
6. Erro esperado: `unsupported_method` ou `unsupported_capability` quando o
   servidor não tem `session.v1`; `invalid_request` para capacidades
   incompatíveis.

### 5.2 `session.subscribe`

Requisição do cliente, depois de `session.open`.

```json
{
  "type": "request",
  "id": 2,
  "method": "session.subscribe",
  "params": {
    "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40",
    "families": ["playback", "track", "position", "queue", "device", "output", "auth", "error", "catalog"]
  }
}
```

Resposta de sucesso:

```json
{
  "type": "response",
  "id": 2,
  "result": {
    "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40",
    "accepted": ["playback", "track", "position", "queue", "device", "output", "auth", "error", "catalog"],
    "dropped": []
  }
}
```

Família é o prefixo do método do evento antes do primeiro ponto. `position` não
tem ponto e é a própria família. `session.shutdown` é sempre entregue, mesmo
fora da assinatura.

| Família | Eventos |
| --- | --- |
| `playback` | `playback.state`, `playback.denied` |
| `track` | `track.started`, `track.ended` |
| `position` | `position` |
| `queue` | `queue.changed` |
| `device` | `device.changed`, `device.lost`, `device.recovered` |
| `output` | `output.fallback` |
| `auth` | `auth.changed` |
| `error` | `error` |
| `catalog` | eventos de catálogo, quando existirem |

O servidor só envia evento de família aceita e numera apenas o que escreve:
evento de família não assinada é descartado antes de `seq` avançar e não cria
lacuna. O cliente também filtra localmente, para o caso de servidor antigo que
ignora a assinatura. Como o cliente só exige continuidade do que recebe, o
filtro local consome o `seq` do evento que chegou e não interrompe a sequência.

A medição S4 (`SPIKE-S4-IPC-CARGA.md` §6), com servidor real, assinatura só
`playback` e 500 `position` intercalados, registrou 500/500 `playback`, 0 `Gap`
e 0 `Resync`. O texto anterior, que mandava numerar o evento filtrado, produzia
100 `Gap` e 100 `Resync` contra um servidor que numera tudo e escreve só o
assinado.

Erro esperado: `invalid_request` se `session_id` não conferir.

### 5.3 `session.resync`

Requisição do cliente quando detecta lacuna em `seq`.

```json
{
  "type": "request",
  "id": 3,
  "method": "session.resync",
  "params": {
    "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40",
    "last_seq": 42,
    "received_seq": 47,
    "reason": "seq_gap"
  }
}
```

Resposta de sucesso:

```json
{
  "type": "response",
  "id": 3,
  "result": {
    "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40",
    "seq": 47,
    "state": {
      "status": { "status": "Playing", "track_id": 123, "position_ms": 4000 },
      "queue": { "tracks": [123, 456], "index": 1 }
    },
    "reason": "resync"
  }
}
```

Regras:

1. O servidor para de emitir evento incremental ao receber `session.resync`,
   monta o snapshot e responde.
2. O snapshot tem `seq = N`, com `N >= received_seq`. O próximo evento
   incremental é `N + 1`.
3. O cliente descarta os eventos recebidos entre a lacuna e a resposta. Não
   tenta remendar estado parcial.
4. `last_seq` pode ser `null` quando o cliente ainda não tinha base.
5. O cliente tenta até três vezes. Depois disso, emite
   `Degraded(ResyncFailed)` e desliga a checagem de `seq` até a próxima
   conexão.

Erro esperado: `invalid_request` para `session_id` divergente; `internal` para
falha ao montar o snapshot.

### 5.4 `session.close`

Requisição do cliente para encerrar a conexão de forma limpa.

```json
{
  "type": "request",
  "id": 4,
  "method": "session.close",
  "params": {
    "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40",
    "reason": "client_stopping"
  }
}
```

Resposta de sucesso:

```json
{
  "type": "response",
  "id": 4,
  "result": { "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40" }
}
```

Depois da resposta, o servidor fecha a conexão. O cliente não reconecta por
causa de `session.close`; ele já pediu para parar.

O servidor faz flush dos eventos pendentes antes de responder `session.close`.
O cliente continua lendo e entregando esses eventos até a resposta ou até o
teto de carência de 5 s; depois disso encerra com `Stopped` sem `Lost`.

### 5.5 `session.shutdown`

Evento do servidor. Anuncia o encerramento antes de fechar o pipe.

```json
{
  "type": "event",
  "seq": 100,
  "method": "session.shutdown",
  "params": {
    "session_id": "0c9c2f5e-6d9a-4f1a-9c8e-3d2a7b6f1e40",
    "reason": "engine_stopping",
    "retryable": false
  }
}
```

Regras:

1. O evento consome `seq` como qualquer evento.
2. O servidor faz flush do evento e fecha em seguida. O cliente dá até 5 s de
   carência; depois considera o encerramento concluído.
3. `retryable: true` significa que o cliente pode reconectar depois, mas não
   antes do fechamento. O cliente atual emite o aviso e para; quem decide
   reconectar é o chamador.
4. Fechamento sem `session.shutdown` é queda: o cliente emite `Lost`,
   reconecta com backoff e refaz o snapshot.
5. `reason` é texto curto e estável (`engine_stopping`, `shutdown`, etc.).
   Não carrega segredo nem caminho de arquivo.

### 5.6 `ping`

O método `ping` do protocolo continua valendo para keepalive. O cliente envia a
cada 10 s e derruba a conexão se não houver resposta em 5 s. O servidor responde
com `{"pong": true}`.

## 6. Snapshot

O `state` é opaco para o transporte. O contrato mínimo é um objeto com:

| Campo | Conteúdo |
| --- | --- |
| `status` | resultado do método `status`, sem alteração |
| `queue` | resultado do método `queue.get`, sem alteração |

Campos extras são permitidos. O snapshot não pode conter token, JWT,
`device_code`, URL assinada ou segredo. Track id, device id e posição são
permitidos.

O cliente entrega o snapshot ao chamador em `ClientEvent::Snapshot`, com
`session_id`, `seq`, `reason` (`connect` ou `resync`) e `state`.

## 7. Sequência e lacunas

1. `seq` é global por conexão, começa em `1` no primeiro evento e cresce de 1
   em 1. O snapshot usa o último `seq` emitido; `0` significa nenhum evento.
2. Evento com `seq <= last_seq` é duplicado ou atrasado: o cliente descarta sem
   emitir.
3. Evento com `seq > last_seq + 1` é lacuna: o cliente emite `Gap`, descarta o
   evento furado e pede `session.resync`.
4. Evento sem `seq` é aceito em modo legado e não participa da checagem.
5. Evento de família não assinada não consome `seq` no servidor: ele é
   descartado antes da numeração. O cliente o descarta localmente depois de
   aceitar o `seq`, sem gerar lacuna.
6. O cliente só reemite evento depois do snapshot da conexão. Evento que chegue
   antes é guardado e reavaliado contra o `seq` do snapshot.

## 8. Encerramento

| Situação | Cliente emite | Reconecta |
| --- | --- | --- |
| `session.shutdown` e fechamento | `ShuttingDown`, depois `Stopped` | não |
| Fechamento sem aviso | `Lost`, `Offline` | sim, com backoff |
| `session.close` pedido pelo cliente | `Stopped` | não |
| Erro de IO no meio de um frame | `Lost`, `Offline` | sim |
| Hello incompatível | `Outdated` | sim, com backoff |
| Servidor sem `session.v1` | `Degraded(ServerWithoutSession)`, `Online{Legacy}` | mesma conexão, sem snapshot |

`Stopped` é terminal para aquela execução do cliente. `Offline` é transitório.

## 9. Degradação

| Ausência ou falha | Comportamento do cliente |
| --- | --- |
| Servidor sem `session.v1` | `Degraded(ServerWithoutSession)`, `Online{Legacy}`; chamador pede `status` e `queue.get` |
| `session.open` sem resposta | após o timeout, `Degraded(OpenTimeout)` e reconexão com backoff; não anuncia `Online{Legacy}` para servidor que anunciou `session.v1` |
| `session.open` com erro | `Degraded(OpenRejected(código))`, `Online{Legacy}` |
| Snapshot inválido ou sem `state` | `Degraded(SnapshotInvalid)`, `Online{Legacy}` |
| `session.subscribe` sem resposta | até três tentativas; depois, `Degraded(SubscribeTimeout)`, `session.close` best-effort e reconexão com backoff |
| `session.subscribe` com erro | `Degraded(SubscribeRejected(código))`, `session.close` best-effort e reconexão com backoff |
| Servidor sem `session.resync` | na lacuna, `Gap` e `Degraded(ResyncUnsupported)`; `seq` reinicia no recebido; chamador pede estado |
| `session.resync` falha 3 vezes | `Degraded(ResyncFailed)`; checagem de `seq` desligada até reconectar |
| Servidor sem `session.shutdown` | fechamento vira `Lost` e reconexão |

O modo legado nunca recebe snapshot automático: o chamador pede `status` e
`queue.get` como no protocolo v1.12.

## 10. Obrigações do servidor

1. Criar o pipe com DACL do usuário e primeira instância exclusiva. O contrato
   de sessão não substitui a ACL do pipe.
2. Enviar `Hello` primeiro e validar o `Hello` do cliente.
3. Emitir `session_id` único por conexão e rejeitar `session_id` divergente em
   `session.subscribe`, `session.resync` e `session.close`.
4. Montar o snapshot antes de responder `session.open` e `session.resync`;
   nenhum evento incremental pode atravessar essa janela.
5. Numerar eventos de forma contínua, sem reutilizar `seq`.
6. Fazer flush de `session.shutdown` antes de fechar.
7. Responder `unsupported_method` quando `session.*` não existir, em vez de
   fechar a conexão.
8. Não colocar segredo no snapshot nem no `reason`.

## 11. Segurança

- O id de sessão não é autenticação. A fronteira de segurança continua sendo a
  ACL do named pipe e o SID do usuário.
- O snapshot trafega só pelo pipe local do usuário; não vai para o WebView.
- `state` não carrega token, refresh token, JWT, `device_code` nem URL
  assinada.
- O cliente nunca loga `state` inteiro; o chamador decide o que mostrar.
- O servidor não aceita `session_id` de outra conexão.

## 12. Testes

O cliente cobre, em `talune-engine-pipe`:

- framing partido em dois reads, frame grande, lixo no stream e limite de 8 MiB;
- handshake, snapshot e eventos sobre um named pipe real, com servidor mínimo
  no próprio teste;
- snapshot na conexão;
- lacuna em `seq` disparando `session.resync` e snapshot novo;
- `session.shutdown` seguido de `Stopped`, distinto de queda com `Lost`;
- servidor sem `session.v1`; `session.open` sem resposta e `session.subscribe`
  sem resposta ou com erro, todos reabrindo a conexão com `session.close`
  best-effort e sem ficar surdos;
- close do cliente drenando os eventos pendentes antes de `Stopped`, inclusive
  rajada de 200 eventos em rodada repetida;
- `Subscribe` filtrando família não pedida;
- supervisão substituindo o processo filho sem deixar órfão, com `spawn`
  falho preservando o filho vivo e 10 trocas seguidas deixando só o último
  vivo;
- saída com teto de tempo para o `stop` e ordem `stop` antes de `kill`.

O servidor deve cobrir o par: snapshot na abertura, resposta de `Resync`,
filtro de `Subscribe`, flush de `session.shutdown`.

## 13. Fora de escopo

- Autenticação ou autorização de usuário.
- Catálogo, auth, fila e decode: continuam no core e no sidecar, não no
  transporte.
- UI, janela, device de áudio.
- Named pipe em macOS, iOS, Android ou Android TV; o crate compila nesses
  alvos, mas o backend de pipe é Windows.
