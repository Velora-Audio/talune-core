# Recentes por origem (recents-by-origin)

Data: 2026-11-09. Branch: `docs/specs-fase-10`. Repo: `talune-core`.
Contrato atual: wire 1.18. Base: `docs/specs/library.md`. Skill:
`spec-driven-development`.

## 1. Problema

Estilo Spotify: "Recentes" agrupado por dia; cada linha = origem
(álbum/playlist/artista/mix) com "N músicas ouvidas", tipo e dono. Hoje
`play_history` guarda `(track_id, played_at, completed, source)` com
`record_play` (`crates/talune-library/src/lib.rs:47-75,595-610`), mas não há
leitor, `record_play` não tem chamador no core (o root registra), e
`track.started` não carrega origem (`talune-protocol/src/lib.rs:1476-1509`
sem campo de origem; origem vive no snapshot `status` e na fila).

## 2. Endpoints TIDAL (v1/v2) com evidência

Nenhum endpoint novo. Recentes é derivado local (R1/R6: regra que vale para
os cinco alvos mora no core). Evidência de apoio:

- `QueueSource { kind, title, item_type?, item_id? }` já viaja em
  `play`/`queue.set` e no snapshot (`talune-protocol/src/lib.rs:1401-1409`);
  kinds conhecidos: `library|search|album|artist|playlist|section`.
- `play_history.source TEXT` já existe no schema v3, mas sem leitor nem
  escritor plugado.
- TIDAL conta play após ~30 s ou 50% para reporting
  (`labs/refs/CIoudGuy__tidalfast/docs/_reference/tidal-api.md:609-610`);
  este método é histórico local, não reporting: sem rede, sem JWT, sem
  `ec.tidal.com`.

## 3. Mudança de contrato proposta (MINOR, wire 1.19, sem bump nesta spec)

Novo método `library.recents { day_limit?, entry_limit? }` (limites 1–100,
padrão 7 dias / 50 entradas) com resultado:

```json
{ "days": [{ "date": "2026-11-09",
  "entries": [{ "kind": "album", "title": "…", "item_type": "album",
  "item_id": "123", "owner": null, "plays": 8, "tracks": [1, 2],
  "last_played_at": 1760000000000 }] }] }
```

- `kind` string extensível: valores conhecidos = `queue_source_kinds` +
  `mix`, `radio`, `video`; desconhecido preservado.
- `owner`: dono da origem (criador da playlist) quando conhecido; `null`
  nos demais. Sem lookup de perfil nesta fatia (ver §7).
- `plays` = execuções com ≥30 s ou `completed`; `tracks` = ids distintos
  ("N músicas ouvidas" = `tracks.length`).

## 4. Regra no core

- Agrupamento por dia local do dispositivo, decrescente; dentro do dia, por
  `last_played_at` decrescente (R1: ordenação no core, nunca no cliente).
- Chave de origem = `(kind, item_id)` quando há `item_id`; senão
  `(kind, title)`. `QueueSource` ausente → `kind: "unknown"`, título vazio,
  nunca descartado.
- Elegibilidade de play: `completed == true` OU duração ouvida ≥30 s (o
  `track.ended { seconds, completed }` decide; `track.started` sem `ended`
  conta se a próxima faixa começou >30 s depois — mesma tolerância do
  reporting, aplicada localmente).
- Persistência: migração v4 aditiva em `play_history`
  (`origin_kind`, `origin_title`, `origin_item_type`, `origin_item_id`,
  `track_title`, `image_id`, `owner`, tudo NULL); linhas antigas continuam
  válidas (campos NULL = origem desconhecida). `record_play` ganha origem e
  snapshot da faixa; o root a chama em `track.started` com a `QueueSource`
  vigente.
- Poda mantém 5000 linhas (`lib.rs:602-604`); `library.reset` apaga junto.

## 5. Fixtures e testes

- Fixture `recents`: histórico sintético de 3 dias, 2 origens, plays
  curtos (<30 s, excluídos) e completos.
- Testes: agrupamento por dia, chave composta, `unknown` sem origem, corte
  de 30 s, limites 1–100, migração v3→v4 preservando linhas, reset limpa.
- Teste de dispatch com `FileLibrary` e histórico semeado.

## 6. Riscos/ToS

- Nenhuma chamada de rede; nenhum dado sai do dispositivo. Fuso local:
  virada de dia usa o fuso do SO; documentado, sem promessa de
  sincronização entre dispositivos (verdade mora no core local, R3, por
  dispositivo).
- Não confundir com play reporting do TIDAL: este método nunca envia evento;
  reporting segue decisão futura separada.

## 7. WIP

- `owner` de playlist via `GET v2 profiles/{id}` (mesmo padrão da
  referência, `docs/_reference/tidal-api.md:361`, com cache de 7 dias):
  WIP até medir custo/latência; nesta fatia `owner` vem do snapshot
  (`subtitle`) quando houver.
- Origens `mix`/`radio`/`video` no `QueueSource` (kinds novos precisam de
  decisão de quem preenche `item_id` do mix/rádio).
- Semente de ordenação estável entre reinícios (pendência análoga à do
  shuffle por escopo).
