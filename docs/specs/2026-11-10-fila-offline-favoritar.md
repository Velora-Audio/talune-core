# Fila offline de favoritar (fila-offline-favoritar)

Data: 2026-11-10. Branch: nenhuma (spec sem código). Repo: `talune-core`.
Contrato atual: wire 1.22. Skills: `spec-driven-development`, `rust`,
`rust-testing`, `test-driven-development`.
Origem: `labs/docs/biblioteca-refs.md` §1 (OpenTune, `pending_favorites`) e §5
item 3.

## 1. Contexto

`library.save`/`library.remove` fazem API primeiro, SQLite depois
(`engine-dispatch/src/library.rs:96-126`; `library.md` §3). Sem rede, a chamada
falha com `FavoriteError::Internal("falha de rede")`
(`talune-api/src/v1.rs:802-805`) e o despacho devolve `internal` retryable
(`library.rs:391-400`). A intenção do usuário se perde: o cliente mostra erro
e o coração volta. O OpenTune escreve local, enfileira em `pending_favorites`
por conta e drena com trava quando há rede.

Fatos do código que moldam o desenho:

- Erros de favoritar: `Unauthorized`, `NotFound`, `RateLimited(Option<u64>)`,
  `Rejected`, `Invalid`, `Internal` (`v1.rs:82-89`). Retryable:
  `Unauthorized`, `RateLimited`, `Internal` (`:102-107`). O mapeamento de
  status HTTP para essas variantes (`from_status`) não foi lido.
- O cliente HTTP já faz refresh de token em 401 e retry em 429
  (`v1.rs:789-820`).
- **Interação perigosa com o sync**: `mark_saved` grava `synced_at = agora`
  (`lib.rs:1087-1092`) e o sync apaga o que tem `synced_at <> started`
  (`lib.rs:506-509`). Uma linha otimista de um favorito ainda não enviado seria
  apagada pelo próximo sync, e um `remove` pendente seria desfeito pelo upsert.
  A fila só é segura se o sync a respeitar.
- Já existe padrão de fila com backoff no repo: `scrobbles`, base 60 s, teto
  1 h (`lib.rs:126-127`). Reutilizar as mesmas constantes.
- Conta única por banco só depois da entrega do composition root
  ([auto-sync](2026-11-10-auto-sync-colecao.md) §1.1); a fila herda esse
  pré-requisito, senão a intenção de uma conta poderia ser drenada em outra.

## 2. Decisão

Guardar a **intenção** no SQLite quando a falha for transitória, aplicar o
espelho de forma otimista, e drenar no core com backoff. Sem wire nova na
Fatia A; o cliente não vê "pendente" (§6).

## 3. Fatia A: cabe na wire 1.22

### 3.1 Schema (v8 → v9, aditivo)

```sql
CREATE TABLE IF NOT EXISTS pending_saves (
  item_type       TEXT NOT NULL,
  item_id         TEXT NOT NULL,
  action          TEXT NOT NULL,
  created_ms      INTEGER NOT NULL,
  attempts        INTEGER NOT NULL DEFAULT 0,
  next_attempt_ms INTEGER NOT NULL DEFAULT 0,
  last_error      TEXT,
  PRIMARY KEY (item_type, item_id)
);
CREATE INDEX IF NOT EXISTS idx_pending_saves_due ON pending_saves (next_attempt_ms);
```

- `action`: `save` ou `remove`. Uma linha por item: a última intenção vence
  (save seguido de remove vira `remove`; não se tenta cancelar um com o outro,
  porque o estado do servidor é desconhecido e a chamada é idempotente).
- `item_type` usa o `kind` do `library.save` (`track`, `album`, `artist`,
  `playlist`, `video`). Mix segue o caminho de `playlist` com
  `is_mix_favorite_id` na reexecução.
- Teto de 500 linhas; acima disso `library.save` devolve o erro original sem
  enfileirar. Linhas com mais de 30 dias são descartadas.
- `library.reset` apaga `pending_saves` junto com o resto (a intenção
  pertence ao banco da conta); o CLI informa quantas linhas descartou.

### 3.2 `library.save` / `library.remove`

1. Validar como hoje (kind, id).
2. Chamar a API.
3. Sucesso: `mark_saved` e apagar linha pendente do mesmo item. Resultado como
   hoje.
4. Falha **transitória** (`Internal` e `RateLimited`, depois dos retries do
   cliente HTTP): gravar `pending_saves`, aplicar `mark_saved` otimista e
   devolver o resultado normal `{ kind, id, saved }` com o `saved` da intenção.
   `RateLimited` já grava `next_attempt_ms` com o `retry_after`.
5. Falha **definitiva** (`Unauthorized`, `NotFound`, `Rejected`, `Invalid`):
   erro imediato, nada é enfileirado, espelho intacto. `Unauthorized` já passou
   por refresh de token; o usuário precisa logar de novo.

Isto muda a regra de `library.md` §3 "API primeiro, SQLite depois": passa a
valer "API primeiro; se inalcançável, intenção gravada e espelho otimista".
`saved: true` aqui é intenção, não confirmação do servidor; a UI não consegue
distinguir até a Fatia B.

### 3.3 Drenagem

`Dispatcher::drain_pending` (core, portátil, single-flight com o sync pelo
mesmo mutex de [auto-sync](2026-11-10-auto-sync-colecao.md) §3.1):

- Ordem: `created_ms` crescente, só linhas com `next_attempt_ms <= agora`.
- Reexecuta `add_favorite`/`remove_favorite` pelo mesmo caminho de hoje
  (playlist comum, mix e vídeo incluídos).
- Sucesso: apaga a linha. `remove` com `NotFound` conta como sucesso.
- `Internal`: `attempts += 1`, `next_attempt_ms` com backoff (60 s dobrando até
  1 h), **para a drenagem** (rede provavelmente fora; não martelar).
- `RateLimited`: respeita `retry_after`, para a drenagem.
- `Unauthorized`: mantém as linhas, para a drenagem; retoma após novo login.
- `Rejected`/`Invalid`/`NotFound` em `save`: intenção irrecuperável. Apaga a
  linha e **desfaz o espelho** (`mark_saved(..., false)`); registra em log e no
  `last_error`.

Gatilhos da drenagem (todos chamam o mesmo método):

1. Início de todo `library.sync` (antes do fetch).
2. Depois de qualquer `library.save`/`remove` bem-sucedido.
3. Login concluído e boot do engine com sessão.
4. Tick de 60 s no composition root enquanto houver linha pendente
   (o root já mantém tarefas de fundo, ex. `spawn_recents_observer` em
   `talune-client/engine/src/root.rs:346`; o tick só chama o método do core).

### 3.4 Sync respeita a fila

`sync_favorites` passa a:

- Não aplicar upsert a item com `remove` pendente.
- Excluir do `DELETE` de não vistos os itens com `save` pendente.

Mesmo com a drenagem antes do sync, isso cobre o caso "drenagem parou por
rede, sync da mesma hora falha ou vê estado velho".

## 4. Testes

`talune-library`:

- Migração v8 → v9 cria a tabela e preserva `favorites`/`play_history`.
- Última intenção vence (save→remove→save).
- Teto de 500 e expiração de 30 dias.
- `sync_favorites` não apaga item com `save` pendente nem recria item com
  `remove` pendente.
- `library.reset` limpa a fila.

`talune-engine-dispatch` (API falsa/local, sem TIDAL):

- Falha de rede em `library.save` grava intenção, marca espelho otimista e
  devolve `saved: true`.
- `Unauthorized`, `Rejected`, `NotFound` não enfileiram e devolvem o erro.
- Drenagem: sucesso apaga; `Internal` aplica backoff e para; `RateLimited`
  respeita `retry_after`; `save` com `Rejected` apaga a linha e desfaz o
  espelho; `remove` com `NotFound` é sucesso.
- `library.sync` drena antes do fetch; chamada concorrente não drena duas
  vezes.
- Mix e vídeo reexecutam o caminho certo (`favorites/mixes/add`,
  `favorites/videos`).

## 5. Fora de escopo

- Qualquer indicador de "pendente" na UI (§6).
- Fila para escrita de playlist (criar/editar/ordenar), que precisa de ETag e
  "recarregar antes de editar" (spec própria quando o Talune editar
  playlists).
- Rede do sistema operacional como gatilho (não existe no contrato; o tick
  de 60 s cobre).
- Fila de scrobble: já existe e não muda.

## 6. Pede wire nova (MINOR, proposta 1.23; depende de aprovação)

A Fatia A é silenciosa por não caber o conceito "pendente" no contrato. Para
a UI mostrar estado e tratar descarte (JSON em
[2026-11-10-biblioteca-pede-wire.md](2026-11-10-biblioteca-pede-wire.md) §2):

- `LibrarySaveResult.pending?: bool` (omitido quando confirmado).
- `library.pending {}` → lista de intenções com `action`, `attempts`,
  `next_attempt_ms`.
- Evento `library.pendingChanged` com a contagem e os itens descartados
  (`dropped`) por rejeição definitiva, para a UI desfazer o coração com
  mensagem.

Recomendação: implementar Fatia A e Fatia B no mesmo ciclo. A Fatia A sozinha
funciona, mas o descarte definitivo (§3.3, última regra) só aparece como
coração que desacende no próximo sync, sem explicação.

## 7. Não verificado

- Mapeamento de status HTTP em `FavoriteError::from_status`.
- Se `POST favorites/*` com item já salvo e `DELETE` de item ausente são
  idempotentes no TIDAL (a spec assume; o `NotFound` tratado como sucesso
  cobre o caso do `remove`).
- Se `FavoriteError::Internal` também cobre 5xx.
- Nada foi compilado nem executado.
