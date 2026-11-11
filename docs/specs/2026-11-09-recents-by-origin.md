# Recentes por origem (recents-by-origin)

Data: 2026-11-09, rev. sidebar em 2026-11-09, rev. toque no início em
2026-11-10. Branch: `docs/recentes-sidebar`.
Repo: `talune-core`. Contrato: wire 1.19 (`library.recents`, aprovado).
Base: `docs/specs/library.md`. Skill: `spec-driven-development`.

## 1. Problema

Estilo Spotify: "Recentes" agrupado por dia; cada linha = origem
(álbum/playlist/artista/mix) com "N músicas ouvidas", tipo e dono. Hoje
`play_history` guarda `(track_id, played_at, completed, source)` com
`record_play` (`crates/talune-library/src/lib.rs:47-75,595-610`), mas não há
leitor, `record_play` não tem chamador no core (o root registra), e
`track.started` não carrega origem (`talune-protocol/src/lib.rs:1476-1509`
sem campo de origem; origem vive no snapshot `status` e na fila).

A sidebar do cliente precisa de uma lista plana ordenada pela última vez que
tocou, com miniatura, título, subtítulo (tipo e dono) e contagem de
reproduções por origem. O core decide ordem e contagem (R1/R2); o cliente só
exibe.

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

## 3. Contrato usado (wire 1.19, sem bump nesta spec)

Método `library.recents { day_limit?, entry_limit? }` (limites 1–100,
padrão 7 dias / 50 entradas) com resultado:

```json
{ "days": [{ "date": "2026-11-09",
  "entries": [{ "kind": "album", "title": "…", "subtitle": "Artista",
  "item_type": "album", "item_id": "123", "owner": "…", "image_id": "…",
  "play_count": 8, "last_played_at": 1760000000000 }] }] }
```

- `kind` string extensível; no agregado só entram `album`, `artist` e
  `playlist` (§10). Desconhecido nunca chega ao agregado.
- `subtitle` é o dono/artista como veio no snapshot; `owner` repete o artista
  da faixa quando conhecido. Sem lookup de perfil nesta fatia (ver §7). Em
  origem `playlist` (mix e rádio incluídos) os dois ficam ausentes (§15).
- `image_id` é o identificador de capa do snapshot da faixa, nunca URL.
- `play_count` = execuções elegíveis (§9).
- `entry_limit` corta o total de entradas antes do agrupamento; `day_limit`
  corta a quantidade de dias devolvidos, do mais recente para o mais antigo.

## 4. Regra no core

- Agrupamento por dia local do dispositivo, decrescente; dentro do dia, por
  `last_played_at` decrescente (R1: ordenação no core, nunca no cliente).
- Chave de origem = `(kind, item_id)` quando há `item_id`; senão
  `(kind, title)`. `QueueSource` ausente → `kind: "unknown"`, título vazio,
  nunca descartado no bruto.
- Elegibilidade de play: ver §9.
- Persistência: migração v6 aditiva (§11); linhas antigas continuam válidas.
  `Library::record_play_with` grava bruto e agregado; o despacho o chama por
  `Dispatcher::observe_player_event` em `track.started`/`track.ended`, com a
  `QueueSource` e o snapshot de `track.started`.
- Poda mantém 5000 linhas no bruto; agregado limitado a 100 origens (§11).
  `library.reset` apaga bruto e agregado juntos.

## 5. Fixtures e testes

- Fixture `recents`: histórico sintético de 3 dias, 2 origens, plays
  curtos (<30 s, excluídos) e completos.
- Testes: agrupamento por dia, chave composta, `unknown` sem origem, corte
  de 30 s, limites 1–100, migração v5→v6 preservando linhas, reset limpa.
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

## 8. Tabela agregada `recent_origins`

O bruto (`play_history`) continua sendo o registro por execução. A sidebar
lê um agregado por origem, atualizado por upsert a cada play elegível e a cada
início de faixa de origem elegível (§14):

```sql
CREATE TABLE recent_origins (
  origin_key     TEXT PRIMARY KEY,
  kind           TEXT NOT NULL,
  title          TEXT NOT NULL DEFAULT '',
  subtitle       TEXT,
  item_type      TEXT,
  item_id        TEXT,
  image_id       TEXT,
  owner          TEXT,
  play_count     INTEGER NOT NULL DEFAULT 0,
  last_played_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_recent_origins_recency ON recent_origins (last_played_at DESC);
```

- `origin_key` = `kind || '\x1f' || item_id` quando há `item_id`; senão
  `kind || '\x1f' || title`.
- `subtitle`: dono/artista da origem como veio no snapshot (o cliente monta
  "Tipo • Dono" a partir de `kind` + `owner`/`subtitle`, nunca deriva). Para
  `kind = playlist` fica `NULL` (§15).
- `image_id`: identificador de capa do snapshot da faixa (mesma semântica de
  `favorites.cover_path`: identificador, nunca URL nem caminho). Em origem
  `playlist` a capa da coleção prevalece e a da faixa é só fallback
  (`2026-11-11-capa-da-colecao-nos-recentes.md`). Só preenche
  ou atualiza quando o snapshot traz valor não vazio; valor vazio nunca
  apaga o existente. Sem `image_id` a linha continua válida; o cliente
  mostra o espaço de capa (R8).
- Upsert de execução contada: `play_count = play_count + 1`,
  `last_played_at = max(anterior, played_at)`; `title`, `subtitle`,
  `image_id` e `owner` só sobrescrevem quando o valor novo não é vazio.
- O toque no início da faixa (§14) usa o mesmo upsert com incremento zero.
- Só origens elegíveis (§10) entram no agregado. O bruto guarda todas.

## 9. Quando conta (limiar)

Uma reprodução conta quando `completed == true` OU segundos ouvidos ≥ 30.

Justificativa: mesma tolerância do reporting do TIDAL (~30 s), aplicada
localmente sem rede. Pular faixa, trocar de origem em segundos ou ouvir
preview não gera linha; faixa curta (<30 s) ouvida até o fim conta via
`completed`. Fonte: `track.ended { seconds, completed }`; `track.started`
sem `ended` conta se a próxima faixa começou >30 s depois.

## 10. Quais origens viram linha

Só entram no agregado — e portanto em `library.recents` — kinds com
identidade estável e página de destino no cliente: `album`, `artist`,
`playlist` (mix salvo viaja como `playlist` com `subtype = "mix"`, wire
1.19 §9.3). Exige `item_id` não vazio.

Excluídos do agregado (mas preservados no bruto):

| Kind | Motivo |
| --- | --- |
| `search` | sem identidade estável nem página de destino (`item_id` ausente) |
| `library` ("Músicas") | é a própria Coleção; a linha seria auto-referência sem destino distinto |
| `section` | trilho efêmero da home, sem página própria |
| `unknown` | sem `QueueSource`; sem título nem destino |
| `mix`, `radio`, `video` | sem página de destino nesta fatia (ver §7) |

Decisão sobre busca e "Músicas": não viram linha. Busca é intenção
transitória — registrar cada termo ouvido criaria linhas sem destino e com
título de termo de pesquisa, não de catálogo. "Músicas" é a biblioteca
inteira — a linha apontaria para a própria Coleção. R1/R2: o filtro mora no
core; o cliente não filtra nem decide.

## 11. Limites, poda, privacidade, migração

- Agregado limitado a 100 linhas; acima disso, poda pela menor
  `last_played_at`. A sidebar pede `entry_limit: 6`; a página `/recents`
  pede `entry_limit: 50`.
- Bruto mantém a poda de 5000 linhas. `library.reset` apaga bruto e
  agregado.
- Privacidade: banco local por dispositivo, sem rede, sem sync, sem
  exportação. Apagar o banco apaga o histórico (sem backup; mesmo regime do
  `library.md` §6).
- Migração v6, aditiva: cria `recent_origins` + índice. A v4 foi consumida
  pela tabela `settings` e a v5 pela fila `scrobbles`; a v6 só acrescenta o
  agregado. Não há backfill
  possível: o bruto antigo (`play_history`) guarda só `source TEXT`, sem
  `kind`/`item_id`, e a spec já mantém essas linhas fora do agregado,
  preservadas no bruto.

## 12. Evento e remoção

- O core publica `library.recentsChanged` (sem payload) a cada upsert (toque ou
  execução contada), poda ou remoção do agregado. No `talune-engine-dispatch`, `Dispatcher::observe_player_event`
  grava a execução e `Dispatcher::subscribe_events` entrega o evento; o
  composition root só repassa o evento do player e bombeia o canal.
- Remoção: `Library::remove_recent_origin(kind, item_id)` apaga a linha do
  agregado sem tocar o bruto; o wire expõe como `library.recentsRemove`.

## 13. Testes de aceitação

- 29 s sem `completed` não conta; 30 s conta; faixa de 12 s com
  `completed` conta.
- Pular faixa (<30 s, sem `completed`) não incrementa `play_count` nem grava
  histórico; a linha da origem elegível já existe pelo toque (§14).
- Mesma origem em dois dias agrega numa linha com `play_count = 2` e
  `last_played_at` do mais recente.
- `search`, `library`, `section` e `unknown` ficam no bruto e fora de
  `library.recents`.
- Origem sem `item_id` nunca entra no agregado.
- `image_id` vazio no snapshot novo não apaga `image_id` existente.
- Acima de 100 origens, a mais antiga cai.
- Migração v5→v6 cria o agregado e preserva o bruto.
- `library.reset` limpa bruto e agregado.
- Ordem: `last_played_at` decrescente dentro do dia e entre dias.
- Toque no início: ver os testes de aceitação do §14.

## 14. Toque ao iniciar a faixa (toque ≠ execução contada)

Decisão do dono em 2026-11-10: "Tocados recentemente" só aparecia depois de
30 s ou faixa completa, e a sidebar parecia parada. A origem passa a
aparecer com o play, em segundos, análogo ao limiar do "anterior" do player
(que reinicia a faixa depois de alguns segundos). Sem wire nova: segue
`library.recents` (wire 1.19) e `library.recentsChanged`.

### 14.1 Dois eventos, duas regras

| | Toque | Execução contada |
| --- | --- | --- |
| Gatilho | `track.started` | `track.ended` (ou próxima faixa) com `completed` ou `seconds >= 30` (`PLAY_SECONDS_THRESHOLD`, §9) |
| Origem | `QueueSource` do início; só `album`, `artist`, `playlist` com `item_id` não vazio (§10) | idem |
| `last_played_at` | atualiza (é a ordenação) | atualiza |
| `title`, `subtitle`, `image_id`, `owner` | atualiza quando o valor novo não é vazio | idem |
| `play_count` | não incrementa | incrementa em 1 |
| `play_history` | não grava | grava (a linha bruta de `track.ended` continua gravando sempre) |
| Scrobble | não enfileira | regra própria de `scrobble.rs`, inalterada |
| `library.recentsChanged` | emite | emite |

- O toque não muda o limiar de 30 s nem o limiar do "anterior" do player.
- `Library::touch_recent_origin(origin)` faz o upsert com incremento zero e
  devolve `true` só quando a origem é elegível; `record_play_entry` passa a
  incremento 1. Os dois dividem `upsert_recent_origin` (poda de 100 incluída).
- O despacho chama o toque em `PlayTracker::observe` ao ver `track.started`,
  com a `QueueSource` do player naquele instante; o mesmo evento ainda fecha a
  execução da faixa anterior, e os dois efeitos viram um único
  `library.recentsChanged`.
- Linha criada só pelo toque tem `play_count = 0`. O cliente não deriva nada
  disso: a contagem exibida continua a do core.
- Pular faixas em sequência deixa a origem no topo com `play_count` baixo ou
  zero. É a consequência escolhida: a ordem mede "onde estive tocando", a
  contagem mede "quanto ouvi".
- `library.recentsRemove` apaga a linha; a próxima faixa iniciada da mesma
  origem a recria pelo toque.

### 14.2 Testes de aceitação do toque

- `track.started` de álbum/artista/playlist cria a linha com `play_count = 0`,
  título, subtítulo e capa do snapshot, e emite `library.recentsChanged`.
- O toque não grava `play_history` e não conta como execução.
- Contagem só no elegível: 29 s sem `completed` mantém `play_count = 0`; 30 s
  passa a 1; toque seguido de execução contada soma uma vez.
- Toque repetido move a origem para o topo e não altera `play_count`.
- `search`, `library`, `section`, `unknown` e origem sem `item_id` não tocam e
  não emitem evento.
- Campo vazio no toque não apaga valor existente.

## 15. Playlist não carrega o artista da faixa (2026-11-11)

Problema do dono: em "Tocados recentemente", origem playlist/mix/rádio mostrava
o artista da faixa 1 como subtítulo. O dado estava errado: `play_origin`
atribuía `started.artist` a `subtitle` e `owner` da coleção. O artista é da
faixa, não da playlist; o dono real da playlist continua WIP (§7).

- `kind = playlist` (mix e rádio viajam como `playlist`, §10) grava `subtitle` e
  `owner` ausentes. `album` e `artist` seguem com o artista da faixa.
- `library.recents` omite os dois campos na linha de playlist; mesmo
  resultado, campos omitidos, sem mudança de wire. O cliente já trata ausente.
- O upsert preserva `subtitle`/`owner` antigos quando o novo vem vazio (§8), então
  enviar ausente não limpa o histórico. `Library::open` roda
  `clear_playlist_attribution` após o schema: `UPDATE recent_origins SET
  subtitle = NULL, owner = NULL WHERE kind = 'playlist'` nas linhas que ainda os
  têm. Idempotente, sem mudar o shape do banco nem o `user_version`; `play_count`,
  `title`, `image_id` e `last_played_at` ficam como estão, e `album`/`artist` não
  são tocados.
- Consequência: enquanto a migração existir, nenhuma linha `playlist` mantém
  `subtitle`/`owner`. Quando o dono real vier (§7), a migração precisa ser
  removida ou restringida ao valor legado.

### 15.1 Testes de aceitação

- `track.started` de playlist não grava artista: `library.recents` sem
  `subtitle` nem `owner`.
- Repetir o toque e contar execução (45 s e completa) não traz o artista de
  volta e `play_count` segue correto.
- Linha antiga de playlist com artista perde `subtitle`/`owner` ao abrir o
  banco e continua sem eles após novo play.
- Migração preserva `album` e `artist` com artista, e `title`, `image_id`,
  `play_count` e `last_played_at` da playlist.
- Migração repetida não altera nada; origem `artist` mantém `subtitle` e `owner`.
