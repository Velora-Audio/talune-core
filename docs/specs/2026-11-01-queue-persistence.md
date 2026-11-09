# Persistência da fila entre reinícios

Data: 2026-11-01. Branch: `feat/library-query`. Repositório: `talune-core`.

> **Status: fases 1 e 2 implementadas no core em 2026-11-09.** Payload `v: 1`
> com posição, repeat, origem e original; `Dispatcher` persiste e
> `Player::restore` sobe pausado. A UI ainda depende de pedir `status` no boot.
> Detalhes em [histórico de faixas](2026-11-09-historico-faixas.md).

## 1. Problema e impacto

A tabela `queue_state` existe no SQLite, com save/load e teste de ida e
volta, mas o engine reinicia sem fila: não salva em nenhum evento nem
restaura no boot. Quem fecha o app com 40 faixas enfileiradas, mistura e
repetição ligados volta para fila vazia. O `resume` do CLI existe, mas sem
posição em segundos. Impacto: restart perde contexto de escuta; shuffle
pós-restart não tem ordem original para desfazer; posição da faixa se
perde mesmo com o banco intacto.

## 2. Evidência

Core, código e specs:

- `crates/talune-library/src/lib.rs:55-59`: tabela `queue_state`
  (`id = 1`, `payload`, `updated_at`).
- `crates/talune-library/src/lib.rs:189-201`: `QueueState { tracks,
  index, seed, shuffle, scope, quality }`, sem versão, posição, repetição,
  ordem original ou origem.
- `crates/talune-library/src/lib.rs:603-630`: `save_queue`, `load_queue`,
  `clear_queue` (JSON direto, sem validação de forma).
- `crates/talune-library/src/lib.rs:1005-1023`: teste `queue_round_trip`.
- `docs/specs/library.md:146` e `:180-186`: fila persistida com `resume`;
  falta restaurar posição em segundos; retorno à ordem original pendente.
- `docs/specs/smart-shuffle.md:38`: sair do shuffle volta à ordem
  original, pendente de UI.
- `docs/route.md:41`: `resume` listado como feito (CLI + library).
- Engine (`talune-windows`, lê sem mudar): `engine/src/queue.rs:8-60`
  guarda `original`/`order`/`seed` só em memória; `engine/src/main.rs:443`
  `reset` a cada `play`; `:488-505` `queue.get`/`queue.set`; `:507-531`
  shuffle/unshuffle sem tocar no disco.
- App: `app/src/queue.rs:29-37` (`tracks`, `index`, `dirty`, `shuffled`,
  `seed`, `repeat` local, sem persistência); `:87-111` aplica snapshot;
  `:154-177` próximo/anterior com repetição.
- Protocolo (`talune-protocol/src/lib.rs:277-280`): `queue.get`,
  `queue.set`, `queue.shuffle`, `queue.unshuffle` existem;
  `fixtures/responses/queue.get.json:1-12` devolve só `tracks` + `index`,
  sem seed, repetição, posição ou origem.

Forma observada em clientes de referência externos:

- Um deles persiste o estado da sessão com faixa, contexto, posição em ms,
  fila manual, linhas exibidas, histórico, shuffle, repeat, ordem embaralhada
  e próximas faixas; carrega no boot e restaura a fila só com a faixa lembrada.
- Outro grava o histórico em JSON atômico a cada mudança e relê no boot;
  arquivo ausente ou ilegível vira log vazio, nunca impede o boot.
- Falha ao salvar loga, sem derrubar o daemon.

## 3. Opções e decisão recomendada

| Opção | Ideia | Custo |
| --- | --- | --- |
| A. Engine salva/restaura no SQLite | Snapshot em eventos + boot pausado | Fila sobrevive; precisa throttle e payload versionado |
| B. App guarda e reenvia `queue.set` | Estado no cliente | Cada cliente reinventa; web/mobile divergem |
| C. Método `resume` dedicado | Novo verbo no protocolo | Superfície nova para o que `get`/`set` já cobrem |
| D. Nada além do histórico | Só `play_history` | Restart sempre vazio |

Decisão recomendada: **A, sem autoplay**. O engine salva snapshot
debounced (mudança de fila, troca de faixa, shuffle/unshuffle, repeat e
no desligar) em `queue_state`, por usuário (`library-{uid}`; guest não
persiste). No boot, restaura fila, índice, seed, ordem original, repeat e
posição — **pausado**. Tocar continua sendo gesto do usuário. Sem método
novo: `queue.get` passa a expor o snapshot salvo; FFI futura usa o mesmo.

## 4. Contrato, schema e medidas propostos

Estender o `QueueState` do core (JSON em `queue_state.payload`):

```json
{
  "v": 1,
  "tracks": [123, 456],
  "index": 3,
  "position_ms": 41200,
  "seed": 7,
  "shuffled": true,
  "original": [456, 123],
  "repeat": "Off",
  "scope": "playlist:abc",
  "quality": "LOSSLESS",
  "origin": "playlist",
  "saved_at_ms": 1761980000000
}
```

Regras:

- `v` obrigatório; forma desconhecida ou futura → descarta e limpa a
  linha, sem falhar o boot (regra adotada: dado ruim vira vazio).
- `index` fora do intervalo → prende no último válido; fila vazia →
  `index` 0. `position_ms` negativo ou além da duração → 0.
- `repeat` em `Off|All|One`; valor estranho vira `Off`. A persistência em disco continua fora desta fatia.
- `original` só quando `shuffled`; `seed`/`shuffled` seguem a semântica
  atual do `queue.shuffle`.
- `scope`/`origin`/`quality` informativos (de onde veio, não ordem de
  comando). Nome de device continua fora (decisão vigente).
- `saved_at_ms` para diagnóstico e para o app mostrar "fila de ontem".
- Escrita: throttle de 5 s + sempre em `track.ended`, `queue.set`,
  shuffle/unshuffle e shutdown. Leitura: uma vez no boot do daemon.
- Migração: payload antigo (sem `v`, forma atual `:189-201`) é lido como
  `v:0` e reescrito em `v:1` no primeiro save; `user_version` do banco não
  precisa subir (só JSON), mas `library.md` registra o formato.
- Protocolo: `queue.get` inclui `seed`, `shuffled`, `repeat`,
  `position_ms`, `version` e `saved_at` quando houver; fixtures
  `queue.get.json` atualizadas. `queue.set` aceita o mesmo corpo e
  continua idempotente. Sem `autoplay` no restore.

## 5. UI e comportamento esperado

- Boot com fila salva: app mostra fila, índice e posição restaurados,
  player **pausado** no ponto. Nada toca sozinho; essa é a regra dura.
- Play retoma do índice/posição; `previous`/`next` seguem repetição.
- `unshuffle` pós-restart usa `original` salva (fecha a pendência do
  smart-shuffle §3).
- Fila de outro usuário nunca aparece (banco por `uid`); guest abre
  sempre vazio.
- Corrupção: fila some em silêncio, log interno, sem erro na cara do
  usuário.

## 6. Testes e critérios de aceite

- Round-trip `v:1` com todos os campos; leitura de payload `v:0` legado.
- Índice além do fim prende; `position_ms` inválida zera; `repeat`
  estranho vira `off`; JSON quebrado limpa sem erro.
- Throttle: 20 saves em 1 s viram poucas escritas; shutdown sempre salva.
- Boot: engine sobe pausado com fila, sem chamar `play`; teste de
  dispatch garante nenhum evento de playback no restore.
- Isolamento: `library-{uid}` distinto por usuário; guest não escreve.
- Protocolo: fixtures de `queue.get` com e sem snapshot; contrato
  `talune-protocol` verde.
- Critério manual: enfileirar 40 faixas, embaralhar, fechar o daemon,
  reabrir — fila, ordem, seed e posição intactas, pausado.

## 7. Rollout, fases e riscos

- Fase 1 (core): payload `v:1`, validação e migração de `v:0`, testes.
  Sem ligar no engine.
- Fase 2 (engine): save debounced + restore pausado no boot; log sem
  vazar faixa ou usuário.
- Fase 3 (app/FFI): indicador de fila restaurada; FFI consome `queue.get`
  existente.
- Riscos: escrita excessiva (throttle + salvar só o que mudou);
  posição aproximada (snapshot do player, sem precisão de frame);
  faixa removida do catálogo (mantém id; pulo segue regra de `track.ended`);
  privacidade (por `uid`, guest fora).

## 8. Decisões em aberto

1. Posição exata ou aproximada? Recomendação: aproximada do snapshot,
   sem buscar sample. Suficiente para retomar; exatidão custa seek extra.
2. Persistir `repeat`? Recomendação: sim (`off|all|one`); barato e
   esperado pelo usuário.
3. Guardar `original` sempre ou só com shuffle? Recomendação: só com
   shuffle; fila simples não precisa de cópia.
4. Autoplay opt-in no restore? Recomendação: não nesta fatia. Se o
   produto pedir, vira opt-in explícito com nova spec.
5. Depende de protocolo/FFI? `queue.get`/`queue.set` já bastam; FFI só
   consome. Nenhum método novo proposto.
