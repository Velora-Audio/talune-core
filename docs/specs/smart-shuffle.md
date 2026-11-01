# Shuffle inteligente

Última atualização: 2026-10-26.

## 1. Objetivo

Explorar a biblioteca sem escolher faixa por faixa. O shuffle escolhe um
escopo, opcionalmente filtra, e toca o resultado em ordem determinística.

## 2. Escopos

| Escopo | Comando | Fonte | Estado |
| --- | --- | --- | --- |
| Faixas | `shuffle tracks` | favoritos do usuário | implementado |
| Álbuns | `shuffle albums` | escolhe álbum favorito aleatório | implementado |
| Artistas | `shuffle artists` | artista favorito, faixas salvas | implementado |
| Álbum | `shuffle album <id>` | faixas do álbum | implementado |
| Artista | `shuffle artist <id>` | top tracks (catálogo) | implementado |
| Playlists salvas | `shuffle playlists` | playlist favorita aleatória | implementado |
| Playlist | `shuffle playlist <uuid>` | faixas da playlist | implementado |
| Selos | `shuffle albums --label "<nome>"` | favoritos filtrados por selo | implementado |

## 3. Comportamento

- Seed de 32 bits; o mesmo seed reproduz álbum escolhido e ordem das faixas.
- A faixa atual vira pivot e fica em primeiro.
- `--dry-run` imprime `picked`, `seed` e a fila, sem tocar e sem token para a
  parte de áudio.
- `shuffle albums` sorteia um álbum entre os favoritos e embaralha as faixas
  desse álbum.
- `shuffle artists` sorteia um artista favorito e toca apenas as faixas salvas
  desse artista (contexto Minha biblioteca).
- `shuffle artists --catalog` sorteia um artista favorito e usa as top tracks
  do catálogo.
- `shuffle artist <id>` usa o catálogo do artista (contexto perfil).
- `shuffle artist <id> --library` restringe às faixas salvas do artista.
- Sair do shuffle deve voltar à ordem original do álbum/playlist, começando na
  faixa 1 (pendente de UI).

## 4. Filtros (briefing)

Filtros combináveis, com botão de shuffle no canto inferior direito da aba:

- faixas, álbuns, artistas, playlists, selos;
- baixado/offline;
- qualidade (LOSSLESS, HI_RES);
- gênero;
- favoritos.

Regra: o shuffle usa exatamente o conjunto filtrado.

## 4.1 Estado dos filtros

| Filtro | Fonte | Estado |
| --- | --- | --- |
| favoritos | `/users/{id}/favorites/*` | implementado |
| baixado/offline | tabela `downloads` | implementado |
| qualidade | `downloads.quality` ou `favorites.audio_quality` | implementado |
| selo | v2 `providers` | implementado |
| gênero | API não expõe | removido |

Enquanto o filtro não existe, o escopo usa todos os favoritos.

## 5. Abas

| Aba | Shuffle |
| --- | --- |
| Músicas | faixas favoritas, respeitando filtros |
| Artistas | artista aleatório; faixas salvas dele |
| Álbuns | álbum aleatório; toca faixas embaralhadas |
| Selos | mesmo padrão de artistas/álbuns |
| Playlists | playlist aleatória ou playlist aberta |

## 6. Implementação atual

- `talune shuffle <escopo> [id] --seed <n> --dry-run`.
- Biblioteca = favoritos da conta autenticada.
- Paginação de 100 em 100.
- Ordem com `queue::shuffle_tracks` (seed + Fisher-Yates + pivot), a mesma
  rotina de `Queue::shuffle`.
- O helper é público para o engine e para o protocolo v1.10:
  `shuffle_tracks(tracks, seed, pivot)` devolve a lista ordenada, com pivot em
  primeiro, sem repetir nem perder faixa.
- Pivot ausente ou fora da lista usa a primeira faixa. Lista vazia devolve
  lista vazia.
- Sem SQLite local, sem offline, sem gênero, sem UI.

## 7. Pendências

1. SQLite local: favoritos, cache, estado offline e histórico.
2. Filtros combináveis no CLI e no daemon.
3. Selos: validar endpoint ou remover do escopo.
4. UI: botão de shuffle por aba, indicador de filtros ativos.
5. Retorno à ordem original ao desligar shuffle.
6. Testes com Bob Dylan em todos os escopos.
