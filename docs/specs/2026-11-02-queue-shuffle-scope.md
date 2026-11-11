# Spec — Sorteio por escopo no core

Data: 2026-11-02. Status: **revisada em 2026-11-11.** O caminho vigente está em
[`2026-11-11-shuffle-por-contexto.md`](2026-11-11-shuffle-por-contexto.md)
(resolução e fontes) e a fila em
[`2026-11-11-fila-append.md`](2026-11-11-fila-append.md). O texto abaixo fica
como histórico da primeira proposta. O contrato vigente está em
[`v1.24`](../../../talune-protocol/docs/specs/2026-11-11-v1-24-shuffle-por-contexto.md).

## 1. Problema

`queue::shuffle_tracks` ordena uma lista com seed e pivô, mas escolher **qual**
álbum, artista ou playlist tocar é do app. A UI lê a listagem, sorteia um item
e monta a fila; cada cliente repete o teto de faixas, a ordem do álbum e o
ponto de partida do artista de um jeito.

O core já tem a listagem da biblioteca (`Library::query`), os favoritos e o
catálogo. O sorteio pertence a ele.

## 2. Fontes por escopo

| Escopo | Fonte | Fila |
| --- | --- | --- |
| `tracks` | `Library::query` com `kind = tracks` | embaralhada, teto 100 |
| `favorites` | `Library::query` com `kind = favorites` | embaralhada, teto 100 |
| `albums` | `Library::query` com `kind = albums` | faixas do álbum em ordem original |
| `artists` | `Library::query` com `kind = artists` | top tracks do catálogo em ordem original, índice inicial sorteado |
| `playlists` | `Library::query` com `kind = playlists` | faixas da playlist embaralhadas |

Álbum e playlist saem do catálogo (`Catalog::album`, `Catalog::playlist`),
porque não existe tabela local de faixas por playlist; a pendência de
`playlist_tracks` pode trocar a fonte depois, sem mudar o contrato.
Artista usa as top tracks do catálogo, como o shuffle do CLI já faz.

Toda listagem usa `limit` de 100 e `offset`, com ordenação estável (`added` e
desempate por id). A mesma base devolve a mesma lista, pré-requisito para o
sorteio ser determinístico.

## 3. Sorteio determinístico

- A escolha do item é `FNV-1a` de `(seed, entity_type, entity_id)`, o mesmo
  hash que a busca local já usa para a ordenação `random`. Nunca
  `ORDER BY RANDOM`, que muda a cada consulta e não reproduz nada.
- `seed` de 32 bits; a mesma seed e a mesma base escolhem o mesmo item.
- Escolhido o item, a ordem das faixas usa `queue::shuffle_tracks`, com o pivot
  da faixa atual quando ela pertence à fila.
- `albums` não embaralha o conteúdo: o sorteio escolhe o álbum e as faixas
  seguem a ordem original.
- `artists` não embaralha a lista: escolhe o artista e o índice inicial
  (`seed` sobre o tamanho da lista). As faixas seguem a ordem do catálogo.
- `tracks` e `favorites` embaralham e cortam em 100 antes de ordenar, para que
  o teto não dependa da ordem em que o banco devolve as linhas.

## 4. Origem devolvida

A fila carrega `QueueSource` como na v1.11: `library` para faixas e favoritos,
`album`, `artist` ou `playlist` com `item_type` e `item_id` do item sorteado.
O título vem da listagem. Nada de URL assinada, token ou imagem no fio.

## 5. Persistência

A fila montada por escopo precisa guardar `seed`, pivô, `scope.kind` e a seed
do sorteio, junto da ordem original. Isso estende o payload `v:1` da
[pendência de persistência da fila](2026-11-01-queue-persistence.md), que já
prevê `scope` informativo e `seed`/`shuffled`; aqui o campo passa a ser
suficiente para refazer o sorteio e desfazer o shuffle depois de reiniciar.

Sem isso, reiniciar perde o item sorteado, e `queue.unshuffle` não tem ordem
original para restaurar.

## 6. Paginação

Mix e estação são origens paginadas: a lista completa não cabe em uma
consulta. Fica registrado que o escopo precisaria de um cursor de continuação
opcional no contrato; esta fatia trabalha só com as listagens de 100 itens.

## 7. Testes

- Mesma seed e mesma base devolvem o mesmo item e a mesma ordem.
- Item sorteado pertence à listagem e o total não muda entre execuções.
- Álbum sorteado toca em ordem original; playlist sorteada toca embaralhada.
- Artista sorteado começa no índice esperado e não perde faixa.
- Teto de 100 aplicado antes de embaralhar em `tracks` e `favorites`.
- Pivot fora da fila cai na regra do escopo, sem iniciar áudio.
- `source` reflete o item sorteado e sobrevive a `queue.get` e
  `queue.unshuffle`.

## 8. Fora desta fatia

- Cursor de continuação para mix e estação.
- Filtros de escopo (baixado, qualidade, selo) além da listagem.
- Sorteio ponderado por histórico.
- Remoção do sorteio local na UI; isso acontece quando o contrato entrar.
