# Coleção de mixes e rádios (colecao-mixes)

Data: 2026-11-09. Branch: `docs/specs-fase-10`. Repo: `talune-core`.
Contrato atual: wire 1.22. Skill: `spec-driven-development`.

## 1. Problema

A home personalizada expõe os mixes do usuário quando `pages/for_you` responde,
mas a página "Mixes e rádios" não existe no contrato. O cliente só consegue
montar essa tela filtrando a home ou pedindo seções soltas por `catalog.more`.
Filtrar no cliente viola a regra dura de camada (R1/R2): a UI não decide qual
seção é mix, nem inventa a lista quando a home muda.

A fonte já é conhecida e normalizada no core: `pages/my_collection_my_mixes`,
com módulos `MIX_LIST`, e a normalização existente
(`personalized_from_pages`/`normalize_v1_page_with_title`) já produz seções
`mix_list` com item `playlist`/`subtype=mix` e capa em ticket `t:`.

## 2. Endpoints TIDAL com evidência

| Necessidade | Endpoint | Evidência |
| --- | --- | --- |
| Mixes do usuário (lista) | `GET pages/my_collection_my_mixes?countryCode=&deviceType=BROWSER&locale=` | `labs/refs/from-nibly__tidal-forces/src/api.rs:465-472` |
| Forma da página | `MIX_LIST` com `pagedList.items` (My Mix 1..N, Daily/Discovery/New Arrivals, mixes de artista) mais mixes favoritos | `labs/refs/CIoudGuy__tidalfast/docs/_reference/tidal-api.md:322` |
| Página de continuação | `GET <pagedList.dataApiPath>?countryCode=&deviceType=&locale=&limit=&offset=` | `labs/refs/CIoudGuy__tidalfast/docs/_reference/tidal-api.md:315-318` |
| Rádios salvos | sem entidade salva: `tracks/{id}/radio` e `artists/{id}/radio` são gerados sob demanda | `docs/specs/2026-11-09-collection-extra.md` §2; `crates/talune-api/src/v1.rs` |
| Capa de mix | URL assinada vira ticket `t:` pelo mesmo `image_ticket.rs` | `docs/specs/2026-11-01-mix-covers.md`; `docs/specs/2026-11-08-media-content.md` §13.3 |

Conclusão explícita: `pages/my_collection_my_mixes` entrega **mixes pessoais e
mixes favoritos**, não rádios. Rádio não é entidade de coleção no TIDAL; nenhuma
seção de rádio é inventada nesta fatia. O título "Mixes e rádios" fica como
rótulo de tela no cliente, sem prometer conteúdo que a fonte não tem.

## 3. Mudança de contrato proposta (MINOR, wire 1.21, sem bump nesta spec)

- Método novo `collection.mixes { limit?, cursor? }`.
  - `limit` 1 a 100, padrão 20 (mesmo de `collection.saveLater`).
  - `cursor` opaco, vindo de `CatalogSection.next_cursor`; continua a página do
    módulo, com a mesma regra de `catalog.more`.
  - Params reaproveitam `SaveLaterListParams`: a forma é idêntica e um tipo
    duplicado só criaria divergência. Nenhum campo novo.
- Resultado reaproveita `CatalogPage`: uma seção `mix_list` por módulo da
  página, com `items`, `layout`, `total` e `next_cursor` já existentes. Nenhum
  tipo novo no payload.
  - Cada item é `CatalogItem` de tipo `playlist` com `subtype: "mix"` e
    `image_id` opaco (id público ou ticket `t:`). A UI abre o mix por
    `catalog.playlist`.
  - Só seções `mix_list` entram; módulos de outro tipo na mesma página ficam
    fora, para a tela não receber playlist/álbum avulso.
  - Sem cursor, `sections` pode vir vazio: página sem mixes não é erro.
- Capability nova `collection.mixes`, anunciada quando o core tem fonte de
  catálogo (o `Catalog` injetado). Sem a capability, o cliente não mostra a
  tela.
- Sem sessão de usuário: `unauthorized` ("sessão necessária"), antes de qualquer
  chamada de rede, igual aos demais métodos de coleção. Guest não recebe mixes
  pessoais; `token()` de guest não serve aqui.

## 4. Regra no core

- Fonte única: `pages/my_collection_my_mixes`, devices `BROWSER` e `DESKTOP`,
  com `countryCode`/`locale` do contexto. Primeiro device que responder vence;
  `404` tenta o próximo; erro que não é `404` propaga.
- Normalização é a existente, sem cópia: `normalize_v1_page_with_title` com
  título padrão "Seus mixes", seguida de filtro `kind == section_kinds::MIX_LIST`.
- Capa é a de `mix_image`: id público quando houver, URL assinada vira ticket
  pelo `image_ticket::ticket_for`. Nenhuma URL assinada cruza o fio, o log, o
  erro ou a fixture.
- `cursor` decodificado precisa ter `path` em `pages/data/`, `detail` ausente e
  `kind == "mix_list"`; qualquer outro cursor é `invalid_request`. A página de
  continuação é servida pelo mesmo caminho de `catalog.more` (`map_items("MIX")`).
- `limit` fora de 1..100 é `invalid_request`, validado no despacho antes da
  rede.
- TTL igual ao da home (300 s) e molde de imagem de playlist, como o detalhe do
  mix.

## 5. Fixtures e testes

- Fixtures do protocolo: `requests/collection.mixes.json` e
  `responses/collection.mixes.json`, com seção `mix_list`, item `playlist` com
  `subtype: mix` e `image_id` no formato `t:`.
- `FakeDaemon`: exige sessão, pagina em `cur-mixes-2`, valida `limit` e cursor.
- `talune-api`, com fetcher local sem TIDAL: página com `MIX_LIST` + módulo de
  outro tipo (filtrado), página vazia, capa assinada virando ticket, cursor
  seguindo para `pages/data/...`, sem sessão (`unauthorized`), limite e cursor
  inválidos.
- `talune-engine-dispatch`: roteia `collection.mixes` pelo catálogo, valida
  parâmetros localmente, anuncia `collection.mixes` só com `Catalog` presente e
  responde `unsupported_method` sem ele.
- Teste de fixture sem segredo: nenhum `token=`, `signature`, `x-amz`, `bearer`,
  `jwt` ou `expires=`.

## 6. Riscos

- A forma da 2ª página de `dataApiPath` para mix não foi medida fora do que
  `catalog.more` já cobre; cursor inválido ou página sem `dataApiPath` apenas
  deixa de ter `next_cursor`, sem erro.
- Módulos lazy (`pagedList.items` vazio com `dataApiPath`) seguem a limitação da
  normalização atual da home: não são preenchidos nesta fatia.
- Mix de vídeo, se aparecer no `MIX_LIST`, entra como `playlist`/`mix`; a tela
  decide o selo. Nenhum campo novo.
- A capability não promete sessão: o método existe, mas responde `unauthorized`
  enquanto não houver usuário logado.

## 7. Fora de escopo

- Rádios salvos ou lista de rádios: sem entidade no TIDAL.
- Salvar/remover mix no servidor: `library.save`/`library.remove` já cobrem mix.
- Detalhe do mix: `catalog.playlist` com `subtype=mix` já resolve.

## 8. Estado no core (2026-11-09)

Implementado em `talune-api` (`Catalog::mixes`) e no despacho
(`talune-engine-dispatch`), com a capability `collection.mixes` anunciada
quando há `Catalog` e `unauthorized` sem sessão de usuário. Rádio não entra
porque a página não traz rádio. Wire 1.22, crate `0.20.0`; tag é do dono.
