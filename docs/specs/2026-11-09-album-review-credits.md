# Review e créditos de álbum (album-review-credits)

Data: 2026-11-09. Branch: `docs/specs-fase-10`. Repo: `talune-core`.
Contrato atual: wire 1.22. Skill: `spec-driven-development`.

## 1. Problema

`catalog.album` devolve item + faixas (`crates/talune-api/src/catalog.rs:562-620`).
Faltam o texto/review do álbum e os créditos por faixa. O produto precisa
exibir "sobre o álbum" e "quem fez cada faixa" sem que o cliente interprete
JSON do engine (R2).

## 2. Endpoints TIDAL (v1/v2) com evidência

| Necessidade | Endpoint | Evidência |
| --- | --- | --- |
| Review | `GET v1 albums/{id}/review` → `{source, lastUpdated, text}` (ex. `source: "TiVo"`), 404 quando não há | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:2573-2584`; `docs/_reference/tidal-api.md:201` (texto ~2000 caracteres, mesmo markup da bio; review pode conter `[` solto antes de link) |
| Créditos do lançamento | `GET v1 albums/{id}/credits` → vetor de `{type, contributors: [{name, id?}]}` | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:2586-2613`; `docs/_reference/tidal-api.md:202` (nomes de papel como o TIDAL guarda, ex. `AdditionalProducer`; `id` só quando o TIDAL tem artista) |
| Créditos por faixa | `GET v1 albums/{id}/items/credits?limit=&offset=` → envelope `{items: [{type, item: <track>, credits: [...]}]}` paginado | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:2615-2627`; `docs/_reference/tidal-api.md:202` (cada `item` é faixa completa, com artistas e `explicit`) |
| Crédito de faixa avulsa | `GET v1 tracks/{id}/credits?includeContributors=true` | `docs/_reference/tidal-api.md:198` |
| Créditos de vídeo | `GET v1 videos/{id}/credits` responde `[]` real sem forma confirmada | `docs/_reference/tidal-api.md:217` — sem uso até haver dado |

## 3. Mudança de contrato proposta (MINOR, wire 1.19, sem bump nesta spec)

Novo método `catalog.albumCredits { id }` com resultado:

```json
{
  "review": { "source": "TiVo", "text": "..." },
  "roles": [{ "role": "Producer", "contributors": [{ "name": "...", "artist_id": "123" }] }],
  "tracks": [{ "track_id": 1, "roles": [{ "role": "...", "contributors": [...] }] }]
}
```

Tudo opcional exceto o objeto; `review` ausente quando 404; `artist_id`
omitido quando o TIDAL não tem artista para o nome. Nomes de papel são
código string extensível (sem enum fechado). Método novo = aditivo; cliente
antigo nunca chama.

Alternativa rejeitada: enfiar review em `CatalogItem.description` e créditos
em seções genéricas — a UI precisaria inferir estrutura (viola R2).

## 4. Regra no core

- Review: mesmo tratamento da bio (`clean_description`, teto 2000); 404 =
  `review` ausente, sem erro.
- Créditos: `albums/{id}/credits` + `items/credits` paginado de 100 em 100
  com teto de 1000 faixas (mesma regra da referência,
  `mod.rs:2595-2604`); `item` da resposta reaproveitado para validar
  `track_id`, sem segunda leitura.
- Papel desconhecido preservado como string (nunca erro, nunca tradução no
  core; i18n é do cliente).
- `catalog.album` (detalhe) não muda; créditos ficam no método próprio para
  não pesar o detalhe.

## 5. Fixtures e testes

- Fixture `album-credits`: `credits` com 3 papéis (um sem `id`), review TiVo
  com `[wimpLink]`, `items/credits` com 2 faixas e envelope paginado.
- Testes: review 404 → ausente; markup removido; teto de 1000; papel
  preservado verbatim; `track_id` inconsistente descartado sem falhar.
- Teste de dispatch: método com catálogo falso; `invalid_request` para `id`
  vazio.

## 6. Riscos/ToS

- Texto TiVo é conteúdo licenciado de terceiro: exibir com fonte
  (`review.source`) e sem cache além do TTL da página; sem redistribuição
  em fixture real (fixtures sintéticas).
- Leitura autenticada; guest (`client_secret` sem sessão) só lê o que o
  catálogo guest alcança — 401 vira `unauthorized`, sem fallback silencioso.

## 7. WIP

- Créditos de vídeo (endpoint existe, dado nunca visto com conteúdo).
- `tracks/{id}/credits` avulso no `track` (método cobre só álbum nesta fatia).
- Link de contribuidor para artista sem `id` (sem destino; UI mostra texto).

## 8. Implementado (wire 1.19)

`catalog.albumCredits { id }` no core e no despacho. Review lido de
`albums/{id}/review`; 404 vira `review` ausente. Texto passa por
`clean_description` (teto de 2000, `<...>` e `[wimpLink ...]` removidos, `[`
solto preservado); `source` ausente cai em `TIDAL`. Créditos do lançamento vêm
de `albums/{id}/credits`; os de faixa, de `albums/{id}/items/credits` paginado
de 100 em 100 com teto de 1000 faixas. `type: "video"` e `item.id` não numérico
são descartados; papel desconhecido é preservado verbatim. Álbum inexistente
responde `not_found`; `id` vazio ou não numérico, `invalid_request` no
despacho. Título de faixa não cruza: o contrato só carrega `track_id` e
papéis.
