# Feed de novidades de quem o usuário segue (feed-por-atividade)

Data: 2026-11-10. Repo: `talune-core`. Contrato: wire 1.22, crate
`talune-protocol` 0.20.0. Skill: `spec-driven-development`.

## 1. Problema

O produto tem duas fronteiras de descoberta: o Explorar mostra o catálogo que o
usuário ainda não conhece; o Feed mostra só o que mudou em quem ele já segue.
Sem um método próprio, a tela Feed teria que filtrar atividade bruta ou
reaproveitar `catalog.home`, que mistura recomendação e catálogo público. As
duas coisas violam a regra dura de camada (R1/R2): a UI não decide o que é
novidade de artista seguido.

A origem do Feed é `v2/feed/activities`, que devolve atividades de lançamento e
de mix com o selo de visto e o total de não vistos. A forma é tolerante: uma
atividade de tipo desconhecido ou sem payload reconhecível é pulada, nunca
falha a página.

## 2. Endpoint com evidência

| Necessidade | Endpoint | Evidência |
| --- | --- | --- |
| Atividades do feed | `GET v2/feed/activities?deviceType=BROWSER&locale=` | `labs/refs/CIoudGuy__tidalfast/src/api/tidal/feed.rs` (leitura, licença MIT) |
| Atividade de lançamento | `followableActivity.activityType = NEW_ALBUM_RELEASE`, `occurredAt` e `album` v1 | mesmo ref; `album.type` é `ALBUM`, `SINGLE` ou `EP` |
| Atividade de mix | `followableActivity.activityType = NEW_HISTORY_MIX`, `occurredAt` e `historyMix` v1 | mesmo ref; `historyMix` tem `id`, `title`, `subTitle` e `images` |
| Selo e total | `seen` na atividade e `stats.totalNotSeenActivities` | mesmo ref |

Conclusão explícita: a origem entrega lançamento de álbum, single e EP e mix
novo. Não há atividade de catálogo público aqui; recomendação continua no
Explorar. Também não há token de página: o core corta em `limit`.

## 3. Contrato (wire 1.22)

- Método novo `collection.feed { limit? }`.
  - `limit` 1 a 100, padrão 20 (`catalog_limits::DEFAULT`).
  - Sem `cursor`: a origem devolve a lista inteira e não expõe página.
- Resultado `CollectionFeedResult { entries, unseen_total }`.
  - `CollectionFeedEntry { occurred_at, seen, item }`, com `occurred_at` em
    `YYYY-MM-DD` e `item` reaproveitando `CatalogItem`.
  - Lançamento: `type: "album"` e `subtype` `album`/`single`/`ep`/
    `compilation`, com capa, artistas, data e contagem que a origem deu.
  - Mix: `type: "playlist"`, `subtype: "mix"` e capa em ticket `t:` quando a
    origem assina a URL.
  - `unseen_total` vem de `stats.totalNotSeenActivities`; sem o stat, é a
    contagem de entradas devolvidas com `seen: false`.
  - `images` é o molde quadrado (`ImageTemplate`) para a capa dos itens; sem ele
    a UI usa o placeholder.
- Capability `collection.feed`, anunciada quando há `Catalog` no despacho. A
  capability não promete sessão: sem usuário logado o método responde
  `unauthorized`.
- Erros: `limit` fora de 1..100 é `invalid_request`, antes da rede. Sem sessão
  de usuário: `unauthorized`. Falha de origem segue o mapa de `CatalogError`.

## 4. Regra no core

- Fonte única `feed/activities` na base openapi (`v2`), com `deviceType=BROWSER`
  e o locale do contexto. O texto do wire não leva URL assinada.
- A normalização é tolerante e fica no `talune-api`:
  - `activities` ausente ou que não é lista vira lista vazia;
  - atividade sem `followableActivity`, sem tipo conhecido, sem payload do tipo
    ou sem data válida é pulada;
  - `seen` ausente conta como visto, para não marcar novidade falsa;
  - entrada é cortada em `limit` só depois de contar o total de não vistos,
    para o selo do cabeçalho não depender do tamanho da página.
- O item reaproveita `item_from_v1("ALBUM", ...)` e `item_from_v1("MIX", ...)`,
  incluindo `album_subtype` e `mix_image` (ticket). Nenhum tipo de item novo.
- O despacho valida `limit` localmente, roteia `collection.feed` para o
  catálogo e serializa `CollectionFeedResult`; `CatalogPage` não é usado porque
  o resultado não é página de seção.

## 5. Fixtures e testes

- Protocolo: `requests/collection.feed.json`, `responses/collection.feed.json`
  e `tests/collection_feed.rs`.
- `talune-api`, com servidor local e session de teste (sem TIDAL):
  tipos conhecidos, tipo desconhecido pulado, payload sem parse pulado, data
  inválida pulada, `seen`/`unseen`, `stats` ausente contando entradas, corte em
  `limit` depois da contagem, resposta vazia, sem sessão (`unauthorized` antes
  da rede), limite inválido e query `deviceType`/`locale`.
- `talune-engine-dispatch`: roteia `collection.feed`, valida `limit`
  localmente, anuncia a capability só com `Catalog` e responde
  `unsupported_method` sem ele.

## 6. Riscos

- A forma de `v2/feed/activities` fora dos dois tipos conhecidos não foi
  medida; tipo novo é pulado até ter spec, sem quebrar a página.
- O stat de não vistos pode ser maior que a lista devolvida; é o total do
  servidor, não a contagem da página.
- Atividade sem data não entra, porque o agrupamento mensal depende dela; a
  página continua válida.
- Não há paginação; `limit` alto pode cortar novidades antigas. O cliente pede
  um teto explícito e não pagina.

## 7. Fora de escopo

- Recomendação, gênero, humor e catálogo público: continuam no Explorar.
- Marcar atividade como vista: a origem não expõe escrita e o contrato não tem
  método.
- Notificações e push do Feed: não há contrato.
- Agrupamento por mês no contrato: o core entrega a data; a tela agrupa.

## 8. Estado no core (2026-11-10)

Implementado em `talune-api` (`Catalog::feed`) e no despacho
(`talune-engine-dispatch`), com a capability `collection.feed` anunciada quando
há `Catalog` e `unauthorized` sem sessão de usuário. Wire 1.22, crate
`0.20.0`; tag é do dono.
