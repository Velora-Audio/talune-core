# Feeds guest e origem do feed uploads (guest-feeds)

Data: 2026-11-09. Branch: `docs/specs-fase-10`. Repo: `talune-core`.
Contrato atual: wire 1.18. Base: `docs/specs/2026-10-31-catalog-guest.md`,
`docs/specs/2026-11-07-home-feed.md`. Skill: `spec-driven-development`.

## 1. Problema

Home sem login funciona via `client_credentials` em memória
(`crates/talune-api/src/catalog.rs:331-366`), mas só sobre endpoints v1
legados (`pages/home`). O app oficial organiza a home em abas For you /
Staff Picks / Uploads sobre o feed v2 (`home/feed/static|editorial|uploads`),
e hoje `feed: uploads` responde `invalid_request` sem fonte
(`catalog.rs:374-376`; `2026-11-07-home-feed.md` §2.3). Falta decidir: a home
guest usa o v2? E o feed `uploads` tem fonte real?

## 2. Endpoints TIDAL (v1/v2) com evidência

| Necessidade | Endpoint | Evidência |
| --- | --- | --- |
| Feed v2 (logado) | `GET tidal.com/v2/home/feed/static?countryCode=&locale=&limit=&deviceType=BROWSER&platform=WEB&timeOffset=` + header `x-tidal-client-version` | `labs/refs/CIoudGuy__tidalfast/docs/_reference/tidal-api.md:337` (paginado por `page.cursor`; variante `phone` exige cursor) |
| Abas | mesmos parâmetros em `home/feed/editorial` e `home/feed/uploads`; `header.vibes.items` lista `{name, type: STATIC\|EDITORIAL\|UPLOADS}` | `docs/_reference/tidal-api.md:356` |
| Comportamento de cliente | `pages/home` como legado, v2 como primário com fallback para v1 quando o feed falha ou vem vazio | `docs/_reference/tidal-api.md:345` (python-tidal usa v2 por padrão, `pages/home` só com `use_legacy_endpoint`) |
| Módulos v2 | `SHORTCUT_LIST`, `HORIZONTAL_LIST`, `COMPACT_GRID_CARD`, `MAGAZINE`; uploads com `upload: true`, `spotlighted`, `payToStream` + `priceCode` | `docs/_reference/tidal-api.md:355-356` |
| Uploads do usuário | openapi `albums?filter[owners.id]=...&include=...` (requer login + flag `creator-content-uploader`) | `docs/_reference/tidal-api.md:379-390` |
| Guest v1 (vigente) | `pages/home` sem sessão via `client_credentials` | `2026-10-31-catalog-guest.md` §2-3 |

Sem evidência: `home/feed/*` com token `client_credentials` (não medido em
nenhuma fonte lida). Aba Uploads sem login perde o sentido (uploads de
compra são catálogo; uploads do usuário exigem login).

## 3. Mudança de contrato proposta (MINOR, wire 1.19, sem bump nesta spec)

- `CatalogPage.feeds?: string[]` — abas anunciadas pelo servidor
  (`vibes`), para a UI desenhar sem inferir (R2). Ausente = cliente mostra
  só o feed atual.
- Sem mudança em `CatalogHomeParams.feed`: valores continuam
  `for_you|editorial|uploads` + string extensível; desconhecido segue
  `invalid_request`.
- `COMPACT_GRID_CARD` → `layout: "compact"` já previsto; adicionar
  `SHORTCUT_LIST` → `layout: "shortcut"` (a constante `shortcut` já existe
  em `section_layouts`, `talune-protocol/src/lib.rs:722-738`).

## 4. Regra no core

- Ordem de fonte logada: v2 `home/feed/{static,editorial,uploads}` primeiro;
  feed vazio ou falho (rede/4xx não-autorizado) → fallback v1 vigente
  (`pages/for_you`, `pages/staff_picks`, `pages/home`); 401 de sessão
  continua `unauthorized`, 429 continua `rate_limited` (sem mascarar erro
  de auth/throttle como "sem fonte").
- `uploads` logado lê `home/feed/uploads`; módulo `MAGAZINE`/promo com
  `CATEGORY_PAGES` vira seção genérica sem ação de abrir (cliente trata
  tipo desconhecido sem abrir, convenção vigente).
- Guest: mantém v1; tenta v2 somente atrás de medição real (WIP §7). Sem
  `client_secret`, sem guest: `unauthorized` (regra vigente, sem mudança).
- Dedupe por seção e teto de 24 mantidos; módulos v2 desconhecidos são
  omitidos, nunca erro (mesma regra das páginas v1).
- Entidade `upload: true` vira `CatalogItem.subtype = "upload"` (string
  extensível; UI decide selo/ação, core só tipa).

## 5. Fixtures e testes

- Fixtures: `home-feed-v2` (static com `SHORTCUT_LIST` + `vibes` de 3 abas),
  `home-feed-uploads` (item `upload: true` + `payToStream`), feed vazio com
  fallback v1, `uploads` guest sem segredo → `unauthorized`.
- Testes: parse de `vibes` → `feeds`, `SHORTCUT_LIST` → `shortcut`, fallback
  v2→v1 sem engolir 401/429, `subtype "upload"`, teto e dedupe inalterados.

## 6. Riscos/ToS

- v2 exige `x-tidal-client-version` e UA realista
  (`docs/_reference/tidal-api.md:640-645`); sem eles, 400 conta como "sem
  fonte" e cai no v1 — comportamento honesto, não erro forjado.
- Timezone: `timeOffset` é o UTC local (`+02:00`); enviar o do SO.
- Nenhum token em fixture; cursor v2 opaco tratado como o cursor v1
  (teto 2048).

## 7. WIP

- `home/feed/*` com `client_credentials`: WIP até medição real; se recusar,
  guest segue v1 permanentemente (documentar, sem simular abas).
- Aba Uploads guest: sem sentido sem login; guest omite a aba (sem `feeds`
  com `uploads`), sem erro.
- Uploads do usuário na home logada (`filter[owners.id]`): leitura futura,
  nunca escrita nesta spec.

## 8. Implementado (wire 1.19)

- `CatalogPage.feeds` é preenchido a partir de `header.vibes.items` quando a
  resposta traz o cabeçalho; `STATIC` vira `for_you`, `EDITORIAL` vira
  `editorial`, `UPLOADS` vira `uploads` e tipo desconhecido é omitido, sem
  duplicata.
- Sem `vibes`, o core anuncia `for_you` e `editorial`, as duas abas que o
  caminho v1 vigente atende sem login. `uploads` não é anunciado para guest
  nem para usuário enquanto não houver fonte v1; `catalog.home` com
  `feed: "uploads"` segue `invalid_request`, sem simular aba vazia.
- `catalog.explore` foi entregue sem feed v2; a home guest continua no v1.
  O v2 `home/feed/*` com `client_credentials` segue WIP.
