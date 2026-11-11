# Enriquecimento de artista (artist-enrichment)

Data: 2026-11-09. Branch: `docs/specs-fase-10`. Repo: `talune-core`.
Contrato atual: wire 1.22 (`talune-protocol` 0.20.0). Skill: `spec-driven-development`.

## 1. Problema

`catalog.artist` devolve hoje item + `top_tracks`, `albums`, `singles`,
`compilations` (`crates/talune-api/src/catalog.rs:493-560`). Falta o que a
página de artista precisa: artistas relacionados, seguir/deixar de seguir,
bio completa, imagens extras para hero e lançamento recente destacado. O core
já ordena álbuns por `release_date` (`catalog.rs:525-550`); o destaque de
lançamento recente é derivação, não endpoint novo.

## 2. Endpoints TIDAL (v1/v2) com evidência

| Necessidade | Endpoint | Evidência |
| --- | --- | --- |
| Bio | `GET v1 artists/{id}/bio` → `{source, lastUpdated, text}` com markup `[wimpLink]`, 404 quando não há | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:2563-2571`; `labs/refs/CIoudGuy__tidalfast/docs/_reference/tidal-api.md:203` |
| Relacionados | `GET openapi v2 artists/{id}/relationships/similarArtists?include=similarArtists,similarArtists.profileArt` com `page[cursor]`, 20 por página | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:2671-2702`; `docs/_reference/tidal-api.md:209` (ordem bate com o módulo `ARTIST_SIMILAR_ARTISTS` da página; o v1 `artists/{id}/similar` devolve lista diferente e o app oficial 2.47.0 não chama mais) |
| Seguir | `POST v1 users/{id}/favorites/artists` corpo `artistIds=` (plural primeiro, cai para `artistId=` em 400) | `docs/_reference/tidal-api.md:240-242`; `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:1229-1254` |
| Deixar de seguir | `DELETE v1 users/{id}/favorites/artists/{artistId}` | `docs/_reference/tidal-api.md:246-249` |
| Estado seguido | `GET v1 users/{id}/favorites/ids` → `{ARTIST:[...]}`; ou lista `favorites/artists` com `order`/`orderDirection` | `docs/_reference/tidal-api.md:232-237`; `labs/refs/CIoudGuy__tidalfast/src/api/tidal/mod.rs:1224-1227` |
| Top + álbuns | já usados pelo core (`toptracks`, `albums?filter=`) | `crates/talune-api/src/v1.rs:311-321`; `docs/_reference/tidal-api.md:204-206` |
| Prateleiras oficiais | `GET v2 artist/<MODULE>/view-all?artistId=` (`ARTIST_ALBUMS`, `ARTIST_TOP_SINGLES`, `ARTIST_APPEARS_ON`...) | `docs/_reference/tidal-api.md:206` |
| Imagens extras | não há endpoint de galeria; artista tem só `picture` + `selectedAlbumCoverFallback` | `docs/_reference/tidal-api.md:616-634` (tabela de tamanhos); core já usa os dois em `catalog.rs:1354-1361` |

Hero: sem fonte real de imagens extras. Hero usa `picture` (quadrada
160/320/480/750) + fallback; mosaico com capas de álbuns é composição do
cliente sobre itens que o core já devolve.

## 3. Mudança de contrato proposta (MINOR, wire 1.19, sem bump nesta spec)

Só campo/método/capability opcional; códigos string extensíveis:

- `CatalogItem.saved?: bool` — estado seguido/favoritado resolvido no core
  (vale para artista, álbum, playlist, faixa; R2: a UI não infere).
- `catalog.artist` passa a emitir seções `similar_artists` (a constante já
  existe em `section_kinds`, `talune-protocol/src/lib.rs:731`) e
  `latest_release` (novo kind string; cliente antigo ignora por ser campo
  opaco de `CatalogSection.kind`).
- Novos métodos `library.save { kind, id }` e `library.remove { kind, id }`
  (`kind` em `artist|album|playlist|track|video`, string extensível),
  capability nova `library.write` (string em `capabilities`, sem quebrar
  `Hello` antigo).
- `catalog.artist` item de artista ganha `description` completa (campo já
  existe; hoje vem truncada em 2000 caracteres — teto mantido).

Sem campo removido, sem semântica alterada. Tag e bump pelo dono após
aprovação.

## 4. Regra no core

- Bio: `artists/{id}/bio` lido no detalhe de artista; markup `[wimpLink]`
  convertido para texto como `clean_description` já faz; 404 = sem bio, sem
  erro. Fonte `source` vai para `subtitle` do item? Não: `description` leva
  o texto; fonte (ex. TiVo) é prefixo de uma linha? Decisão: fonte descartada
  da wire, registrada em log de diagnóstico sem PII. Regra no core (R1/R6).
- Relacionados: openapi `similarArtists`, até 50 (3 páginas), mapeados para
  `CatalogItem` de artista; falha honesta = seção omitida, nunca inventada.
- `latest_release`: primeiro álbum da lista já ordenada por `release_date`
  vira seção de 1 item; sem álbum, seção omitida.
- `saved`: resolvido por `favorites/ids` uma vez por sessão de catálogo e
  espelhado no SQLite (`favorites`); escrita = API primeiro, SQLite depois
  (mesma ordem do sync em `docs/specs/library.md` §3).
- Ordenação e dedupe existentes mantidos.

## 5. Fixtures e testes

- Fixture `catalog-artist-enriched`: bio com `[wimpLink artistId=""]`,
  similarArtists com 2 páginas + `next_cursor`, `favorites/ids` com artista
  presente/ausente.
- Testes: parse da bio (markup removido, 404 = `None`), paginação de
  similares com teto de 50, `saved` verdadeiro/falso, seção
  `latest_release` com lista vazia omitida, save com fallback
  plural→singular em 400, remove idempotente.
- Teste de dispatch: `library.save`/`library.remove` com `FileLibrary` +
  cliente falso; `unsupported_method` sem capability `library.write`.

## 6. Riscos/ToS

- Escopo `w_usr` exigido para escrita; guest responde `unauthorized`, sem
  simulação (R8).
- `similarArtists` exige token com escopo de sessão; medido com token de
  sessão comum, sem escopo extra (`docs/_reference/tidal-api.md:209`).
- Nenhum segredo em fixture; ids numéricos públicos de exemplo.

## 7. WIP

- Prateleiras v2 `view-all` (`ARTIST_APPEARS_ON` com 327 itens): leitura
  completa é N+1 caro; fica WIP até paginação por `catalog.more` cobrir
  cursor de view-all.
- Mosaico de hero no cliente (composição, fora do core).
- Contagem de seguidores: openapi `artists/{id}` (`numberOfFollowers`) não
  medida nesta máquina; WIP até captura real.

## 8. Implementado (wire 1.19)

`catalog.artist` passa a emitir `latest_release`, `videos` e
`similar_artists`, além das seções existentes. Ordem: `latest_release`,
`top_tracks`, `albums`, `singles`, `compilations`, `videos`,
`similar_artists`.

- `latest_release`: derivado da seção `albums` já ordenada por `release_date`.
  Entra só o primeiro álbum com data entre o mesmo dia do ano anterior e hoje
  (UTC); lançamento futuro e data inválida não entram. A seção tem 1 item e é
  omitida quando nenhum álbum é recente. O limiar (`LATEST_RELEASE_YEARS = 1`)
  mora no core.
- `similar_artists`: openapi
  `artists/{id}/relationships/similarArtists?include=similarArtists,similarArtists.profileArt`,
  no máximo 3 páginas de 20 e teto de 50 itens, dedupe por `(type, id)`. Falha
  de fonte omite a seção; nunca inventa artista. Foto vem do `profileArt`
  incluído.
- `videos`: `artists/{id}/videos` com `limit` da página, item `video` e grade.
  Falha ou lista vazia omite a seção.
- `saved` e `library.save`/`library.remove` não entram nesta fatia.
