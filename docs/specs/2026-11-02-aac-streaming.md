# Spec — Streaming AAC por segmento DASH

Data: 2026-11-02. Status: implementado nesta branch.

## 1. Problema

`StreamMode::Streaming` recusava qualquer codec diferente de FLAC. `HIGH`
(AAC-LC, `mp4a.40.2`) e `LOW` (HE-AAC v1, `mp4a.40.5`) caíam em `Buffered`, que
baixa a faixa inteira antes do primeiro som.

O demux incremental de fMP4, o decoder AAC/SBR e o ring PCM já existiam. Faltava
aceitar AAC no gate, ler o trim do `moov` do init e aplicá-lo na thread de
decode.

## 2. Gate de codec

`streamable_codec` aceita `flac` e `mp4a` (`mp4a.40.2`, `mp4a.40.5`, e
prefixos futuros). Outro codec devolve `StreamUnsupported` e o resolver repete
a abertura em `Buffered`, como hoje.

Init AAC sem `elst`/`iTunSMPB` também cai em `Buffered`: sem trim não há como
garantir gapless.

## 3. Trim

`mp4::trim_from_init` lê o `moov` do init em memória e devolve `priming` e
`length` do primeiro edit com `media_time >= 0`, com fallback para `iTunSMPB`.
O trim vive no init, não no segmento.

`StreamBounds` guarda `delay` e `length` em frames de saída do decoder. O
`StreamSource` usa os dois em:

| Operação | `skip` | `limit` |
| --- | --- | --- |
| `open` | `delay` | `length` |
| `seek(target)` | `target + delay - segment_start` | `length - target` |
| `reload` | `delivered + delay - segment_start` | `length - delivered` |

`total_frames` prefere `length` do trim e cai para a duração do MPD. O início de
segmento é convertido com arredondamento, não truncamento, para não deslocar o
seek em um frame por erro de ponto flutuante.

O `elst` do init real da TIDAL vem com `duration` 0 e só `media_time` (priming),
então não há `length`. Nesse caso o `trim_from_moov` usa
`mvex/mehd` (`fragment_duration`, em vezes do `mvhd`) menos o priming como
comprimento útil. A duração deixa de depender do MPD: `total_frames`, o limite
de decode e o clamp de seek usam o valor do init.

## 4. Decode incremental

`decode_loop` continua decodificando os pacotes anteriores ao alvo para manter
o estado do codec, descarta o excedente do `skip` e trunca o último chunk no
limite. O caminho de arquivo/cache (`PcmDecoder::open_with_trim`) não muda.

## 5. HE-AAC

O PCM contínuo por segmentos é idêntico ao decode do arquivo. Seek dentro de
segmento em HE-AAC tem aquecimento de SBR/PS: até 84 LSB de diferença em ~1.270
frames nos fixtures de 1 s. É inaudível e não é bit-exato. AAC-LC é bit-exato
no seek.

Se `rusty_aac` recusar o `AudioSpecificConfig`, o decoder cai em Symphonia e
entrega o núcleo AAC-LC em 22,05 kHz. O comportamento é o mesmo do caminho de
arquivo e continua sendo degradação registrada.

## 6. Testes

Fixtures `aac-lc.mp4` e `he-aac.mp4` (MIT; aviso em `THIRD-PARTY.md`) são
partidos em init + 3 segmentos pelos limites de `styp`, sem binário novo.

Cobrem:

- PCM de init + segmentos igual ao `decode()` do arquivo nos dois codecs;
- trim vindo do init (1.024/44.100 e 3.042/44.100);
- seek AAC-LC byte-idêntico e HE-AAC dentro da tolerância de aquecimento;
- `StreamSource::open` por HTTP local para `HIGH` e `LOW`, sem fallback;
- FLAC inalterado.

## 7. Fora de escopo

- Streaming BTS por `Range`.
- Troca de qualidade ao vivo.
- EAC3/Atmos, DRM, HLS de áudio.
- Gapless entre faixas AAC e prefetch da próxima faixa.
- Correção do aquecimento de SBR no seek de HE-AAC.

## 8. Pendências

- **Config SBR recusado.** Se o `rusty_aac` recusar o `AudioSpecificConfig`
  do HE-AAC, o streaming hoje cai no decoder alternativo e entrega o núcleo
  em 22,05 kHz, perdendo a taxa de saída. Decisão: no streaming, a recusa deve
  cair para `Buffered`, que foi validado, em vez de degradar a taxa em
  silêncio. O caminho de arquivo/cache mantém a regra atual até a correção.
  Sem implementação nesta fatia.
- **Validação de `LOW`.** O HE-AAC em DASH foi medido com fixture e em smoke,
  mas falta uma faixa real do catálogo, com muitos segmentos e seek, para
  fechar a validação. Até lá, `LOW` é suportado e medido só no que a fixture
  cobre.
- **Seek em HE-AAC não é bit-exato.** O aquecimento de SBR deixa o trecho
  logo após o seek com diferença de poucos LSB por cerca de 200 ms. É
  inaudível, não muda o PCM contínuo e fica aceito; o produto não promete
  bit-perfect nesse seek.
