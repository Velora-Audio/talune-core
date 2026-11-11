# Coleção cache-first e hidratação da UI (colecao-cache-first)

Data: 2026-11-10. Branch: nenhuma (spec sem código). Repo de implementação:
`talune-client` (spec guardada no core junto das irmãs; espelhar em
`talune-client/docs/specs` ao implementar). Contrato atual: wire 1.22. Skills:
`spec-driven-development`, `svelte5-best-practices`, `ui-design`.
Origem: `labs/docs/biblioteca-refs.md` §5 item 5 (OpenTune pinta com
`cloud_cache` e depois atualiza).

## 1. Contexto

No Talune o espelho SQLite **já é** o cache persistente: `library.query` lê
local, sem rede (`library.md` §2.1). O que falta é a UI se comportar como
cache-first:

- `carregarPrimeira` zera `itens` e `total` e mostra `Esqueleto` a cada
  mudança de rota ou ordem (`Library.svelte:280-304`), mesmo com os dados já
  vistos segundos antes.
- A hub dispara cinco leituras a cada abertura (adições recentes + quatro
  carrosséis, `route.md:35`), sem reaproveitar a visita anterior.
- Erro de revalidação troca a lista inteira por `Falha`
  (`Library.svelte:521-528`), mesmo quando havia dados bons.
- Banco vazio no primeiro login não é problema de cache: é de sync
  ([auto-sync](2026-11-10-auto-sync-colecao.md)).
- `CatalogItem.saved` já sai do espelho no despacho (`library.md` §2), então o
  coração em páginas de catálogo funciona sem rede depois do primeiro sync.

Limite do offline hoje: não há tabela de faixas por playlist nem `tracks`
(`library.md` §10). Lista de coleção funciona sem rede; **detalhe** de álbum,
artista e playlist continua dependendo do catálogo.

## 2. Decisão

1. A fonte persistente é o espelho SQLite. O cliente **não** persiste cópia
   (nada em `localStorage`/IndexedDB): seria uma segunda fonte de verdade, o
   que a regra dura de camada (ADR 0005) proíbe.
2. O cliente mantém só um cache em memória, por sessão, com
   stale-while-revalidate, para tirar o piscar de `Esqueleto` e permitir
   mostrar dados ao falhar a revalidação.
3. Sem mudança no core nem na wire (Fatia A).

## 3. Desenho (cliente)

### 3.1 Cache de leitura

Store de módulo, chave `(kind, sort, downloaded, limit)`, valor `{ items, total,
carregadoEm }` da **primeira página** apenas.

| Situação ao montar a tela | Comportamento |
| --- | --- |
| Entrada no cache | pinta já com `items`/`total`; dispara revalidação em segundo plano; não mostra `Esqueleto` |
| Sem entrada | `Esqueleto`, como hoje |
| Revalidação ok | substitui a primeira página; se o usuário já paginou ("carregar mais"), preserva a posição e só atualiza `total` e os itens já carregados |
| Revalidação falha com entrada | mantém a lista e mostra aviso não bloqueante "Mostrando dados salvos. Não foi possível atualizar." (`role="status"`) |
| Revalidação falha sem entrada | `Falha` com "Tentar de novo", como hoje |

- Revalidar sempre é aceitável: a leitura é local e barata. Nada de TTL.
- Páginas além da primeira não entram no cache; "carregar mais" continua igual.
- Invalidação **total** (sem inferir tipo): ao terminar um `library.sync`, ao
  terminar `library.save`/`library.remove` e quando a fila offline for
  drenada. O cliente não decide quais kinds um item afeta (isso seria
  regra de domínio na UI).

### 3.2 Hidratação no boot e na hub

- Quando o engine fica pronto, o cliente pede em paralelo `library_stats` (já
  acontece em `App.svelte:110`) e as playlists da barra (`library_query`
  `playlists`, `limit: 100`, `sort: added`), sem bloquear a primeira pintura.
- A hub passa a pintar os carrosséis do cache e revalidar; as cinco leituras
  continuam acontecendo, mas sem `Esqueleto` na segunda visita.
- Com `sincronizando` sem dados (primeiro login), a hub mostra o estado do
  auto-sync, não carrosséis vazios.

### 3.3 Interação com o auto-sync

- Estado `desconhecido` do store de sync + cache com itens: mostra os itens.
- Estado `desconhecido` + sem itens: `Esqueleto`; **nunca** `Vazio`.
- `Vazio` só em `sincronizado` com `total` 0 (auto-sync §3.2).
- Fim do sync invalida o cache (3.1) e a lista reflete o espelho novo.

## 4. Testes (vitest, padrão dos testes da rota)

- Segunda visita à mesma `(kind, sort)` não renderiza `Esqueleto` e chama
  `library_query` uma vez para revalidar.
- Revalidação com erro e cache presente mantém a lista e mostra o aviso; sem
  cache mostra `Falha`.
- Trocar `sort` usa outra chave; voltar ao anterior pinta do cache.
- `library_sync` concluído, `library_save` e `library_remove` invalidam tudo.
- "Carregar mais" depois de revalidar não duplica itens (o `Set` de ids que
  `carregarMais` já usa continua valendo).
- Nenhuma escrita em `localStorage`/IndexedDB (teste de fonte).
- Estado `desconhecido` sem itens nunca renderiza "Nada por aqui".

## 5. Fora de escopo

- Cache persistente no cliente (§2.1).
- Páginas de detalhe offline (álbum, artista, playlist): exigem tabela de
  faixas por playlist/`tracks` no core (`library.md` §10) e, para playlist,
  método de leitura local novo; é wire nova e spec própria.
- Pré-busca de imagens: as capas já têm cache no core (`cache_covers`).
- Indicador "Atualizado há X": depende de `last_sync_ms` na wire
  ([pede-wire](2026-11-10-biblioteca-pede-wire.md) §1).

## 6. Pede wire nova

Nada para o cache em si. Dependência opcional: `library.stats.last_sync_ms`
(wire §1) para o rótulo de idade dos dados. Offline de playlist: ver §5.

## 7. Não verificado

- Estrutura exata dos stores já existentes na hub (`estadoHub`) e se parte do
  cache proposto já existe lá; só li `Library.svelte` parcialmente
  (linhas 195-370 e 470-560).
- Nada foi compilado nem executado.
