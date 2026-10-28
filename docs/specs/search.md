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

## 8. Limitações

- Sem paginação além do `limit` por tipo.
- Sem filtro por gênero (API não expõe).
- Correção só local; a TIDAL não devolve `queryCorrection` no v1.
- Sugestões dependem de rede a cada tecla; a UI deve aplicar debounce.
