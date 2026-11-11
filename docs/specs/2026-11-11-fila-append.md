# Spec — Fila: enfileirar, tocar a seguir e reordenar sem perder shuffle

Data: 2026-11-11. Repo: `talune-core`. Contrato em
[`v1.24`](../../../talune-protocol/docs/specs/2026-11-11-v1-24-shuffle-por-contexto.md)
§3.5 e §3.6.

## 1. Problema

Só existe `queue.set`, que chama `QueueState::reset` e zera `seed`
(`dispatch/lib.rs:502-511`, `queue.rs:16-20`). Consequências:

- Rearranjar ou remover item no painel da fila desliga o shuffle em silêncio.
- Não existe "tocar a seguir" nem "adicionar à fila": a única forma de mudar a
  fila é substituí-la.
- `Player::append` já existe e está órfão (`talune-player/src/player.rs:287-289`).

## 2. `queue.append`

Contrato: `{ tracks: [i64], after?: i64 } → QueueSnapshot`.

Regras:

1. `tracks` vazio ⇒ `invalid_request`.
2. Deduplicar por id contra a fila atual e dentro do próprio bloco.
3. Sem shuffle: inserir no fim ou imediatamente depois de `after` na `order`;
   `original` recebe o mesmo bloco na mesma posição relativa.
4. Com shuffle: gerar seed nova (`rand::random` ou `shuffle_seed` quando o
   contrato tiver), embaralhar **só** o bloco novo e inserir no ponto `after`
   da `order`. A ordem já existente não muda.
5. `after` é resolvido nas duas listas (`original` e `order`); se o id não
   existe, `invalid_request`.
6. Índice atual é recalculado por identidade da faixa; a reprodução não para e
   não reinicia.
7. `seed` e `scope` são preservados quando o shuffle está ativo; sem shuffle,
   `seed` continua `None`.
8. Emitir `queue.changed` com o novo comprimento e índice; devolver snapshot
   completo.

## 3. `queue.set` sem zerar shuffle

Hoje `queue.set` sempre reseta. Passa a decidir pelo conjunto:

| Situação | Efeito |
| --- | --- |
| Shuffle inativo | comportamento atual: `reset`, `seed = None` |
| Shuffle ativo e novo conjunto é subconjunto do original | mantém `seed` e `scope`; remove do `original` e da `order` o que sumiu; reordena a `order` conforme `tracks` |
| Shuffle ativo e entra id novo | `reset`: seed e escopo zerados (fila nova) |

Detalhes do caso de subconjunto:

- `original` perde os ids ausentes, mantendo a ordem relativa anterior.
- `order` passa a ser exatamente `tracks`, que precisa ser permutação do
  subconjunto; se não for, `invalid_request`.
- O índice novo é a posição da faixa atual em `order`; se a faixa atual saiu,
  índice 0 e o player segue a regra normal de `following_with`.
- Reordenar e remover pela UI deixam de desligar o shuffle.

## 4. Player

- Ligar o `queue.append` do despacho ao `Player::append` existente; o player
  recebe a lista final e o índice, sem recalcular ordem.
- Nenhuma lógica de ordem no player; ele só toca o que o despacho entregou.
- `previous` e `next` não mudam.

## 5. Erros

| Situação | Código |
| --- | --- |
| `tracks` vazio | `invalid_request` |
| `after` inexistente | `invalid_request` |
| `queue.set` com permutação inválida no caso de subconjunto | `invalid_request` |
| Fila vazia | `invalid_request` para `append` com `after` |

## 6. Persistência

`queue_state` grava a fila depois de `append` e de `set` preservado, com
`original`, `order`, `seed`, `scope` e `source`. Reiniciar mantém a ordem
embaralhada e o desfazer.

## 7. Testes

- `append` sem shuffle insere no fim e depois de `after`.
- `append` com shuffle não muda a ordem anterior e só embaralha o bloco novo.
- `append` deduplica id já presente.
- `append` com `after` inexistente ⇒ `invalid_request`.
- Faixa atual continua a mesma depois de `append`.
- `set` que só reordena mantém `seed` e `scope`.
- `set` que remove uma faixa mantém shuffle e recalcula o índice.
- `set` que adiciona faixa nova zera seed e escopo.
- `queue.get` após reinício devolve a mesma ordem.
- `queue.changed` emitido uma vez por mutação.

## 8. Fora desta fatia

- Arrastar e soltar no painel (`reordenarFila` já existe e passa a não zerar
  shuffle).
- Fila remota ou colaborativa.
- "Tocar a seguir" com prioridade separada do shuffle (o bloco inserido entra
  na ordem efetiva).
