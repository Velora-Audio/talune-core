# Qualidade adaptativa no resolver

Data: 2026-12-06. `Meter` já existia em
`crates/talune-playback/src/adaptive.rs` com `suggested_quality` testado;
esta fatia liga o medidor no `TidalResolver`, sem reestruturar o resolver.

## Regra

1. Cada download de bytes de mídia (init/segmento DASH em
   `StreamSource::open`, áudio BTS ou segmentos DASH em `prepare`) alimenta
   um `Meter` local por chamada de `open`/`open_buffered`, com
   (bytes, segundos) medidos no fetch.
2. Metadado de manifesto (resposta do `playbackinfo`/`trackManifests`) não
   alimenta o medidor: amostras sub-KB rápidas mascarariam a média e
   esconderiam uma transferência lenta real.
3. Quando a tentativa falha com erro recuperável pela classificação que já
   existe (`stream_fallback` devolve `Some`), e o medidor sugere um degrau
   abaixo para a qualidade atual, o resolver faz UMA nova tentativa nesse
   degrau antes de desistir e propagar o erro.
4. A escada de negação (`Preview`/`TierTooLow` via `next_lower`) e os erros
   terminais (DRM, cifra, credencial revogada, rate limit, cancelamento)
   não passam pelo passo adaptativo: negação continua andando na escada e
   terminal continua propagando direto.
5. `load()` (pré-decode em uma tacada) não mudou; troca de qualidade no meio
   do stream e refetch de seek/expiração continuam fora de escopo.

## Contrato

Nenhuma mensagem muda. `served_quality` continua reportando o tier que
`prepare` resolveu. Vale para todos os alvos porque a regra mora no core.

## Testes

- `adaptive_retry_steps_down_after_slow_download`: download lento de bytes
  corrompidos em `LOSSLESS` falha no decode; o medidor sugere `HIGH`; a
  tentativa seguinte pede `HIGH` e abre. Conta os `playbackinfo` por
  qualidade para provar tentativa única.
- Escada de DRM continua sem retry adaptativo
  (`drm_refusal_does_not_walk_the_quality_ladder`, sem amostras lentas).
