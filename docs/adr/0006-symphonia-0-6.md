# ADR 0006 — Symphonia 0.6 no decode portátil

Status: aceito em 2026-10-28. HE-AAC e trim de AAC foram ampliados pelo
[ADR 0013](0013-he-aac-aac-trim-and-resumable-fetch.md).

## Contexto

O core usava `symphonia` 0.5.5 com as features `flac`, `aac` e `isomp4`, mas
mantinha as features padrão ligadas. Isso trazia codecs e containers que o
produto não usa: MKV, OGG, Vorbis, ADPCM, PCM e WAV. O decode também usava a
API antiga de `SampleBuffer` e convertia todo packet para inteiro sem uma
regra explícita de formato.

A versão 0.6.1 trouxe uma API nova de buffers de áudio, decodificação com
`AudioDecoderOptions` e suporte a trim de delay/padding. A licença continua
MPL-2.0, já usada na versão anterior.

## Decisão

1. Subir `symphonia` de 0.5.5 para 0.6.1.
2. Desligar as features padrão.
3. Habilitar só `flac`, `aac`, `isomp4` e `opt-simd`.
4. Adaptar `decode` para `Probe::probe`, `AudioDecoder` e
   `GenericAudioBufferRef`.
5. Manter o contrato de saída: PCM inteiro little-endian, 16 bits quando a
   origem tem até 16 bits, 32 bits quando tem mais.
6. Converter a saída do decoder para o store bits definido, sem resample ou
   DSP. S16, S32 e F32 são aceitos na entrada do contrato.
7. Não usar FFmpeg, GStreamer ou qualquer runtime GPL/LGPL no binário.

## Alternativas

### Manter 0.5.5

Sem migração, mas sem as correções de decode, sem o trim de gapless e com os
codecs padrão que o produto não usa.

### Symphonia 0.6.1 com todas as features

Simplifica o `Cargo.toml`, mas aumenta binário, dependências e superfície de
ataque. Rejeitado.

### FFmpeg ou GStreamer

Resolve HE-AAC e mais formatos, mas adiciona runtime LGPL/GPL, processo externo
ou DLL, revisão de licença e mais peso. Rejeitado para o núcleo proprietário.

### Decoder AAC alternativo

`redlux` está parado desde 2023 e é pequeno demais para ser a aposta principal.
`oxideav-aac` e `soundkit-aac-lc` são jovens e cobrem apenas AAC-LC. Nenhum
resolve HE-AAC. Rejeitados por enquanto.

## Consequências

- O `Cargo.lock` passa a resolver Symphonia 0.6.1.
- O decode usa a API nova e compila limpo em Rust 1.99.1.
- Saem 10 pacotes de codecs/containers não usados.
- Entram dependências de SIMD/FFT (`rustfft` e auxiliares).
- O binário release cresce ~1,4%; o decode fica mais rápido.
- FLAC 16/44.1 e FLAC 24/96 mantêm o mesmo hash PCM.
- AAC-LC mantém tamanho de PCM; amostras diferem no máximo 1 LSB.
- HE-AAC/SBR continua sem suporte. `LOW` não pode ser prometido como áudio
  correto sem decoder de plataforma ou decisão de produto.
- A licença MPL-2.0 continua compatível com dependência não modificada.

## Medição

Máquina local, release, cache quente, 5 execuções para FLAC 16/44.1 e AAC-LC,
3 execuções para FLAC 24/96.

| Caso | 0.5.5 | 0.6.1 | Variação |
| --- | ---: | ---: | ---: |
| FLAC 16/44.1, 65,5 MB | 668,4 ms | 631,1 ms | -5,6% |
| AAC-LC HIGH, 15 MB | 453,7 ms | 379,0 ms | -16,5% |
| FLAC 24/96, 3 s | 4,304 ms | 3,748 ms | -12,9% |

| Métrica | Antes | Depois |
| --- | ---: | ---: |
| Pacotes únicos | 188 | 181 |
| `talune.exe` release | 20.029.272 B | 20.312.357 B |
| Testes | 22 | 23 |

O hash PCM de FLAC 16/44.1 foi `99e33414a150601d` nas duas versões. O hash de
FLAC 24/96 foi `3141fd03f297e89d` nas duas. No AAC, 21.573 de 32.790.528
amostras diferiram, todas em 1 LSB.

## Pendências

- Decidir se `LOW` (HE-AAC) será suportado, recusado ou tratado pela plataforma.
- Cobrir fMP4/DASH com demux dedicado.
- Adicionar `cargo-deny` com allowlist de licença.
