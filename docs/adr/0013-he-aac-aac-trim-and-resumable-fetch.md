# ADR 0013 — HE-AAC, trim de AAC e download retomável

- Status: aceito
- Data: 2026-10-31
- Contexto: `docs/specs/decoding.md`, `docs/specs/playback.md`,
  `docs/specs/security.md` e a referência MIT `labs/refs/CIoudGuy__tidalfast`

## Contexto

O core tocava FLAC e AAC-LC, mas tinha três lacunas visíveis no áudio:

- `LOW` da TIDAL usa HE-AAC. O Symphonia 0.6.1 decodifica o núcleo AAC-LC,
  mas não reconstrói SBR. O resultado saía na metade da taxa e sem os agudos.
- O AAC de MP4 começa com priming do encoder e termina com padding. O
  Symphonia não aplica a edit list do MP4; a faixa começava atrasada e o
  álbum contínuo ganhava silêncio.
- Um download BTS ou um segmento DASH interrompido perdia o que já tinha
  chegado e recomeçava do zero.

O Tidalfast já resolve os três pontos em código MIT. A leitura foi feita em
`src/tidal_engine/decode.rs`, `src/tidal_engine/dash.rs` e
`src/tidal_engine/buffer.rs`.

## Decisão

### 1. HE-AAC

Adotar `rusty_aac` 2.0.1, Apache-2.0, com `default-features = false`:

- `AacDecoder::with_config_bytes` recebe o `AudioSpecificConfig` que o
  Symphonia já expõe em `extra_data`.
- O decoder entrega PCM `f32` na taxa de saída; HE-AAC sobe de 22,05 kHz para
  44,1 kHz e reconstrói a banda SBR.
- AAC-LC continua no mesmo caminho, agora com o decoder que cobre os dois.
- Se o config for inválido, o código volta ao decoder AAC do Symphonia em vez
  de derrubar a faixa.

O AAC do core continua lossy e sem bits de origem. A conversão para o store
16/32 é explícita.

### 2. Trim de AAC

Adicionar `stream/mp4.rs`:

- Lê `moov/trak/mdia/mdhd` para a timescale da faixa.
- Lê `edts/elst` para priming e duração apresentada.
- Se a edit list não cortar nada, lê `iTunSMPB`.
- Converte priming e duração para frames na taxa de saída.
- `PcmDecoder` descarta o priming antes de entregar PCM e para no fim da
  duração apresentada.
- `seek_to` soma o priming ao alvo no arquivo e subtrai do frame devolvido.

O trim vale para arquivo e cache. O streaming DASH contínuo ainda não tem
índice MP4 completo antes do primeiro segmento, então segue sem trim nesta
rodada.

### 3. Download retomável

`fetch_audio` passa a:

- repetir até três vezes erros de rede, corpo interrompido, 5xx e 429;
- pedir `Range: bytes=<já recebido>-` na tentativa seguinte;
- aceitar 206 e anexar; se o servidor ignorar o Range e devolver 200, limpar e
  recomeçar;
- não repetir 4xx que não seja 429;
- manter o erro sem URL assinada.

O limite é curto e local. O buffer progressivo completo do Tidalfast continua
fora de escopo.

## Consequências

- `LOW` deixa de ser um caminho degradado silencioso.
- AAC-LC de arquivo começa no primeiro frame de música e termina no frame
  apresentado.
- Uma queda curta de rede não descarta bytes já baixados.
- Entram `rusty_aac` 2.0.1 e dois fixtures de áudio MIT; ver
  `THIRD-PARTY.md`.
- O streaming AAC contínuo ainda pode incluir priming; a correção exige
  carregar o `moov` antes de abrir o decoder ou reutilizar o índice no
  `SegmentReader`.
- O `fetch_audio` não substitui o buffer progressivo: DASH continua baixando
  segmento inteiro antes de decodificar.

## Testes

- `decodes_he_aac_at_the_sbr_rate`: HE-AAC em 44,1 kHz.
- `decodes_aac_lc_from_its_first_music_frame`: onset em 4.409–4.413 frames e
  duração de 44.100 frames.
- `stream::mp4::tests`: edit list, `iTunSMPB`, escala de frames e fixtures.
- `buffered_download_resumes_at_the_first_missing_byte`: primeira resposta
  corta em 4 bytes; segunda recebe `Range: bytes=4-` e devolve 206.
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` e
  `cargo test --workspace`.

## Proveniência

O comportamento e os testes foram estudados no Tidalfast, MIT. O parser deste
repositório é independente e cobre só o necessário para o Talune. Nenhum
client ID, secret, chave ou trecho de auth foi copiado.
