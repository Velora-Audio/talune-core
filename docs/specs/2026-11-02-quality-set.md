# Spec — Troca de qualidade ao vivo no player

Data: 2026-11-02. Status: **planejado, sem implementação.** Esta spec só
desenha o caminho do core; nenhum código muda por causa dela. O contrato que
ela atende está em
[`quality.set`](../../../talune-protocol/docs/specs/2026-11-02-quality-set.md),
previsto para a v1.12 aditiva.

## 1. Problema

Hoje a qualidade é escolhida antes do primeiro `prepare` e não muda até a
próxima faixa. Trocar de Baixa para Max exige parar e tocar de novo, e o
usuário perde a posição. O core já sabe abrir o manifesto certo por tier, mas
não tem caminho para recarregar a faixa em curso na mesma posição.

Sem essa regra no core, cada engine recalcula formato, seek e saída por conta
própria, e os quatro clientes divergem.

## 2. Caminho de recarga

O tier novo entra no mesmo caminho que o play já usa:

1. `playback_manifest` busca o manifesto do `track_id` com os `formats` do
   tier pedido (`HEAACV1`, `AACLC`, `FLAC`, `FLAC_HIRES` até o teto) e cai
   para `playbackinfopostpaywall` quando o `trackManifests` recusa, exceto
   rate limit. A regra é a da
   [spec de seleção de formato](2026-11-02-track-manifests-formats.md).
2. O cache é consultado antes da rede pela chave que já existe,
   `(track_id, quality)`. Acerto no tier novo evita o manifesto; nunca se
   serve arquivo de outro tier.
3. O fluxo novo é posicionado na posição ouvida, em milissegundos, do
   snapshot do player. Não é preciso alinhar frame; o seek usa o mesmo caminho
   de `seek` que o streaming já tem, por segmento e com atalho dentro da
   janela.
4. A saída é renegociada quando formato ou taxa mudam: drain do fluxo atual,
   abertura do novo e retomada. Formato igual mantém a saída aberta.

O caminho buffered e o streaming usam a mesma função de abertura; a diferença
é só onde o áudio nasce.

## 3. Teto antes do pedido

O teto é declarado, não adivinhado. O engine mede a capacidade do device e
entrega o `Ceiling` ao core antes do pedido; o tier efetivo é o menor entre o
pedido e o teto. O core nunca pede acima do teto nem descobre formato de
device sozinho.

Se o novo tier cair no mesmo formato do anterior, a troca não reabre a saída;
só o rótulo muda. Se o device recusar o formato, vale a regra de fallback:
`output.fallback` para `shared`, áudio continua na posição, e nenhum erro de
formato é engolido.

## 4. Erros

- `format_unsupported` nunca é silencioso. Ou a saída cai para `shared` com
  `output.fallback`, ou a troca é recusada com erro tipado e a qualidade
  anterior continua valendo.
- Rate limit no manifesto não dispara segunda chamada; a troca fica pendente
  e o usuário vê o tier anterior.
- DRM e preview seguem a recusa tipada que o play já faz.
- Falha de rede ou decode mantém a faixa e a qualidade atuais; o evento de
  erro recuperável leva o motivo.

## 5. Normalização

- `HI_RES` é alias de `HI_RES_LOSSLESS`; o parse devolve o tier canônico. O
  valor desconhecido não vira tier padrão nem baixa a qualidade em silêncio:
  a troca é recusada com erro tipado.
- O volume trafega em 0,0–1,0 no wire, como desde a v1.1. Qualquer escala
  0–100 da interface é convertida antes de entrar no player; o valor em
  porcentagem nunca chega ao contrato nem ao log.

## 6. Estado e eventos

O player publica a troca pelos campos que já existem:

- `track.started` com o mesmo `track_id` e `quality_tier`/`quality_label`
  novos;
- `playback.state` com a posição preservada e `buffering` durante a
  renegociação;
- snapshot de `status` com o tier servido e o volume efetivo.

Posição e duração não podem regredir por causa da troca; o relógio do player
continua contando a partir da posição ouvida.

## 7. Testes

- Recarga no mesmo tier devolve cache, não rede, e não reabre a saída.
- Recarga para tier acima muda formato, reabre a saída e retoma na posição.
- Teto declarado menor que o pedido baixa o tier efetivo e o rótulo.
- Falha de manifesto mantém a faixa tocando, sem `format_unsupported`.
- Alias `HI_RES` cai em `HI_RES_LOSSLESS`; valor estranho é recusado.
- Volume em porcentagem na borda vira 0,0–1,0 antes do player.
- Nenhum teste toca a rede; o servidor local serve manifesto e segmentos.

## 8. Fora desta fatia

- Troca de qualidade sem recarregar o fluxo.
- Escolha de qualidade por device; o core continua com um teto só.
- Persistir o tier escolhido junto da fila; isso fica com a pendência de
  persistência.
- EAC3/Atmos e qualquer codec fora da lista de `formats`.
