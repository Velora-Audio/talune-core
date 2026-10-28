# Status

Data: 2026-10-28. Fase: core portátil em migração; UI não iniciada.

## Feito

- OAuth PKCE, loopback, refresh e store de token.
- Cliente v1 e v2: search, track, album, playbackinfo e manifests.
- Parser BTS e probe HTTP Range.
- Caminho legado experimental com `OLD_AES` e ticket de playback.
- Decode FLAC/AAC-LC para PCM com Symphonia 0.6.1 e features mínimas.
- Regressão de decode medida: FLAC 16/24 com hash PCM estável; AAC-LC com
  diferença máxima de 1 LSB.
- WASAPI shared/exclusive, seleção de dispositivo, retry e bit-perfect.
- Fila, prefetch, cache LRU, repeat, shuffle e histórico.
- Biblioteca SQLite com favoritos, downloads, labels e fila.
- Busca multi-entidade, sugestões e correção.
- Rádio, mixes, autoplay e letras.
- CLI `talune` como cliente de desenvolvimento.
- Engine Windows `taluned` sobre named pipe.
- Contrato `talune-protocol` v0.1.

## Bloqueios

- **Access tier**: app de desenvolvedor recebe preview de 30 s. v1 exige
  `r_usr`, internal-only.
- **Modo legado**: token expira em ~4 h e não tem refresh.
- **Áudio**: download completo, decode em RAM, sem ring buffer.
- **HE-AAC**: `LOW` não tem SBR no Symphonia; não prometer áudio correto.
- **Plataforma**: sinks macOS e Linux não existem.
- **UI**: nenhuma tela.

## Pendências

- Core consumir `talune-protocol` e expor `talune-ffi`.
- Mover engine e sinks para os repos de plataforma.
- Fixtures de conformidade no CI.
- Decisão sobre HE-AAC (`LOW`).
- Cache com expiração por idade e criptografia.
- Gapless sem sleep de drain.
- Volume de hardware e release device explícito.
- Streaming por range.

## Critério para a primeira UI

- Faixa 44.1/16 sai em 44.1/16 com `BIT-PERFECT`.
- Álbum contínuo toca sem gap audível.
- DAC removido no meio não derruba o processo.
- Contrato v0.1 congelado com fixtures.
