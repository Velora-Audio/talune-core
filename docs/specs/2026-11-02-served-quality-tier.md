# Tier de qualidade servido

## Problema

O `quality_tier` do snapshot vinha só do formato negociado com a qualidade
pedida. Formato 16 bits a 44,1 kHz não distingue AAC de FLAC, então um pedido
Alta (AAC 320) saía como `lossless`.

Desde a seleção por `trackManifests`, o manifesto já informa o tier servido em
`audio_quality`: `HI_RES_LOSSLESS`, `LOSSLESS`, `HIGH` (AAC-LC) ou `LOW`
(HE-AAC). Esse valor morria no cache key e não chegava ao player.

## Regra

1. A fonte de áudio responde o tier servido. `Source::served_quality()` é um
   método de trait com default `None`.
2. `StreamSource` devolve o `actual_quality` do manifesto, inclusive no acerto
   de cache por qualidade.
3. O caminho buffered devolve a qualidade que `prepare` resolveu, então
   `DecodedSource` carrega o tier do `prepare`.
4. O player guarda o tier no segmento e usa no `track.started` e no snapshot.
5. Mapeamento: `HIGH` e `LOW` são `lossy`; `LOSSLESS` é `lossless`;
   `HI_RES_LOSSLESS` é `hi_res`.
6. Sem tier servido (`None`, engine antigo, BTS v1) vale a derivação por
   formato e pedido.
7. `quality_label` continua derivado do formato: `16-BIT 44.1KHZ` está correto
   para AAC e para FLAC.

## Contrato

Nenhuma mensagem muda. `quality_tier` já existe em `status` e em
`track.started`; muda só a origem do valor. Vale para os quatro clientes porque
a regra mora no core.

## Testes

- Fonte que serve `HIGH` com formato 16/44 pinta `lossy` no snapshot e no
  `track.started`, com label inalterada.
- Fonte sem tier servido mantém a derivação por formato e pedido.
- `StreamSource` reporta o tier do manifesto.
- `DecodedSource` reporta o tier quando construído com qualidade.
