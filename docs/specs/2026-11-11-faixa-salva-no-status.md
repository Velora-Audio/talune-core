# Faixa atual informa se está salva

Data: 2026-11-11. Repo: `talune-core`. Contrato: wire 1.23 (crate
`talune-protocol` 0.21.0, spec `talune-protocol/docs/specs/2026-11-11-v1-23.md`).

Skills: `rust`, `rust-best-practices`, `rust-testing`,
`test-driven-development`.

## 1. Decisão

O despacho (`talune-engine-dispatch`) preenche `saved` em `track.started` e no
`status` a partir do espelho local (SQLite), o mesmo `SavedState` que alimenta
`CatalogItem.saved`. A UI não infere (R1/R2); o player (`talune-player`) não
conhece biblioteca e continua emitindo sem o campo.

Caminho descartado: método dedicado (`library.isSaved`). Exigiria uma chamada
por troca de faixa, com corrida entre o evento e a leitura, e abriria
superfície de wire para um dado que já viaja junto do fato que ele qualifica.

## 2. Regras

- `status` com faixa: `saved` é `Some` quando o espelho tem marca da faixa
  (`track:{id}`), `None` quando não há biblioteca, faixa ou marca. Ausente
  serializa fora (comportamento atual preservado).
- `Dispatcher::wire_event` enriquece `PlayerEvent::TrackStarted` com o mesmo
  lookup antes de virar evento do wire. Os demais eventos passam direto por
  `PlayerEvent::to_event`.
- O composition root (cliente) chama `wire_event` em vez de `to_event` nas
  duas pontes (pipe no Windows, in-process no macOS); não mapeia método nem
  consulta SQLite fora do core.
- Erro ao abrir o banco ou ler o estado vira `None`, nunca falha de
  `track.started`/`status`.

## 3. Testes

Banco temporário, sem rede:

- `status_marks_the_current_track_saved_from_the_library_mirror`: faixa
  marcada → `status["saved"] == true`.
- `status_omits_saved_without_a_library_or_without_a_mark`: sem biblioteca ou
  sem marca → campo ausente.
- `wire_event_marks_track_started_saved_from_the_library_mirror`: evento com
  faixa marcada → `saved: true`; sem biblioteca → ausente.
