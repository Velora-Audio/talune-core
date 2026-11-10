# Histórico de reprodução e adições recentes por álbum

Data: 2026-11-09. Repo: `talune-core`. Contrato: wire 1.20 (crate
`talune-protocol` 0.18.0, spec `talune-protocol/docs/specs/2026-11-09-v1-20.md`).
Skills: `spec-driven-development`, `api-and-interface-design`, `rust`,
`rust-testing`, `test-driven-development`.

Status: aprovado pelo dono em 2026-11-09 para a etapa core + protocolo. O
cliente consome depois, em etapa própria.

## 0. O que já existia

- `play_history` (schema 7) guarda, por execução, `track_id`, `played_at`,
  `completed`, `source`, `seconds`, `title`, `artist`, `album`, `image_id`,
  `duration_ms` e o contexto da origem (`origin_title`, `origin_item_type`,
  `origin_item_id`). Grava em `Library::record_play_with_metadata`, chamado pelo
  `PlayTracker` do despacho no fim da faixa ou quando a próxima começa. A faixa
  que está tocando só entra quando termina.
- `Library::played_tracks` lê o bruto, mas nada na wire 1.19 expõe a leitura.
  A spec `2026-11-09-historico-faixas.md` §2.4 pedia `library.recentTracks`
  agrupado por faixa; esta spec substitui o pedido (ver §3.1).
- `favorites` guarda `album_id`, `artist_id`, `subtitle` (artista),
  `cover_path` (capa do álbum para faixa) e `created_ms` (data de adição vinda
  de `created` no `library.sync`) para faixa e álbum. Não guarda o título do
  álbum de uma faixa curtida nem a posição dela no disco.
- `library.query` exige um `kind` e ordena `added` dentro do tipo; não junta
  álbum salvo com faixa curtida.

## 1. Objetivo

(A) O painel da fila mostra, acima da faixa atual, o histórico de reprodução,
inclusive o que tocou fora da fila atual, sem a UI filtrar nem agrupar.

(B) A página "Adições recentes" mostra só capas de álbum, numa lista única,
mais recente primeiro. Um álbum entra se foi salvo ou se tem ao menos uma faixa
curtida. A entrada diz se o álbum está salvo inteiro e, quando não está, traz as
faixas curtidas dele.

## 2. Regra de camada

ADR 0005 da raiz, R1 e R2: elegibilidade, agrupamento por álbum, data de
ordenação, escolha de capa e título e a decisão de "álbum salvo ou só faixas"
são do core. O cliente desenha a lista na ordem recebida.

## 3. Histórico (`library.history`)

### 3.1 Uma linha por reprodução

O painel da fila é um registro do que tocou, em ordem. A mesma faixa tocada
duas vezes aparece duas vezes. Por isso o método devolve uma linha por
execução, não um agregado por faixa como o `library.recentTracks` proposto na
spec anterior. O agregado continua possível depois, como método próprio.

### 3.2 Elegibilidade

Entra a execução com `completed = 1` ou `seconds >= PLAY_SECONDS_THRESHOLD`
(30 s), o mesmo limiar de `recent_origins` e do scrobble. Faixa pulada antes de
30 s não entra: o painel mostra o que foi ouvido, e o limiar é um só no core.

Linha sem `title` não entra. São execuções gravadas antes do schema 7, sem
metadado para desenhar a linha.

### 3.3 Campos

| Campo | Fonte |
| --- | --- |
| `play_id` | `play_history.id`, chave estável da linha |
| `track_id` | `play_history.track_id` |
| `title`, `artist`, `album`, `image_id`, `duration_ms` | snapshot do `track.started` |
| `album_id` | `favorites.album_id` da faixa curtida; senão `origin_item_id` quando a origem é `album`; senão ausente |
| `played_at` | `play_history.played_at`, ms Unix |

`image_id` nunca é URL: valor com `://` é descartado, como em `library.query`.

### 3.4 Paginação

- Ordem `played_at DESC, id DESC`.
- `limit` de 1 a 100, padrão 50.
- `cursor` opaco. O core devolve `next_cursor` quando há mais linhas; o cliente
  só reenvia. Cursor vazio, maior que `catalog_limits::MAX_CURSOR_LEN` ou que o
  core não reconhece: `invalid_request`.
- Histórico vazio: `{ "items": [] }`, sem `next_cursor`.

### 3.5 Evento

`library.historyChanged {}`, sem payload, depois de gravar execução elegível.
O cliente refaz `library.history`. `library.recentsChanged` continua igual e,
quando os dois saem da mesma execução, sai primeiro.

`Library::record_play_entry` devolve `PlayRecord { history, recents }`;
`record_play_with_metadata` continua devolvendo só `recents`.

## 4. Adições recentes por álbum (`library.recentAlbums`)

### 4.1 Migração v7 → v8

Aditiva em `favorites`, pelo mesmo `ensure_column`:

| Coluna | Fonte no `library.sync` |
| --- | --- |
| `album_title TEXT` | `item.album.title` da faixa |
| `track_number INTEGER` | `item.trackNumber` |
| `volume_number INTEGER` | `item.volumeNumber` |

O upsert usa `COALESCE(excluded.x, favorites.x)`. Linhas antigas ficam nulas até
o próximo `library.sync`.

### 4.2 Agrupamento

- Chave: `album_id`. Álbum salvo usa `entity_id`; faixa curtida usa
  `favorites.album_id`.
- `album_saved: true` quando existe linha `album` com esse id.
- `added_at` = maior `created_ms` entre o álbum salvo e as faixas curtidas
  dele.
- Ordem: `added_at DESC`, empate por `album.id ASC`.
- Paginação por `limit` (1 a 100, padrão 50) e `offset` (padrão 0), com
  `total` de entradas.

### 4.3 Entrada

- Álbum salvo: `album` é o item salvo (mesmo molde de `library.query` com
  `kind: "albums"`, `saved: true`). `tracks` é omitido; o cliente abre o disco
  por `catalog.album`. Álbum salvo com faixas curtidas gera uma entrada só.
- Só faixas: `album` é montado das faixas curtidas: `id` = `album_id`,
  `title` = `album_title` da faixa mais recente que o tem, `subtitle` e
  `artist_id` da faixa curtida mais recente, `image_id` = primeira capa de
  faixa conhecida, da mais recente para a mais antiga (a capa do álbum),
  `saved: false`. `tracks` traz as faixas curtidas do álbum no molde de `library.query`
  com `kind: "tracks"`, mais `album_id`, `track_number` e `volume_number`
  quando conhecidos, ordenadas por `volume_number`, `track_number` (nulos por
  último), `created_ms DESC` e `id`.

### 4.4 Casos de borda

- Faixa curtida sem `album_id` não entra: não há disco para abrir. Inclui a
  faixa salva por `library.save` antes do próximo `library.sync`, que grava só o
  id.
- Álbum só com faixas, nenhuma com `album_title` (linhas anteriores ao schema 8
  ainda não sincronizadas): não entra até o próximo `library.sync`. Não se
  inventa título.
- Biblioteca vazia: `{ "items": [], "total": 0 }`.

## 5. Erros e capability

| Caso | Resposta |
| --- | --- |
| Sem biblioteca local (sem usuário ou sem `with_library`) | `unsupported_method` |
| `limit` fora de 1..100 | `invalid_request` |
| `cursor` inválido em `library.history` | `invalid_request` |
| Params com tipo errado | `invalid_request` |

Os dois métodos leem só o SQLite local; não exigem sessão de rede. A biblioteca
é por usuário (`library-{uid}.sqlite`), então sem login não há caminho e o
método responde `unsupported_method`.

Capability `library`, a mesma de `library.query` e `library.recents`. O
cliente usa os métodos novos com `library` anunciada e
`hello.protocol.minor >= 20`.

## 6. Testes

Biblioteca (`talune-library`):

- Histórico vazio; ordem decrescente; paginação por cursor sem repetir nem
  pular; cursor inválido; execução curta fora; linha sem título fora;
  `album_id` pela faixa curtida e pela origem de álbum.
- Adições: álbum salvo; só faixas curtidas (com faixas e ordem no disco); álbum
  salvo + faixas (uma entrada, `added_at` mais recente); ordenação entre
  entradas; faixa sem `album_id` fora; álbum sem título fora; paginação e
  `total`.
- Migração v7 → v8 preserva linhas e cria as colunas.

Despacho (`talune-engine-dispatch`):

- `library.history` com execução elegível, curta, evento
  `library.historyChanged`, limite e cursor inválidos e sem biblioteca.
- `library.recentAlbums` com dados semeados, limite inválido e sem biblioteca.

## 7. Fora de escopo

- Remoção de linha do histórico.
- `album_id` no `track.started` (o core deduz pela biblioteca e pela origem).
- Mudança em `library.query`.
- Cliente.
