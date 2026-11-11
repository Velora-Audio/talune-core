# Histórico de faixas e restauração da fila no boot

Data: 2026-11-09. Branch: `feat/historico-faixas`. Repo: `talune-core`.
Contrato: wire 1.19, sem mudança. Skills: `spec-driven-development`, `rust`,
`rust-testing`, `test-driven-development`.

## 0. O que já existia

As referências de linha abaixo descrevem o estado anterior a esta mudança.

- **Fila persistida, mas sem chamador.** A tabela `queue_state` existe
  (`crates/talune-library/src/lib.rs:56-60`), com `QueueState`
  (`:295-307`), `save_queue`/`load_queue`/`clear_queue` (`:889-916`) e teste de
  ida e volta (`:1472-1491`). No caminho de produção, porém, ninguém salvava nem
  restaurava: `Dispatcher::with_library` só lia a qualidade preferida
  (`crates/talune-engine-dispatch/src/lib.rs:132-144`). Só o CLI usava
  `save_queue`/`load_queue` (`crates/talune-cli/src/main.rs:539,867`).
- **`recent_origins` agrega por origem.** Schema v6
  (`crates/talune-library/src/lib.rs:84-95,103,108`), upsert e poda em 100
  (`:758-791`), leitor `recents` (`:793-832`) e remoção (`:834-841`). O
  despacho grava por `Dispatcher::observe_player_event` (`:228-238`) e
  `PlayTracker` (`crates/talune-engine-dispatch/src/library.rs:169-288`).
- **`play_history` guarda execução, não a faixa.** Colunas atuais:
  `(track_id, played_at, completed, source)`
  (`crates/talune-library/src/lib.rs:48-54`); `record_play_with` insere só isso
  (`:723-756`). Não há título, artista, álbum, capa, segundos nem duração; não
  serve para listar FAIXAS tocadas.
- **Boot não restaurava nada.** `status` devolve `player.snapshot()`
  (`crates/talune-engine-dispatch/src/lib.rs:252,609-611`) e `queue.get` devolve
  a fila do player mais a seed (`:648-653`). Sem restore, o boot nascia
  `Stopped`, `track_id: null`, fila vazia. Era por isso que o player não
  mostrava a última faixa.
- **O wire 1.19 já permite (b) sem mudança.** `status` tem `track_id`, `index`,
  `position_ms`, `duration_ms`, `repeat` e `source`
  (`talune-protocol/src/lib.rs:2032-2081`); `queue.get` tem `tracks`, `index`,
  `seed`, `shuffled` e `source` (`:1879-1890`); `track.started` traz `title`,
  `artist`, `album`, `image_id` e `duration_ms` (`:1791-1823`). Nada disso muda.
- **(a) não cabe no wire 1.19.** `library.recents`
  (`talune-protocol/src/lib.rs:349`) devolve só origens agregadas
  (`RecentsEntry`). Não existe método nem campo de faixas recentes.

## 1. Objetivo

(a) Memorizar as FAIXAS tocadas no histórico de recentes, além do agregado por
origem, sem expor contrato novo nesta rodada.

(b) No boot, o player mostra a última faixa tocada (título, capa e posição),
pausado, vindo do banco, sem iniciar áudio; `status` reporta a faixa e a origem.

## 2. Desenho

### 2.1 Faixas no histórico (sem wire)

Migração aditiva v6 → v7 em `play_history`:

| Coluna | Uso |
| --- | --- |
| `seconds` | segundos ouvidos; alimenta a leitura futura |
| `title`, `artist`, `album` | metadados do `track.started` |
| `image_id` | identificador de capa do snapshot, nunca URL |
| `duration_ms` | duração informada pelo engine |
| `origin_title`, `origin_item_type`, `origin_item_id` | contexto da origem |

- `Library::record_play_with_metadata` grava o bruto com esses campos;
  `record_play_with` continua com a assinatura antiga e delega sem metadados.
- `PlayTracker` passa os campos de `track.started` ao registrar.
- Poda de 5000 linhas e `library.reset` continuam valendo para as faixas.
- Linhas antigas permanecem válidas com os campos novos nulos/zero.
- `Library::played_tracks` já lê o bruto por `played_at` decrescente, para a
  wire 1.20 apenas ligar o método; nada é exposto pela wire.

### 2.2 Fila persistida v1

`talune_library::QueueState` ganha `v`, `position_ms`, `duration_ms`,
`repeat`, `source` e `original`, com `#[serde(default)]` para ler o payload
legado como `v: 0`.

- `save_queue` grava `v: 1`.
- `load_queue` descarta e limpa a linha quando o JSON é inválido ou `v` é
  desconhecido/futuro; o boot não falha.
- Índice fora do intervalo é preso ao último válido; fila vazia zera índice e
  posição; `position_ms` negativo vira zerado e posição além da duração vira
  zero; `repeat` desconhecido vira `Off` na restauração.
- `original` só é gravado e restaurado com `shuffle` ligado.

### 2.3 Persistência e restore pausado no core

- `Dispatcher` grava a fila em `queue_state` depois de `play`, `queue.set`,
  shuffle/unshuffle, next/previous, seek, pause/resume/stop e repeat.set.
- Eventos do player também persistem: `TrackStarted`, `TrackEnded`,
  `QueueChanged` e `State` forçam; `Position` respeita throttle de 5 s.
- `Dispatcher::with_library` lê `load_queue` no boot e chama o novo
  `Player::restore`, que escreve fila, índice, origem, repeat, posição e duração
  no snapshot, marca `Paused` e não abre saída de áudio.
- `resume` num estado restaurado começa a faixa na posição lembrada; `seek`
  antes do play ajusta a posição lembrada.
- `queue.get` devolve a fila restaurada com `source`/`seed`; `status` devolve
  `track_id`, `index`, `position_ms`, `duration_ms`, `repeat` e `source`.

### 2.4 Pedido de wire 1.20 (para o dono)

Método `library.recentTracks { limit? }` (1–100, padrão 50), leitura do bruto
elegível (`completed` ou `seconds >= 30`), agrupado por `track_id` com a última
execução, resultado:

```json
{ "tracks": [{ "track_id": 123, "title": "…", "artist": "…", "album": "…",
  "image_id": "…", "duration_ms": 200000, "played_at": 1760000000000,
  "completed": true, "source": { "kind": "album", "title": "…",
  "item_type": "album", "item_id": "10" } }] }
```

Até lá, o core só armazena; o cliente não tem como ler as faixas. Nenhuma
mudança foi feita em `talune-protocol`.

Substituído na wire 1.20 por `library.history`, uma linha por execução, na
spec [2026-11-09-historico-e-adicoes-por-album.md](2026-11-09-historico-e-adicoes-por-album.md).

## 3. Testes

- Migração v6 → v7 preserva `play_history`, cria as colunas e mantém
  `recent_origins`; migração v4/v5 continua chegando à versão atual.
- `record_play_with_metadata` grava título, artista, álbum, capa, duração,
  segundos e origem; a poda e o reset continuam valendo.
- Fila v1: ida e volta com posição, repeat, origem e original; payload legado
  sem `v`; JSON quebrado limpa sem erro; versão futura limpa; índice fora do fim
  prende; posição negativa zera; repeat desconhecido vira `Off`.
- Player: `restore` marca pausado, reporta faixa e posição e não abre saída;
  `resume` retoma na posição lembrada; `seek` antes do play ajusta a posição.
- Despacho: `queue.set` sobrevive a um novo `Dispatcher`; boot com fila salva
  responde `status` pausado com `track_id`, `index`, posição, duração, repeat e
  `source`, e `queue.get` com a mesma fila.
- Nenhum áudio toca no restore: a fábrica de saída não é chamada.

## 4. Aceite

- Fechar e reabrir o core restaura a última fila e a faixa atual, pausada, com
  posição, sem autoplay.
- `status` no boot traz a faixa e a origem (`source.item_type`).
- A UI consegue desenhar capa/título com o que o contrato já entrega: o
  cliente pede `status` (e `queue.get`) no boot e, com o `track_id`, pede
  `track` para título/artista/capa. Não deve chamar `resume`.
- As faixas tocadas ficam gravadas no banco, mas só serão legíveis quando a
  wire 1.20 expuser `library.recentTracks`.
- Gate verde: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D
  warnings` e `cargo test --workspace`.
