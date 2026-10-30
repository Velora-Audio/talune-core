# Status

Data: 2026-10-28. Fase: core portátil com player compartilhado; engine Windows e CoreAudio fora do core; UI não iniciada.

## Feito

- Credencial de app resolvida por lista (`Credential`/`Candidates`), com
  cliente público PKCE sem `client_secret`.
- Teto de qualidade medido (`Ceiling`) e `PlaybackError` com `subStatus` mapeado.
- Parser DASH com `BaseURL`, `$Time$`, `$RepresentationID$`, `$Bandwidth$`,
  `SegmentList` e recusa de `ContentProtection`.
- OAuth PKCE, loopback, refresh e store de token.
- Cliente v1 e v2: search, track, album, playbackinfo e manifests.
- Parser BTS e probe HTTP Range.
- Caminho legado experimental com `OLD_AES` e ticket de playback.
- Decode FLAC/AAC-LC para PCM com Symphonia 0.6.1 e features mínimas.
- Regressão de decode medida: FLAC 16/24 com hash PCM estável; AAC-LC com
  diferença máxima de 1 LSB.
- WASAPI shared/exclusive, seleção de dispositivo, retry e bit-perfect.
- Player compartilhado em `talune-player`: fila, repeat, shuffle da cauda,
  autoplay por rádio, preload e eventos tipados.
- Gapless no mesmo formato, sem drain e sem padding; formato diferente reabre a saída.
- Recuperação de device: até 5 tentativas a partir da posição ouvida.
- Exclusivo recusado cai para shared com `output.fallback`.
- Resolver TIDAL (`TidalResolver`) sobre o trait `Resolver`.
- 57 testes no core, incluindo 8 de integração do player com saída e resolver falsos.
- Fila e cache LRU no core; prefetch, repeat, shuffle e histórico no
  `taluned-win`.
- Biblioteca SQLite com favoritos, downloads, labels e fila.
- Busca multi-entidade, sugestões e correção.
- Rádio, mixes, autoplay e letras.
- CLI `talune` como cliente de desenvolvimento.
- Engine Windows `taluned-win` em `talune-windows/engine` sobre named pipe.
- CoreAudio movido para `talune-apple/native`.
- Core consome `talune-protocol` por path; CI faz checkout do protocolo.
- Contrato `talune-protocol` v1.2 (aditivo), já em `main`.

- Playback ponta a ponta em macOS validado em 2026-10-29: sessão do desktop, BTS FLAC `OLD_AES`, decode e saída CoreAudio (shared, 44.1 kHz/16).

## Bloqueios

- **Access tier**: app de desenvolvedor recebe preview de 30 s. v1 exige
  `r_usr`, internal-only. Estrutura de candidatos e rotação definida em
  [specs/credentials.md](specs/credentials.md) e ADR 0008; seleção ainda não
  implementada.
- **Modo legado**: token expira em ~4 h e não tem refresh.
- **Áudio**: download completo, decode em RAM, sem ring buffer.
- **HE-AAC**: `LOW` não tem SBR no Symphonia; não prometer áudio correto.
- **Plataforma**: CoreAudio ainda não compila/validado em macOS; sinks Android/Linux não existem.
- **UI**: nenhuma tela.

## Pendências

- Expor `talune-ffi`.
- Validar CoreAudio em macOS real.
- Fixtures de conformidade no CI.
- Decisão sobre HE-AAC (`LOW`).
- Cache com expiração por idade e criptografia.
- Engines Windows e Apple implementarem `Output`/`OutputFactory` e usarem `talune-player`.
- Volume de hardware e release device explícito.
- Streaming por range.
- Implementar `credential.rs`, seleção por candidato e medição de teto.

## Critério para a primeira UI

- Faixa 44.1/16 sai em 44.1/16 com `BIT-PERFECT`.
- Álbum contínuo toca sem gap audível.
- DAC removido no meio não derruba o processo.
- Contrato v0.1 congelado com fixtures.
