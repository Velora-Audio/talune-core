# Biblioteca local (talune-library)

Última atualização: 2026-11-09.

## 1. Papel

Espelho local da biblioteca TIDAL em SQLite. A conta continua sendo a fonte da
verdade; o banco local acelera leitura, habilita filtros que a API não responde
e guarda estado do dispositivo.

Crate: `crates/talune-library`, com `rusqlite` (SQLite embutido).

## 2. Schema (versão 6)

| Tabela | Conteúdo |
| --- | --- |
| `favorites` | espelho de faixas, álbuns, artistas e playlists favoritos; também guarda vídeo favoritado (`entity_type = 'video'`) |
| `downloads` | índice do cache de áudio em disco |
| `play_history` | histórico leve, limitado a 5.000 linhas |
| `recent_origins` | agregado de recentes por origem (wire 1.19) |
| `scrobbles` | fila local de scrobble Last.fm, com reenvio e backoff |
| `queue_state` | fila serializada (JSON) |
| `sync_meta` | marcas de sync |
| `settings` | preferências do dispositivo (`cover.quality`, `cover.animated`, `cover.cache_budget_mb`, `quality.requested`) |

A v4 criou `settings`; a v5 acrescenta a fila `scrobbles` e o índice
`idx_scrobble_pending`; a v6 acrescenta `recent_origins` e o índice
`idx_recent_origins_recency`. As migrações são aditivas e preservam o bruto.

`favorites` guarda `entity_type`, `entity_id`, `title`, `subtitle`,
`album_id`, `artist_id`, `created_ms`, `audio_quality`, `label`, `cover_path`,
`release_date`, `duration_ms`, `explicit`, `description`, `item_count` e
`synced_at`.

`cover_path` guarda o identificador de capa devolvido pela API, não um caminho
de arquivo nem URL. `release_date` é a data completa; a UI deriva o ano.
`duration_ms` é a duração em milissegundos. `explicit` é 0 ou 1. `item_count`
é a contagem de faixas de álbum ou playlist.

`library.save`/`library.remove` gravam a linha mínima em `favorites` depois de
a API confirmar (`mark_saved`): o título novo usa o id até o próximo sync
preencher o real; remover apaga a linha. `CatalogItem.saved` é resolvido no
despacho a partir desse espelho. Enquanto não houver `last_sync_ms`, item
ausente devolve `saved` ausente (nunca `false` simulado).

`recent_origins` guarda `origin_key` (`kind` + `\x1f` + `item_id`),
`kind`, `title`, `subtitle`, `item_type`, `item_id`, `image_id`, `owner`,
`play_count` e `last_played_at`; a poda mantém 100 linhas. Só origens
`album`, `artist` e `playlist` com `item_id` entram; `search`, `library`,
`section`, `unknown`, `mix`, `radio` e `video` ficam só no bruto.

Sem `genre`: a API v1 não expõe e o v2 devolve a relação vazia nos álbuns
testados.

## 2.1 Listagem

`Library::query(kind, limit, offset, sort)` devolve `QueryPage { items, total }`
com `CatalogItem` do protocolo v1.8.

| `kind` | `entity_type` | `type` do item |
| --- | --- | --- |
| `albums` | `album` | `album` |
| `artists` | `artist` | `artist` |
| `tracks` | `track` | `track` |
| `playlists` | `playlist` | `playlist` |
| `favorites` | `track` | `track` |

`limit` vai de 1 a 100. `sort` aceita `added`, `alphabetical`, `release` e
`artist`; valor desconhecido degrada para `added`. `total` é a contagem antes
de `offset`/`limit`. `image_id` só é preenchido quando `cover_path` não está
vazio e não contém `://`.

`downloaded: true` (wire 1.19, `LibraryQueryParams.downloaded`) filtra no
SQLite: faixa precisa existir em `downloads`; álbum ou artista precisa de ao
menos uma faixa favoritada e baixada do mesmo álbum/artista; playlist devolve
vazio porque não há tabela de faixas por playlist (mesma semântica de
`search`). `downloaded: false` ou ausente não filtra.

`Library::open` e `Library::open_for_user` devolvem `LibraryError` tipado para
diretório, SQLite ou schema. `query` devolve `QueryError`: `UnknownKind`,
`InvalidLimit` ou `Database`.

## 2.2 Busca

`Library::search(&SearchRequest)` devolve `talune_api::SearchResults` para o
método `search` com `scope: "library"` do protocolo v1.9.

```rust
SearchRequest {
    query: String,
    types: Vec<String>,
    sort: SearchSort,
    reverse: bool,
    seed: u64,
    filter: SearchFilter,
    limit: u32,
}
```

`SearchSort` aceita `relevance`, `added`, `updated`, `alphabetical`, `release`,
`artist`, `label`, `random` e `listen`; valor desconhecido degrada para
`relevance` na API local, mas o engine rejeita antes com `invalid_request`.
`SearchFilter { downloaded, hires, label, artist_id }` combina com E.

- `types` vazio significa os quatro tipos; cada tipo vira uma seção.
- `query` vazia devolve resultado vazio.
- `limit` de 1 a 100 corta cada seção; `total_*` conta antes do corte.
- Ranking lexical reutiliza `SearchEntry::score` do `talune-api`.
- `random` usa FNV-1a de `seed`, `entity_type` e `entity_id`.
- `listen` lê `MAX(played_at)` de `play_history`; nunca tocado fica por último.
- `genre` não existe no banco e é ignorado.

Os filtros rodam no SQL; a ordenação e o corte rodam em Rust. `downloaded` em
álbum ou artista exige faixa favoritada e baixada; em playlist devolve vazio
porque não existe tabela de faixas por playlist. Detalhes em
[search.md](search.md) §8.

## 3. Sync

- Completo: pagina cada tipo em blocos de 100 e faz upsert em transação.
- Remoção: itens não vistos no sync recebem `synced_at` antigo e são apagados.
- `created` do wrapper de favoritos vira `created_ms`; a API devolve em ordem
  decrescente.
- O sync grava `releaseDate`, `duration` (segundos viram `duration_ms`),
  `explicit`, `description`, `numberOfTracks` e o id de capa quando a API
  devolve. Campo ausente mantém o valor anterior.
- Escrita de favorito: API primeiro, SQLite depois.
- Sync incremental por `created_ms` fica pendente; hoje o completo é barato
  (213 faixas, 224 álbuns, 261 artistas, 11 playlists).

## 4. Selo

Selo vem de `providers` do v2:

```
GET openapi.tidal.com/v2/albums/{id}?include=providers&countryCode=BR
```

O nome é distribuidora/gravadora, nem sempre o selo original. O CLI mostra
como `label`. Após enriquecer álbuns, o valor é propagado para faixas e
artistas do mesmo álbum/artista.

## 5. Downloads

- O disco é a verdade; `downloads` é índice.
- `library index` varre `%LOCALAPPDATA%\Talune` por `<id>.flac` e `<id>.m4a`.
- Linhas cujo arquivo sumiu são removidas.
- Qualidade é inferida pelo formato (`flac` → LOSSLESS, `m4a` → HIGH) até o
  player gravar a qualidade real do manifest.

## 6. Histórico

- O core grava a cada faixa tocada por `Dispatcher::observe_player_event`;
  o composition root só repassa `track.started`/`track.ended`.
- `Library::record_play_with` grava o bruto e, quando `completed` ou ≥ 30 s
  ouvidos, atualiza `recent_origins` (dedupe por origem, poda em 100).
- `record_play` continua existindo para o caminho sem origem.
- Escrita fora da thread de UI.
- Histórico não é sincronizado nem recuperável se o banco for apagado.

## 7. Filtros

`Filter { downloaded, quality, label }`, combinados com E:

```sql
LEFT JOIN downloads d ON d.track_id = f.entity_id
WHERE (?1 = 0 OR d.track_id IS NOT NULL)
  AND (?2 IS NULL OR COALESCE(d.quality, f.audio_quality) = ?2)
  AND (?3 IS NULL OR f.label = ?3)
```

- `downloaded`: só o que existe em `downloads`.
- `quality`: qualidade baixada, ou da faixa quando não baixada.
- `label`: selo/distribuidora propagado.
- Tipo vem do escopo (`tracks`, `albums`, `artists`).

## 8. Shuffle

O sorteio consome o conjunto filtrado do SQLite e usa o mesmo seed do
`Queue::shuffle`. Nada de `ORDER BY RANDOM()`: a entidade é sorteada em Rust
para preservar reprodutibilidade.

- Faixas: `favorites` do tipo track, filtradas.
- Álbuns: sorteia álbum e busca faixas na API.
- Artistas: sorteia artista e usa as faixas salvas (`artists_with_tracks`);
  com `--catalog`, usa top tracks da API.
- `artist <id>` usa catálogo; `--library` usa `artist_track_ids`.
- Offline completo exige a tabela `tracks`; pendente.

## 9. CLI

```powershell
talune library sync
talune library stats
talune library query --kind albums --limit 20 --sort added
talune library labels
talune library index
talune library reset

talune shuffle albums --downloaded --seed 7 --dry-run
talune shuffle artists --label "Sony Music" --seed 7 --dry-run
talune shuffle tracks --filter-quality HIGH --dry-run
```

## 10. Pendências

- Filtros de listagem por qualidade e rótulo.
- Tabela de faixas por playlist para o detalhe da playlist e para
  `downloaded` em playlist.
- `library.query` das kinds novas `mixes` e `videos` (wire 1.19 §6): o
  espelho já grava `video`, mas o leitor ainda não mapeia a kind.
- Título real de playlist/vídeo salvo só aparece no próximo sync; a linha
  mínima usa o id.
- Sync incremental por `created_ms` e reconciliação diária por IDs.
- Tabela `tracks` para álbum/artista offline sem chamada de API.
- Fila persistida com `talune resume`; falta restaurar posição em segundos.
- Filtro de favorito por álbum vs faixa (decisão de produto).
- UI: botão de shuffle por aba e filtros combinados.
- Backup do histórico antes de recriar o banco.
