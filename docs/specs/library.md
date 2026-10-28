# Biblioteca local (talune-library)

Última atualização: 2026-10-26.

## 1. Papel

Espelho local da biblioteca TIDAL em SQLite. A conta continua sendo a fonte da
verdade; o banco local acelera leitura, habilita filtros que a API não responde
e guarda estado do dispositivo.

Crate: `crates/talune-library`, com `rusqlite` (SQLite embutido).

## 2. Schema (versão 2)

| Tabela | Conteúdo |
| --- | --- |
| `favorites` | espelho de faixas, álbuns, artistas e playlists favoritos |
| `downloads` | índice do cache de áudio em disco |
| `play_history` | histórico leve, limitado a 5.000 linhas |
| `queue_state` | fila serializada (JSON) |
| `sync_meta` | marcas de sync |

`favorites` guarda `entity_type`, `entity_id`, `title`, `subtitle`,
`album_id`, `artist_id`, `created_ms`, `audio_quality`, `label`, `cover_path`
e `synced_at`.

Sem `genre`: a API v1 não expõe e o v2 devolve a relação vazia nos álbuns
testados.

## 3. Sync

- Completo: pagina cada tipo em blocos de 100 e faz upsert em transação.
- Remoção: itens não vistos no sync recebem `synced_at` antigo e são apagados.
- `created` do wrapper de favoritos vira `created_ms`; a API devolve em ordem
  decrescente.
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

- O player (`taluned-win`) grava a cada faixa tocada (`play`, `queue`, `shuffle`, `resume`).
  Hoje o engine ainda não chama `record_play`; a tabela fica vazia.
- `record_play` grava e poda para as 5.000 linhas mais recentes.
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
talune library labels
talune library index
talune library reset

talune shuffle albums --downloaded --seed 7 --dry-run
talune shuffle artists --label "Sony Music" --seed 7 --dry-run
talune shuffle tracks --filter-quality HIGH --dry-run
```

## 10. Pendências

- Sync incremental por `created_ms` e reconciliação diária por IDs.
- Tabela `tracks` para álbum/artista offline sem chamada de API.
- Fila persistida com `talune resume`; falta restaurar posição em segundos.
- Filtro de favorito por álbum vs faixa (decisão de produto).
- UI: botão de shuffle por aba e filtros combinados.
- Backup do histórico antes de recriar o banco.
