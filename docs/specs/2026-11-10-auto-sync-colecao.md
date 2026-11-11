# Auto-sync da coleção e botão "Atualizar" (auto-sync-colecao)

Data: 2026-11-10. Branch: nenhuma (spec sem código). Repo: `talune-core`
(implementação também em `talune-client`). Contrato atual: wire 1.22. Skills:
`spec-driven-development`, `documentation-and-adrs`, `planning-and-task-breakdown`.
Origem: `labs/docs/biblioteca-refs.md` §4, §6 e §7 (pesquisa; só comportamento,
nada copiado).

## 1. Contexto

Hoje a única forma de popular o espelho é o botão "Sincronizar"
(`talune-client/src/routes/Library.svelte:334-348,494-500`). A tela de coleção
vazia mostra "Nada por aqui" também para quem nunca sincronizou
(`Library.svelte:529-535`), o que mente para conta nova. As refs com espelho
local sincronizam sozinhas no login, na abertura e na reconexão; nenhuma pede
sync manual como caminho primário.

Estado verificado no código (lido, não executado):

- `Library::sync_favorites` faz full: 4 kinds (`track`, `album`, `artist`,
  `playlist`), blocos de 100, upsert em transação, apaga o que não foi visto e
  grava `last_sync_ms` em `sync_meta` só no fim, depois dos quatro
  (`crates/talune-library/src/lib.rs:494-513`). Falha no meio deixa os kinds
  anteriores gravados e `last_sync_ms` sem gravar.
- `last_sync_ms` só é lido por `saved_state` para decidir `saved` ausente vs
  `false` (`lib.rs:1050-1077`). **Não aparece** em `library.stats`
  (`engine-dispatch/src/library.rs:348-363`) nem em `library.sync`
  (`:365-381`). O cliente não tem como saber se o banco já foi sincronizado.
- `library.sync` ignora `mode`: o despacho não lê params
  (`engine-dispatch/src/lib.rs:644-658`), embora o cliente envie `mode`
  (`talune-client/src/lib/ipc/commands.ts:153-155`) e `docs/methods.md:38` o
  liste. Resultado: só as quatro contagens.
- Falha de sync vira `internal` retryable (`library.rs:372-374`).
- `library.reset` apaga `sync_meta` (`lib.rs:1307`), voltando ao "nunca
  sincronizado".
- Não há exclusão mútua: duas chamadas concorrentes a `library.sync` abrem
  duas conexões SQLite e escrevem ao mesmo tempo.

### 1.1 Bloqueio: usuário e banco no composition root

`talune-client/engine/src/root.rs:339` e `mac.rs:78` chamam
`.with_api(client, "")`, ou seja `api_user = Some("")`. `V1Client::favorite_*`
monta `users/{user}/favorites/...` sem resolver o id (`talune-api/src/v1.rs:320-358`).
O banco é um arquivo único por máquina (`talune-client/engine/src/media.rs:73-90`),
não o `library-{uid}.sqlite` de `Library::open_for_user`
(`talune-library/src/lib.rs:435-440`). Além disso `AuthState`/`UserProfile`
(`talune-protocol/src/lib.rs:1049-1079`) e `StoredTokens` não carregam o id do
usuário.

Consequência: enquanto o composition root não injetar o id real da sessão
depois do login e abrir o banco do usuário, `library.sync` (manual ou
automático) não pode ser dado como correto, e trocar de conta misturaria
espelhos. **Esta spec depende de uma spec/entrega própria do composition root**
(id do usuário, banco por usuário, rebind no login). Não foi executado nenhum
`library.sync` real; a conclusão acima vem só da leitura do código.

Atualização 2026-11-10: o id do usuário deixou de ser bloqueio. O core o lê do
`uid` do token vivo e o root usa `with_session_api`; sem id, `library.sync`
responde `unauthorized` sem rede ([usuario-da-sessao-na-biblioteca](2026-11-10-usuario-da-sessao-na-biblioteca.md)).
O banco por usuário e o rebind no login seguem pendentes.

## 2. Decisão

1. Sincronizar sozinho: no login concluído, na abertura da Coleção e na
   reconexão do engine. O botão passa a "Atualizar", ação secundária.
2. Estado honesto: "Nada por aqui" só aparece depois de um sync que terminou
   com sucesso na sessão e devolveu zero. Antes disso, nunca.
3. Primeira versão: sync **full sempre**, como o OpenTune. Incremental fica
   desenhado (§5), não implementado.
4. O gatilho vive onde o estado vive. Com o contrato 1.22 o estado
   "sincronizado" não existe no core; então a Fatia A põe a política de
   gatilho num store do cliente (decisão provisória, ver R1/R2 do ADR 0005) e a
   Fatia B (§7, pede wire nova) devolve o gatilho e o estado ao core.

## 3. Fatia A: cabe na wire 1.22

### 3.1 Core (sem wire)

- **Single-flight de `library.sync`** no `Dispatcher`: mutex assíncrono por
  banco. Chamada que chega com outra em voo espera e devolve as contagens da
  primeira, sem novo fetch (coalescência). Vale para CLI e para o pipe.
- **Validação de `mode`**: ler `mode` opcional dos params. `full` (padrão) roda.
  `incremental` roda como `full` até a Fatia B existir (degradação documentada,
  sem erro). Qualquer outro valor é `invalid_request`. Os params ausentes ou
  `{}` continuam válidos.
- Nenhuma mudança de schema.

### 3.2 Cliente: store de sincronização da Coleção

Um store de módulo (`.svelte.ts`), não estado de componente: o `sincronizando`
atual é local a `Library.svelte` e não protege hub, sidebar e rotas ao mesmo
tempo.

Estados, por sessão do app:

| Estado | Condição | O que a UI mostra |
| --- | --- | --- |
| `desconhecido` | nenhum sync respondeu nesta sessão | itens do espelho, se houver ([hidratação](2026-11-10-colecao-cache-first.md)); senão `Esqueleto`. Nunca `Vazio` |
| `sincronizando` | sync em voo | com itens: indicador discreto ao lado de "Atualizar"; sem itens: "Sincronizando sua coleção…" (`role="status"`) |
| `sincronizado` | último sync terminou ok | lista; `Vazio` ("Nada por aqui") permitido se `total` for 0 |
| `falha` | último sync falhou | com itens: aviso não bloqueante; sem itens: `Falha` com "Tentar de novo" (componente já existe) |

Gatilhos (todos passam pelo single-flight do store):

| Gatilho | Regra |
| --- | --- |
| Login concluído | sempre; usa o mecanismo que `Auth.svelte` já usa para saber que logou (a assinatura de `auth.changed` no cliente não foi verificada) |
| Abrir a Coleção (hub ou `/library/:colecao`) | se o estado é `desconhecido`, ou `sincronizado` há mais de 10 min na sessão |
| Reconexão do engine (pipe restabelecido) | se o último sync tem mais de 60 s ou falhou |
| "Atualizar" | sempre, ignora janela |

- Gatilho automático **não repete após falha** dentro da mesma janela: falhou,
  espera o próximo gatilho (abrir de novo, reconexão ou "Atualizar"). Sem loop
  de retry no cliente.
- Rede indisponível não é sinal do contrato: o cliente só enxerga "engine
  indisponível" (`engineIndisponivel`), não "sem internet". O sync sem rede
  falha com `internal` retryable e cai em `falha`.
- Terminado o sync, o store invalida os dados da Coleção (hub, lista aberta,
  contagens da sidebar via `library_stats`, `App.svelte:110`).
- A confirmação de contagens (`descreverEstatisticas`, `Library.svelte:100-102`)
  aparece só depois de "Atualizar" manual ou do primeiro sync com banco vazio;
  sync automático em segundo plano com dados presentes é silencioso.

### 3.3 Cliente: botão e estados vazios

- "Sincronizar" vira "Atualizar": variante `secundario` (existe em
  `components/comum/Botao.svelte`, que já é o padrão), rótulo "Atualizar" /
  "Atualizando…". Fora do cabeçalho de listagem não há botão primário de sync.
- `Vazio` perde a ação "Sincronizar". Texto: "Nada por aqui" /
  "Sua coleção está vazia. Salve faixas, álbuns e artistas para vê-los aqui."
  Só renderiza em `sincronizado` com total 0.
- Quem nunca sincronizou e falhou continua no `Falha` com "Tentar de novo".

## 4. Primeiro login (conta nova)

1. Login conclui, store dispara sync full.
2. Banco vazio + `sincronizando`: "Sincronizando sua coleção…".
3. Sync ok com 0 itens: `sincronizado` + `Vazio` (conta realmente vazia).
4. Sync falha: `Falha` com "Tentar de novo".
5. `saved` continua ausente até o primeiro sync completo (regra atual de
   `library.md` §2, mantida).

## 5. Full vs incremental

- **Full** (hoje): paginar tudo. Custo medido na spec anterior: 213/224/261/11
  itens, cerca de 9 requisições de 100. Barato; fica como padrão e como
  reparo.
- **Incremental, desenho** (não implementar nesta fatia): o watermark por
  `created_ms` (pendência de `library.md` §10) só vê adições, nunca remoções.
  Desenho proposto: uma chamada `favorites/ids` por kind devolve o conjunto de
  ids no servidor; o core compara com o espelho, apaga o que sumiu e busca só
  as páginas necessárias para o que falta (a API ordena por data decrescente).
  Refs que usam `favorites/ids` (tidalfast, tidash) sustentam o caminho.
  **A forma da resposta de `favorites/ids` não está fixada em fixture do
  Talune**: capturar antes de implementar. Sem fixture, incremental não entra.
- `mode` incremental pedido antes disso degrada para full (§3.1).

## 6. Testes

Core:

- Duas chamadas concorrentes a `library.sync` fazem um único fetch e devolvem
  as mesmas contagens.
- `mode` ausente, `full` e `incremental` rodam; `mode: "x"` é
  `invalid_request`.
- Falha no segundo kind (ex.: `album`) não grava `last_sync_ms` e mantém
  `saved` ausente; sync seguinte completo grava.
- `library.reset` volta ao "nunca sincronizado".

Cliente (vitest, no padrão dos testes de fonte de `Library.test.ts`):

- Estado `desconhecido` e `sincronizando` sem itens nunca renderizam
  "Nada por aqui".
- `sincronizado` com total 0 renderiza o `Vazio` sem botão de sync.
- Dois gatilhos simultâneos disparam um único `librarySync`.
- Abrir a Coleção dentro da janela de 10 min não dispara; fora, dispara.
- Falha não dispara novo sync por conta própria.
- Botão com rótulo "Atualizar", variante `secundario`.
- Os testes de fonte atuais que exigem `librarySync('full')`
  (`Library.test.ts:300-301`) e a ausência de `libraryStats` na rota
  (`:207`) precisam ser revistos junto com a mudança.

## 7. Pede wire nova (MINOR, proposta 1.23; depende de aprovação do dono)

Detalhe e JSON em [2026-11-10-biblioteca-pede-wire.md](2026-11-10-biblioteca-pede-wire.md) §1.
Resumo:

- `library.stats.last_sync_ms?`: ausente significa nunca sincronizado. Remove
  a heurística do cliente e permite "Atualizado há X".
- `library.sync { mode? }` com `mode`, `synced_at_ms` no resultado.
- Evento `library.syncChanged` (`started`, `progress`, `finished`, `failed`).
- Capability `library.autosync`, anunciada quando o core dispara o sync sozinho
  no login e no boot com sessão. Com ela o store do cliente deixa de decidir
  gatilho e só exibe estado.

## 8. Fora de escopo

- Implementar incremental (§5) e `favorites/ids`.
- Sync periódico em segundo plano e "puxar para atualizar".
- Sinal de rede do sistema operacional (não existe no contrato).
- Vídeos e mixes no sync: ver [videos-salvos-leitura](2026-11-10-videos-salvos-leitura.md).
- Drenar a fila offline: ver [fila-offline-favoritar](2026-11-10-fila-offline-favoritar.md).
- A entrega do composition root (id do usuário e banco por usuário), §1.1.

## 9. Não verificado

- Nenhum teste, build ou execução; spec só de leitura de código e docs.
- Origem do id do usuário (§1.1) e se `V1Client` o resolve em outro ponto.
- Como o cliente descobre que o login concluiu (assinatura de `auth.changed`).
- Se o schema/fixture de `library.sync` aceita campo extra sem bump (afeta só
  a Fatia B).
