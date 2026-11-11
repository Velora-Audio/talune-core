# Leitura de vídeos salvos (videos-salvos-leitura)

Data: 2026-11-10. Branch: nenhuma (spec sem código). Repo: `talune-core`
(cliente em `talune-client`). Contrato atual: wire 1.22. Skills:
`spec-driven-development`, `api-and-interface-design`, `rust`.
Origem: `labs/docs/biblioteca-refs.md` §5 item 1; pendência de
[library.md](library.md) §10.

## 1. Contexto

A pendência registrada diz que o espelho "já grava `video`, mas o leitor não
mapeia a kind". A leitura do código mostra um quadro pior do que "só falta o
leitor":

- **A wire já anuncia a kind.** `library_kinds::VIDEOS` e `item_type("videos")`
  → `video` existem (`talune-protocol/src/lib.rs:686-707`) e
  `library_save_kinds` inclui `video` (`:806-813`).
- **O core rejeita.** `LibraryKind::parse` só conhece 5 kinds
  (`crates/talune-library/src/lib.rs:163-173`). O despacho valida a kind pela
  wire (`engine-dispatch/src/library.rs:73`) e a biblioteca devolve
  `UnknownKind`, que vira `invalid_request` "params inválido" (`:385`).
  `library.query { kind: "videos" }` falha hoje.
- **O espelho só recebe vídeo por `library.save`.** `mark_saved("video", id, true)`
  grava linha mínima com `title = id` e `created_ms = agora`
  (`lib.rs:1079-1094`). O sync nunca busca vídeos (`lib.rs:497`).
  Consequências: vídeo favoritado em outro dispositivo não aparece; vídeo
  removido fora não some; o título fica o id para sempre (nenhum sync o
  sobrescreve).
- **`saved` de vídeo fica errado depois do primeiro sync.** `SavedState.synced`
  é global (`lib.rs:255-265`); depois de qualquer sync, vídeo ausente do
  espelho vira `saved = false`, mesmo favoritado no servidor.
- `library.md` §2 diz que `favorites` "também guarda vídeo favoritado". Só é
  verdade pelo caminho do `library.save` (marcado na revisão do `library.md`).
- Escrita de vídeo no servidor já existe: `POST users/{id}/favorites/videos`
  com `videoIds` (e fallback `videoId`) e `DELETE .../videos/{id}`
  (`talune-api/src/v1.rs:674-718,836`).
- Forma do vídeo v1 conhecida por fixture do catálogo
  (`talune-api/src/catalog.rs:4679`): `id`, `title`, `duration` (s), `imageId`,
  `releaseDate`, `artist{id,name}`, `artists[]`. O mapeamento de item usa
  `["squareImage","imageId","cover"]` para capa (`catalog.rs:1821,1910`).
  `video_cover_id` do `CatalogItem` é capa **animada de álbum**, não miniatura
  de vídeo (`catalog.rs:1573,1798`); não usar.

## 2. Decisão

Ler vídeos salvos do espelho com `library.query { kind: "videos" }`, e
espelhá-los no sync como quinto kind. Nenhuma wire nova na Fatia A.

## 3. Fatia A: cabe na wire 1.22

### 3.1 Core

- `LibraryKind::Videos` (`parse("videos")`, `entity_type = "video"`,
  `item_type = video`). `item_from_row` serve como está: devolve `type: video`,
  `saved: true`, `duration_ms`, `release_date`, `image_id`.
- `sync_kind` ganha `"video"`, depois de `playlist`:
  - `GET users/{id}/favorites/videos?limit=100&offset=&countryCode=`, mesmo
    padrão de `favorite_tracks` (`v1.rs:320-330`); método novo
    `V1Client::favorite_videos`.
  - `entity_id` = `item.id`; `title`; `subtitle` = `artist.name`
    (`subtitle()` hoje devolve vazio fora de `track`/`album`, `lib.rs:1537-1547`);
    capa = `imageId` (`cover_id()` hoje cai em `["cover"]` para kinds fora de
    artist/playlist, `lib.rs:1549-1553`); `duration` em segundos vira
    `duration_ms`; `releaseDate`.
  - Reconciliação igual aos outros kinds: apagar `entity_type = 'video'` com
    `synced_at` antigo.
- **Falha do kind `video` é mole**: erro nesse kind (endpoint, 403/404 por
  conta) é registrado e não invalida o sync dos outros quatro; `last_sync_ms`
  é gravado, vídeos mantêm o estado anterior. Motivo: o endpoint de vídeo não
  deve derrubar a coleção principal. Custo: `saved` de vídeo pode ficar
  defasado até o próximo sync bom.
- `downloaded: true` com `videos` devolve vazio: a cláusula
  `downloaded_clause` não tem ramo para `video` (`lib.rs:1332-1340`). Mantém
  coerente com playlist. Vídeo offline é outro tema.
- Resultado de `library.sync` **não muda** na Fatia A (sem campo `videos`);
  `SyncStats.videos` fica interno (log/CLI).
- **`mixes`**: a kind existe na wire e o core também a rejeita. Até a fatia de
  mixes (§6), devolver `unsupported_capability` ("kind sem fonte no core") em
  vez de `invalid_request`, porque a kind é válida no contrato (R8). Isso vale
  para `videos` até esta spec ser implementada.
- Sem mudança de schema; `favorites` já guarda tudo.

### 3.2 Fixtures obrigatórias (antes de implementar)

- Captura real de `users/{id}/favorites/videos` (página com itens e página
  vazia): o formato do wrapper `{created, item}` **não foi visto** para
  vídeo; a spec assume o mesmo dos demais kinds (evidência indireta:
  `collection-extra` §2 e o ref `CIoudGuy__tidalfast`). Se divergir, a
  decisão de mapeamento acima muda.
- `favorites/ids` com `VIDEO` fica para o incremental
  ([auto-sync](2026-11-10-auto-sync-colecao.md) §5).

### 3.3 Cliente

- `LibraryKind` do TS ganha `videos`; `/library/videos` sai de "Em construção"
  (`talune-client/docs/route.md:35`) e lista por `library_query` (`kind`,
  `limit`, `offset`, `sort`), com paginação por `total`.
- Entrada "Vídeos" aparece quando o core anuncia **`library` e `videos`**
  (R8). Sem as duas, continua oculta/"Em construção".
- Cartão de vídeo e abertura: reutilizar o que a seção `videos` do artista já
  usa; qual componente e rota é isso **não foi verificado**.
- Capa 16:9 e tamanhos: `image_limits` não padroniza vídeo
  (`collection-extra` §4). Sem inventar: se o pipeline de imagem não resolve
  `image_id` de vídeo, o cartão mostra o espaço de capa vazio, como a Coleção
  já faz sem template.
- Contagem do cartão da hub: vem de `library.query.total` ao abrir; contagem
  na hub inteira precisa de `stats.videos` (wire nova, §5).

## 4. Testes

Core (`talune-library` + `talune-engine-dispatch`):

- `query("videos")` devolve itens `type: video` com título, artista,
  duração e capa mapeados; `total` correto; `sort` `added`/`alphabetical`/
  `release`/`artist` não quebram para vídeo.
- `downloaded: true` com `videos` devolve vazio.
- Sync com fixture de vídeos: upsert; vídeo removido no servidor some;
  linha mínima criada por `mark_saved` ganha título real no sync seguinte.
- Falha do endpoint de vídeo mantém os outros kinds e grava `last_sync_ms`.
- `saved_state` inclui vídeo; `saved` de vídeo favoritado fora passa a `true`.
- Despacho: `library.query { kind: "videos" }` não é mais `invalid_request`;
  `{ kind: "mixes" }` devolve `unsupported_capability`; `{ kind: "x" }`
  continua `invalid_request`.

Cliente:

- Rota `/library/videos` chama `library_query` com `kind: "videos"`.
- Sem capability `videos`, a entrada não aparece.
- Estados carregando, erro, vazio e lista, sem dado simulado.

## 5. Pede wire nova (MINOR, proposta 1.23; depende de aprovação)

- `library.stats.videos` e `library.sync.videos` (contagem), para a hub exibir
  o número sem abrir a rota.
- Capability dedicada `library.videos` só se o dono preferir não derivar de
  `library` + `videos` (decisão de produto; a derivação acima já cabe hoje).

JSON em [2026-11-10-biblioteca-pede-wire.md](2026-11-10-biblioteca-pede-wire.md) §3.

## 6. Mixes: mesma família, fatia própria

Achado relacionado, **não desenhado aqui**:

- `library.save` de mix grava `entity_type = 'playlist'`: o despacho passa o
  `kind` (`playlist`) a `mark_saved` (`engine-dispatch/src/library.rs:112-120`),
  embora a API use `favorites/mixes/add` quando `is_mix_favorite_id`
  (`v1.rs:720-734`).
- O sync de `playlist` apaga o que `favorites/playlists` não devolve
  (`lib.rs:506-509`). Se essa rota não devolve mixes (**não verificado**), um
  mix salvo desaparece do espelho no sync seguinte e o `saved` do mix volta a
  `false`. Isso contradiz `2026-11-09-colecao-mixes.md` §7 ("`library.save`/
  `library.remove` já cobrem mix"), que fica como está nesta rodada.
- Caminho provável: `entity_type = 'mix'` novo, sync a partir de
  `GET v2 favorites/mixes` (`collection-extra` §2), mapeamento de `saved`
  por `item_type` playlist/`subtype` mix. Precisa de fixture real e de
  decisão sobre `mark_saved`. Abrir spec própria antes de anunciar `mixes`.

## 7. Fora de escopo

- Reprodução de vídeo e vídeo offline (HLS/TS não cabe em `downloads`).
- Capa 16:9 padronizada.
- Compras, salvar para depois, uploads.
- Mixes (§6).

## 8. Não verificado

- Forma real de `favorites/videos` (§3.2) e de `favorites/mixes`.
- Se `favorites/playlists` devolve mixes.
- Componente/rota de vídeo reaproveitável no cliente.
- Se o schema/fixture de `library.sync`/`library.stats` aceita campo extra sem
  bump.
- Nada foi compilado nem executado.
