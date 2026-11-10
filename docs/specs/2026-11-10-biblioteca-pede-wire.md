# Biblioteca: o que pede wire nova (biblioteca-pede-wire)

Data: 2026-11-10. Branch: nenhuma. Repo: `talune-core` (contrato em
`talune-protocol`). Contrato atual: wire 1.22 (`PROTOCOL_MINOR = 22`).
Skills: `spec-driven-development`, `api-and-interface-design`.

Propostas **não implementadas** e **sem mudança em `talune-protocol`**. Todas
são aditivas (MINOR, proposta 1.23). Pelo `AGENTS.md` §8, MINOR na wire exige
spec aprovada pelo dono; a spec formal de cada item migra para
`talune-protocol/docs/specs` quando aprovada. Cada método/campo novo precisa de
fixture de requisição e resposta e de capability anunciada (R8).

## 1. Estado de sync (auto-sync-colecao)

Motivo: `last_sync_ms` existe no SQLite mas não sai do core; `mode` do
`library.sync` é ignorado.

```json
{ "method": "library.stats", "result": {
  "tracks": 213, "albums": 224, "artists": 261, "playlists": 11,
  "downloads": 0, "history": 0, "last_sync_ms": 1760000000000 } }
```

- `last_sync_ms` ausente = nunca sincronizado. Nunca `0` simulado.

```json
{ "method": "library.sync", "params": { "mode": "full" },
  "result": { "tracks": 213, "albums": 224, "artists": 261, "playlists": 11,
  "mode": "full", "synced_at_ms": 1760000000000 } }
```

- `mode`: `full` | `incremental`. O resultado informa o modo que de fato rodou.

Evento `library.syncChanged`:

```json
{ "event": "library.syncChanged", "payload": {
  "state": "progress", "mode": "full", "kind": "albums", "done": 100, "total": 224 } }
```

- `state`: `started` | `progress` | `finished` | `failed`.
- `finished` leva `last_sync_ms`; `failed` leva `reason`
  (`network` | `unauthorized` | `internal`).

Capability `library.autosync`: o core dispara o sync no login e no boot com
sessão. Sem a capability, o cliente usa a política de gatilho da Fatia A.

## 2. Fila offline de favoritar (fila-offline-favoritar)

```json
{ "method": "library.save", "result": { "kind": "track", "id": "1", "saved": true, "pending": true } }
```

- `pending` opcional; omitido quando confirmado pelo servidor.

```json
{ "method": "library.pending", "params": {},
  "result": { "items": [ { "kind": "track", "id": "1", "action": "save",
  "created_ms": 1760000000000, "attempts": 2, "next_attempt_ms": 1760000060000 } ] } }
```

Evento `library.pendingChanged`:

```json
{ "event": "library.pendingChanged", "payload": {
  "pending": 1,
  "dropped": [ { "kind": "track", "id": "1", "action": "save", "reason": "rejected" } ] } }
```

## 3. Contagens de vídeo e mixes (videos-salvos-leitura)

- `library.stats.videos` e `library.sync.videos` (inteiros, aditivos).
- `mixes` só depois da spec de mixes (ver
  [videos-salvos-leitura](2026-11-10-videos-salvos-leitura.md) §6).

## 4. Pastas de playlist v2

Motivo: refs (`CIoudGuy__tidalfast`, `yyan115__tidal-app`) leem
`my-collection/playlists/folders` por cursor e fazem CRUD de pasta. A forma de
`FOLDER` não está confirmada (`collection-extra` §7); **depende de captura
real** antes de fixar campos.

```json
{ "method": "library.folders", "params": { "parent_id": "root", "limit": 50, "cursor": null },
  "result": { "folders": [ { "id": "f1", "name": "Treino", "parent_id": "root",
  "item_count": 12, "created_ms": 1760000000000 } ], "next_cursor": null } }
```

- Escrita: `library.folderCreate { name, parent_id? }`,
  `library.folderRename { id, name }`, `library.folderDelete { id }`,
  `library.folderMove { ids, parent_id }`. Capability `library.folders`.
- Itens da pasta (playlists e subpastas) via `library.query` com filtro
  `folder_id`, ou método próprio; decisão em aberto.

## 5. Edição com ETag ("recarregar antes de editar")

Refs (OpenTune, tidal-forces) devolvem erro de versão obsoleta ao editar
playlist. O contrato não tem código de erro para isso.

- Código novo `error_codes::CONFLICT` ("conflict", retryable após recarregar).
- Playlist detalhada devolve `etag` opaco; métodos de edição recebem `etag`.
- Só vira spec quando o Talune editar playlists; fora desta rodada.

## 6. Block list ("não tocar")

Só o `CIoudGuy__tidalfast` tem (`blocks/tracks`); a forma da resposta **não está
fixada em fixture do Talune**.

```json
{ "method": "library.blocked", "params": { "kind": "tracks", "limit": 50, "cursor": null },
  "result": { "items": [], "total": 0, "next_cursor": null } }
```

- Escrita: `library.block { kind, id }` e `library.unblock { kind, id }`.
  Capability `library.block`.
- Requer semântica de player/fila/shuffle (pular faixa bloqueada), ou seja
  regra de domínio no core. Spec própria antes de qualquer wire.

## 7. O que NÃO pede wire (já existe)

- **Salvar para depois e compras**: os métodos já estão no contrato 1.22
  (`collection.saveLater`, `collection.saveLaterAdd`, `collection.saveLaterRemove`,
  `collection.purchases`, `talune-protocol/src/lib.rs:369-372`). O core responde
  `unsupported_method` por falta de fonte (`collection-extra` §8): falta
  cliente de API e fixture real, não wire. O OpenTune nem os implementa.
- **Vídeos salvos (leitura)**: `library_kinds::VIDEOS` já está na wire; o
  buraco é o core (`videos-salvos-leitura`).
- **Rádio salvo**: sem entidade no TIDAL; fora do contrato.
- **Fila offline, Fatia A**: não pede wire; só a visibilidade (§2) pede.

## 8. Ordem sugerida

1. §1 (estado de sync): destrava o fim da heurística no cliente.
2. §2 (pending): fecha o laço da fila offline.
3. §3 (contagens): trivial e aditivo.
4. §4 a §6 só com captura real e decisão de produto.

## 9. Não verificado

- Se o schema JSON do protocolo e as fixtures aceitam campos extras sem bump.
- Formas reais de `FOLDER`, `favorites/ids`, `blocks/tracks`.
- Nada foi compilado nem executado.
