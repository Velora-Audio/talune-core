# Decoding

Última atualização: 2026-10-28. Código: `crates/talune-playback/src/lib.rs`.

## 1. Objetivo

Converter o arquivo de áudio baixado em PCM inteiro intercalado, sem resample,
sem DSP e sem dependência de UI ou dispositivo. O engine de plataforma decide
como escrever esse PCM.

## 2. Entrada e saída

- Entrada: FLAC (BTS) ou M4A/MP4 com AAC-LC (DASH).
- Saída: PCM little-endian intercalado.
- 16 bits ou menos: store 16, valid bits 16.
- Mais de 16 bits: store 32, valid bits igual ao bit depth da origem.
- 24-bit usa store 32 e valid 24 (`24/32`).
- Canais e sample rate vêm dos parâmetros da faixa; o decoder não mistura,
  não faz downmix e não aplica volume.
- O decoder pode entregar S16, S32 ou F32. O core converte para o store bits
  definido; essa é a única conversão de amostra e ela é declarada.
- O arquivo decodificado inteiro fica em memória nesta fase.

## 3. Biblioteca

```toml
symphonia = { version = "0.6.1", default-features = false, features = ["flac", "aac", "isomp4", "opt-simd"] }
```

- Licença: MPL-2.0, dependência não modificada.
- `flac`: FLAC 16/44.1 e 24/96.
- `aac`: AAC-LC.
- `isomp4`: container MP4/M4A.
- `opt-simd`: mantém o caminho rápido de decode.
- Codecs e containers fora dessa lista não entram no binário.

## 4. Contrato de decode

1. Abrir o arquivo via `MediaSourceStream`.
2. Usar a extensão como hint, sem confiar nela como validação.
3. Selecionar a primeira faixa de áudio com codec conhecido.
4. Criar `AudioDecoder` com `AudioDecoderOptions::default()`.
5. Ler packets até `next_packet()` retornar `None`.
6. Ignorar packets de outra faixa.
7. Converter cada buffer para `i16` ou `i32` conforme o store bits.
8. Serializar little-endian e anexar ao PCM.
9. Em erro de decode, remover o cache corrompido no chamador.

A conversão para inteiro é explícita no contrato de saída. Não há resample,
mixagem ou DSP.

## 5. Limites

### HE-AAC

Symphonia 0.6.1 decodifica AAC-LC, não HE-AAC/SBR. `LOW` do TIDAL usa HE-AAC.
Sem SBR, o resultado pode sair na metade da taxa ou sem os agudos.

Regra: não prometer `LOW` como áudio correto. As opções são:

1. recusar `LOW` com erro claro;
2. tocar `LOW` por decoder da plataforma;
3. integrar um decoder HE-AAC com revisão de licença e patente.

A opção 3 não entra no núcleo proprietário sem decisão explícita. AAC-LC e FLAC
seguem suportados.

### Gapless

- FLAC é gapless.
- MP4/AAC depende de edit list e trim de delay/padding.
- `AudioDecoderOptions` liga gapless por padrão, mas a cobertura de edit list
  ainda precisa de teste com álbum contínuo.
- O caminho de fila já preenche o buffer com a próxima faixa quando o formato
  é igual; isso não substitui o trim de encoder do AAC.

### Memória

O PCM é full-file. Uma faixa longa ocupa RAM proporcional à duração. Streaming
por range e ring buffer continuam pendentes.

## 6. Erros

| Situação | Resultado |
| --- | --- |
| Arquivo inexistente | erro de I/O |
| Container inválido | erro do probe |
| Faixa de áudio ausente | `faixa de áudio não encontrada` |
| Parâmetros ausentes | `parâmetros de áudio ausentes` |
| Sample rate ausente | `sample rate ausente` |
| Codec não suportado | erro do registry |
| Cache corrompido | remove o arquivo e propaga o erro |

Nenhum erro inclui token, URL assinada ou caminho de dispositivo.

## 7. Verificação

Comandos:

```powershell
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p talune-playback --example decode_bench -- "<arquivo>" 5
```

Critérios:

- `cargo fmt`, `clippy` e `test` verdes.
- FLAC 16/44.1 mantém hash PCM entre versões.
- FLAC 24/96 mantém hash PCM e reporta `bits=32`, `valid=24`.
- AAC-LC mantém duração e diferença máxima de 1 LSB.
- Nenhum token ou URL no log.

## 8. Medição de referência

Release, cache quente, máquina local.

| Caso | 0.5.5 | 0.6.1 | Variação |
| --- | ---: | ---: | ---: |
| FLAC 16/44.1, 65,5 MB | 668,4 ms | 631,1 ms | -5,6% |
| AAC-LC HIGH, 15 MB | 453,7 ms | 379,0 ms | -16,5% |
| FLAC 24/96, 3 s | 4,304 ms | 3,748 ms | -12,9% |

O benchmark é local e não é garantia de desempenho em outra máquina. O valor
serve para detectar regressão grosseira.

## 9. Fora de escopo

- HE-AAC/SBR no núcleo.
- Atmos, MQA, vídeo e DRM.
- Resample, crossfade e DSP.
- Streaming por range.
- Decode em mobile; lá o player nativo resolve o ticket.
