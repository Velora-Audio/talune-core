# Busca

Implementada em `crates/talune-api/src/search.rs` e no comando `search`.

## 1. Endpoint

Uma chamada por busca:

```
GET https://api.tidal.com/v1/search
  ?query=<texto>
  &types=tracks,albums,artists,playlists
  &limit=<n>
  &countryCode=<BR>
```

Desde o protocolo v1.9, `types` é aplicado localmente em
`SearchResults::retain_types`; a API continua recebendo os quatro tipos. `sort`
diferente de `relevance` degrada para `relevance`, e `reverse` e filtros de
biblioteca são ignorados no catálogo.

Sugestões:

```
GET /v1/search/autocomplete?query=<texto>&limit=<n>&countryCode=<BR>
```

Não existe `/search/top` (404). O topo é calculado localmente.

## 2. Normalização

- NFKD, remove marcas combinantes, minúsculas e `trim`.
- `bjork` encontra `Björk`; `BOB` encontra `bob`.

## 3. Ranking

Cada candidato recebe uma classe léxica, nunca ultrapassada por popularidade:

```
exato             100000
prefixo            10000  (consulta com 2+ caracteres)
todas as palavras   1000
substring            100
nenhum                 0
```

O título e cada parte do subtítulo (separadas por `—`) são testados; vale a
maior classe. Dentro da classe somam:

```
popularidade * 0,5  (0 a 50)
peso do tipo: artista 8, álbum 4, faixa 2, playlist 0
```

`top` é o maior score com classe ≥ substring (100). Empate resolve pelo peso
do tipo. “ear” exato vence “Earth, Wind & Fire” prefixo, mesmo com popularidade
menor.

## 4. Campos extraídos

| Tipo | Título | Subtítulo | ID |
| --- | --- | --- | --- |
| track | `title` | artista — álbum | `id` |
| album | `title` | artista | `id` |
| artist | `name` | `artist` | `id` |
| playlist | `title` | vazio | `uuid` |

## 5. Correção

Quando `top` é vazio:

1. consulta `search/autocomplete` e usa o primeiro título;
2. se vazio, calcula Levenshtein contra títulos/subtítulos retornados;
3. aceita razão ≤ 0,35 e imprime `did you mean: <texto>`.

## 6. CLI

```
talune search "bob dylan" --limit 3
talune suggest "bob" --limit 4
```

Saída do `search`: linha `top`, depois seções `tracks`, `albums`, `artists`,
`playlists` com `mostrados/total`.

## 7. Testes

- artista vence para nome exato;
- faixa vence para título de música;
- acento é ignorado;
- consulta sem relação não gera topo;
- autocomplete por tipo;
- correção por edição.

## 8. Busca na biblioteca (protocolo v1.9)

`Library::search(&SearchRequest)` consulta `favorites`, `downloads` e
`play_history` e devolve `talune_api::SearchResults`.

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

- `query` vazia devolve resultado vazio; navegar sem texto é papel de
  `library.query`.
- `types` vazio significa os quatro tipos; `tracks`, `albums`, `artists` e
  `playlists` restringem `entity_type`. Valor desconhecido é ignorado.
- `limit` fora de 1..100 devolve `QueryError::InvalidLimit`.
- `total_*` conta antes do `limit`; `limit` corta cada seção.
- `top` e o score lexical vêm de `talune_api::SearchEntry::score`: NFKD sem
  acento, caixa baixa, classe exata/prefixo/palavras/substring. Popularidade é
  0 no banco local.
- `SearchResults::from_entries` calcula totais, `top` e o corte por seção.
- `image_id` da busca na biblioteca sai normalizado como na listagem
  ([library.md](library.md) §2.1): o cru do banco (traço) vira barra, o ticket
  `t:` passa validado por `image_limits::is_ticket` e só o que
  `image_limits::is_template_id` aceita permanece, então `image.get` resolve
  sem normalização na UI.

### 8.1 Filtros

`SearchFilter { downloaded, hires, label, artist_id }`, combinados com E e
aplicados no SQL:

- `downloaded`: faixa por `downloads.track_id`; álbum ou artista por faixa
  favoritada e baixada do álbum/artista; playlist não tem mapa e devolve vazio.
- `hires`: `favorites.audio_quality = 'HI_RES_LOSSLESS'`.
- `label`: igualdade em `favorites.label`.
- `artist_id`: `favorites.artist_id`, ou o próprio artista quando o tipo é
  `artist`.
- `genre` não existe no schema; o contrato aceita e a biblioteca ignora.

### 8.2 Ordenação

| `sort` | Chave |
| --- | --- |
| `relevance` | score lexical, depois título |
| `added` | `created_ms` decrescente |
| `updated` | `synced_at` decrescente |
| `alphabetical` | `title` sem caixa |
| `release` | `release_date` decrescente, vazio por último |
| `artist` | `subtitle` (nome do artista) ou `title`, depois título |
| `label` | `label`, vazio por último |
| `random` | FNV-1a de `seed`, tipo e id |
| `listen` | `MAX(play_history.played_at)` decrescente, nunca tocado por último |

`reverse` inverte o comparador inteiro. Empate resolve por título sem caixa e
id, então a ordem é estável. `random` usa o id do request como seed no engine;
a mesma request reproduz a mesma ordem. Só faixa tem histórico; álbum, artista
e playlist ficam sem chave em `listen` e ordenam por título.

## 9. Limitações

- Sem paginação além do `limit` por tipo.
- Sem filtro por gênero (API não expõe).
- Correção só local; a TIDAL não devolve `queryCorrection` no v1.
- Sugestões dependem de rede a cada tecla; a UI deve aplicar debounce.
- Busca local carrega o conjunto filtrado e ordena em Rust; bibliotecas muito
  grandes ainda não têm índice de busca.
