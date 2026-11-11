# Spec — Resolução de escopo no core

Data: 2026-11-11. Repo: `talune-core`. Atende ao contrato
[`v1.24`](../../../talune-protocol/docs/specs/2026-11-11-v1-24-shuffle-por-contexto.md).
Revisa `2026-11-02-queue-shuffle-scope.md` (sem teto de 100; conteúdo
embaralhado; `play` com escopo).

## 1. Problema

`queue::shuffle_tracks` ordena a lista, mas escolher **qual** item tocar é do
cliente. O despacho ignora `scope` e o `route.md` registra quatro pendências:
catálogo contra favoritos locais, algoritmo da escolha, título do `source` e
quando responder `unauthorized` contra `not_found`. Esta spec decide as quatro.

## 2. Fonte por escopo

Base de escolha = listagem local da biblioteca (`Library::query`), sempre com
ordem estável (`added`, desempate por id).

| `kind` | Base para escolher | Faixas da fila |
| --- | --- | --- |
| `albums` | `Library::query(kind = albums)` | catálogo: `album(id).tracks`; fallback `Library::album_track_ids(id)` |
| `artists` | `Library::query(kind = artists)` | `Library::artist_track_ids(id)`; fallback top tracks do catálogo |
| `playlists` | `Library::query(kind = playlists)` | catálogo: faixas da playlist |
| `tracks` | `Library::query(kind = tracks)`, todas as páginas | ids na ordem recebida |
| `favorites` | igual a `tracks` | igual a `tracks` |

Regras:

- `tracks` e `favorites` são a mesma base no Talune (a coleção local é de
  favoritas). Os dois kinds continuam aceitos para não quebrar cliente; o
  resultado é idêntico.
- Nenhum teto. Paginação interna de 100 por chamada até `total`. Limite de
  segurança: acima de 20.000 faixas responde `invalid_request` com mensagem
  pedindo filtro; nunca trunca em silêncio.
- Álbum salvo sem faixa curtida usa o catálogo. Álbum sem catálogo e sem
  favorita responde `not_found`.
- Artista da coleção usa só as favoritas locais. Sem favorita, cai nas top
  tracks do catálogo; sem catálogo, `not_found`.
- Playlist é sempre do catálogo. Sem sessão, `unauthorized`; catálogo falhou,
  `upstream`.

## 3. Escolha determinística

- `escolhido = FNV-1a(seed, kind) % total`, com a base já ordenada e sem
  `ORDER BY RANDOM`.
- `seed` da escolha: `scope.seed` quando presente; senão a seed da ordem.
- `container` presente dispensa o sorteio e exige que o id exista na base
  (`not_found` fora dela).
- Mudança de base entre chamadas (sync novo, remoção) pode mudar a escolha com
  a mesma seed; o contrato garante reprodutibilidade sobre a mesma base, não
  sobre uma base mutável.

## 4. Montagem da fila

1. Resolver base e item.
2. Resolver faixas do item (`container`) ou a coleção inteira (`tracks` e
   `favorites`).
3. Deduplicar por id, preservando a primeira ocorrência.
4. `shuffle: true` → `queue::shuffle_tracks(base, seed, pivot)`, pivô = faixa
   atual quando pertence à fila nova, índice 0.
5. `shuffle: false` → ordem de disco (álbum e playlist) ou ordem da listagem
   (`tracks`), índice 0, ou o `index` pedido quando válido.
6. Gravar `QueueState { original, order, seed, scope }` e devolver
   `QueueSnapshot` com `scope`.

`shuffle_tracks` já é determinístico e já coloca o pivô em primeiro; nenhum
algoritmo novo.

## 5. Origem devolvida

`QueueSource`:

- `kind` `library` com título `Músicas` para `tracks` e `favorites`.
- `kind` `album`/`artist`/`playlist` com `item_type`, `item_id` e `title` do
  item escolhido.
- Título vazio vira `None`; o cliente suprime a linha.
- Nada de URL assinada, token ou imagem no fio.

## 6. Persistência

`queue_state` já tem coluna `scope`; passa a ser preenchida e lida. O JSON da
fila grava `original`, `order`, `seed`, `scope` e `source`. Boot restaura os
cinco; `queue.unshuffle` usa `original` e mantém `scope` até a próxima fila.

## 7. Despacho

- `dispatch/queue.rs::shuffle` passa a ler `scope`; hoje `parse_params` só
  extrai `seed` e `pivot`.
- `play` com `scope` reusa o mesmo resolvedor antes de montar a fila; `tracks`
  fica vazio.
- O resolvedor devolve `Result<FilaResolvida, ProtocolError>` e não conhece o
  player: só lê biblioteca e catálogo.
- Nada de regra de ordem no cliente (ADR 0005, R1/R2/R6/R7).

## 8. Testes

Core:

- mesma seed e mesma base ⇒ mesmo álbum, mesma ordem.
- `container` fora da base ⇒ `not_found`.
- álbum com favoritas e catálogo presente ⇒ catálogo manda na ordem.
- álbum só com favoritas locais ⇒ ordem de disco local.
- artista só com favoritas ⇒ não vaza faixa fora da coleção.
- playlist sem sessão ⇒ `unauthorized`; catálogo fora ⇒ `upstream`.
- coleção de 250 faixas ⇒ fila com 250, sem teto.
- 20.001 faixas ⇒ `invalid_request`.
- pivô presente na fila nova fica no índice 0; ausente não inicia áudio.
- `queue.get` devolve `scope` após reinício.
- cliente v1.23 (sem escopo) continua funcionando.

## 9. Fora desta fatia

- Escopo paginado (mix, estação).
- Ponderar escolha por histórico.
- Sorteio de várias entidades em sequência.
- Cache de faixas por contêiner.
