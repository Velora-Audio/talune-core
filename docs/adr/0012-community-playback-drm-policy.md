# ADR 0012 — Política de playback comunitário: BTS/DASH em claro e recusa de DRM

Status: aceito em 2026-10-31. Substitui o caminho `OLD_AES` do
[ADR 0002](0002-unofficial-session.md).

## Contexto

O playback do Talune usa a API v1 (`playbackinfopostpaywall`) com sessão do
desktop oficial. A pesquisa de 2026-10-31 em `labs/playback-specs`,
`labs/auth-specs` e `labs/installers/Tidal` comparou três referências:

- **UAPP**: só entende BTS em claro; não modela `encryptionType`, `keyId`,
  `licenseUrl` ou DRM de áudio.
- **TIDAL Android oficial 2.215**: entende BTS e DASH; o modelo BTS atual tem
  apenas `codecs` e `urls`, sem campos de cifra; `licenseUrl` e `drmData`
  aparecem só quando o conteúdo exige proteção.
- **Clientes da comunidade**: a política dominante é exigir BTS `NONE` ou
  recusar `ContentProtection` no DASH. Um único ref decifra `OLD_AES`, e a
  própria ficha o marca como não portável.

O `OLD_AES` é campo legado da v1. Nenhum cliente oficial atual modela esse
caminho. Mantê-lo exigiria chave, código de decifra e opt-in sem benefício:
os tiers usados pelo Talune entregam BTS/DASH em claro.

O APK oficial também contém `EAC3_JOC` para Atmos. O Talune é transporte
stereo bit-perfect e não implementa render multicanal; Atmos não muda a
política de manifesto.

## Decisão

1. **BTS e DASH em claro continuam.** BTS FLAC (download completo, cache,
   decode) e DASH FLAC (streaming por segmento, seek, ring PCM) permanecem
   como estão. `StreamMode::Buffered` continua o default.
2. **API v1 continua.** Não há migração para v2 nesta decisão.
3. **Sem Atmos neste produto.** Não pedir `EAC3_JOC`, não renderizar
   multicanal e não criar caminho de playback específico para Atmos.
4. **`licenseUrl`/`drmData`/`ContentProtection` recusam.** O playbackinfo é
   validado antes do download; o MPD é validado antes do primeiro segmento.
   O erro é tipado: `PlaybackError::DrmUnavailable`.
5. **BTS cifrado recusa.** `encryptionKey`, `keyId` ou `encryptionType`
   diferente de `NONE` produzem `PlaybackError::Encrypted`.
6. **Sem licença, CDM, keystore ou chave.** O produto não busca
   `licenseUrl`, não inicia Widevine/PlayReady/FairPlay, não usa MediaDrm e
   não embute material de chave.
7. **Sem fallback para contornar proteção.** A escada de qualidade não tenta
   outro tier depois de `DrmUnavailable`/`Encrypted`. Um tier em claro só
   toca se o servidor o devolver na mesma resposta.
8. **`OLD_AES` removido, sem opt-in.** `decryption.rs`, a master key,
   `prepare_legacy`, o comando `decrypt-probe` e as dependências
   `aes`/`cbc`/`ctr` saíram do workspace. `TidalResolver::new(..., true)` e
   `StreamSource::open(..., true)` retornam `PlaybackError::Encrypted` sem
   rede.

## Comportamento por formato

| Entrada | Resultado |
| --- | --- |
| BTS `application/vnd.tidal.bts`, sem cifra | toca; download completo, cache FLAC |
| DASH `application/dash+xml` FLAC, sem `ContentProtection` | toca; streaming por segmento |
| DASH AAC em claro | cai em `Buffered`; decode AAC-LC existente |
| `licenseUrl` não vazio | `DrmUnavailable`, sem GET de áudio |
| `drmData` presente | `DrmUnavailable`, sem GET de áudio |
| `ContentProtection` no MPD | `DrmUnavailable`, sem segmento |
| BTS com `keyId`/`encryptionKey`/`encryptionType != NONE` | `Encrypted`, sem GET de áudio |
| `legacy=true` | `Encrypted`, sem rede |

## Limites e dívida

- O cache é indexado por faixa e qualidade, sem metadado de procedência. Um
  cache criado por build anterior que decifrava `OLD_AES` pode conter FLAC em
  claro e ainda seria encontrado antes do playbackinfo. A limpeza é operacional
  (`talune cache clear`) e o versionamento do cache ficou como pendência.
- O erro tipado é preservado no `open` inicial. Um refetch de segmento que
  encontre DRM vira `SourceError::Network` com mensagem, porque o contrato do
  player não carrega `PlaybackError`.
- `denied()` continua limitado a `Preview`/`TierTooLow`; DRM e cifra não
  participam da escada.
- A sessão do desktop oficial e o `sync-token` continuam no ADR 0002. A
  remoção é só do caminho criptográfico.
- Nenhum repo de plataforma foi alterado. `TidalResolver::new` manteve a
  assinatura de dois argumentos para não quebrar `talune-windows` e
  `talune-apple`; o segundo argumento agora só pode ser usado para recusar.

## Proveniência

- `labs/playback-specs/2026-10-31-uapp-tidal-bts-drm.md`
- `labs/playback-specs/tidal-playback-pipeline.md`
- `labs/auth-specs/tidal-auth-e-playback.md`
- `labs/installers/Tidal/uapp-re.md`

Esses documentos foram usados como leitura de comportamento e protocolo. Nenhum
código, chave, ID de cliente, fixture ou trecho de terceiros foi copiado. As
referências GPL/BUSL/sem licença não foram usadas como base de implementação.
