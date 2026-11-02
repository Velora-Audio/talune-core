# Decoding

Última atualização: 2026-10-31. Código: `crates/talune-playback/src/lib.rs`.

## 1. Objetivo

Converter o arquivo de áudio baixado em PCM inteiro intercalado, sem resample,
sem DSP e sem dependência de UI ou dispositivo. O engine de plataforma decide
como escrever esse PCM.

## 2. Entrada e saída

- Entrada: FLAC (BTS) ou M4A/MP4 com AAC-LC/HE-AAC (DASH).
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
rusty_aac = { version = "2.0.1", default-features = false }
symphonia = { version = "0.6.1", default-features = false, features = ["flac", "aac", "isomp4", "opt-simd"] }
```

- `rusty_aac`: Apache-2.0, dependência não modificada, sem features default.
  Decodifica AAC-LC, HE-AAC v1/v2, SBR e PS.
- `symphonia`: MPL-2.0, dependência não modificada. Permanece como demuxer e
  fallback de AAC-LC.
- `flac`: FLAC 16/44.1 e 24/96.
- `aac`: fallback AAC-LC.
- `isomp4`: container MP4/M4A.
- `opt-simd`: mantém o caminho rápido de FLAC.
- Codecs e containers fora dessa lista não entram no binário.
- Avisos completos em [THIRD-PARTY.md](../../THIRD-PARTY.md).

## 4. Contrato de decode

1. Abrir o arquivo via `MediaSourceStream`.
2. Usar a extensão como hint, sem confiar nela como validação.
3. Selecionar a primeira faixa de áudio com codec conhecido.
4. Para AAC com `extra_data`, criar `rusty_aac::AacDecoder` pelo
   `AudioSpecificConfig`; usar a taxa de saída dele, que dobra no HE-AAC.
5. Sem config AAC válido, usar o decoder do Symphonia.
6. Ler packets até `next_packet()` retornar `None`.
7. Ignorar packets de outra faixa.
8. Converter cada buffer para `i16` ou `i32` conforme o store bits.
9. Serializar little-endian e anexar ao PCM.
10. Em arquivo MP4/M4A, ler a edit list e cortar priming/padding.
11. Em erro de decode, remover o cache corrompido no chamador.

A conversão para inteiro é explícita no contrato de saída. Não há resample,
mixagem ou DSP.

## 5. Limites

### HE-AAC

`rusty_aac` decodifica AAC-LC e HE-AAC v1/v2. Para HE-AAC, o decoder usa o
`AudioSpecificConfig` do MP4 e entrega PCM na taxa de saída (44,1 kHz quando o
core é 22,05 kHz), com SBR e PS reconstruídos.

O fallback para Symphonia só ocorre quando o config AAC não é aceito. Nesse
caso, `LOW` pode voltar a sair como núcleo AAC-LC; o chamador deve tratar isso
como degradação, não como HE-AAC.

### Gapless

- FLAC é gapless.
- MP4/AAC usa `edts/elst` para cortar priming e padding.
- `iTunSMPB` cobre arquivos sem edit list útil.
- `PcmDecoder` aplica o trim no arquivo e no cache, e corrige o alvo de seek.
- O streaming DASH lê o `elst` do `moov` do init e aplica `skip`/limite na
  thread de decode. Seek dentro de segmento em HE-AAC tem aquecimento de SBR
  (~200 ms) e não é bit-exato; AAC-LC é.
- Init AAC sem `elst`/`iTunSMPB` cai em `Buffered` para não perder gapless.
- O caminho de fila preenche o buffer com a próxima faixa quando o formato é
  igual; o trim do encoder agora é responsabilidade do decoder de arquivo.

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
| Config AAC inválido | fallback para AAC-LC do Symphonia |
| Edit list ausente | toca sem trim, salvo `iTunSMPB` |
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
- AAC-LC começa no primeiro frame de música e respeita a duração da edit list.
- HE-AAC sai em 44,1 kHz quando o núcleo é 22,05 kHz.
- Nenhum token ou URL no log.

## 8. Medição de referência

Release, cache quente, máquina local. A linha de AAC-LC é histórica, medida
antes da entrada do `rusty_aac`; FLAC continua no Symphonia.

| Caso | 0.5.5 | 0.6.1 | Variação |
| --- | ---: | ---: | ---: |
| FLAC 16/44.1, 65,5 MB | 668,4 ms | 631,1 ms | -5,6% |
| AAC-LC HIGH, 15 MB | 453,7 ms | 379,0 ms | -16,5% |
| FLAC 24/96, 3 s | 4,304 ms | 3,748 ms | -12,9% |

O benchmark é local e não é garantia de desempenho em outra máquina. O valor
serve para detectar regressão grosseira.

## 9. Fora de escopo

- Atmos, MQA, vídeo e DRM.
- Resample, crossfade e DSP.
- Buffer progressivo completo e seek por Range no BTS; só o retry de download
  é retomável nesta rodada.
- Decode em mobile; lá o player nativo resolve o ticket.
