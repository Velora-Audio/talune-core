# Playback spec

Última atualização: 2026-10-31. Código: `crates/talune-api/src/v1.rs`,
`manifest.rs`; `crates/talune-playback/src/lib.rs`, `dash.rs`, `stream/`.
Detalhes de saída de áudio em [audio-engine](audio-engine.md).

## 1. Objetivo

Reproduzir faixas TIDAL com qualidade verificável e indicação honesta de
bit-perfect, sem contornar DRM.

## 2. Fluxos implementados

### 2.1 DASH segmentado (streaming)

```
cache hit? devolve arquivo e encerra
  → playbackinfo
  → recusa PREVIEW
  → manifest DASH FLAC/AAC em fMP4
  → GET init + segmento 0
  → probe Symphonia no buffer
  → fetcher em série a partir do segmento 1
  → decode em thread própria → ring PCM de 3 s
  → player puxa PCM → CoreAudio/WASAPI
  → write-through do init + segmentos em .part
```

O primeiro som sai depois de `init` + primeiro segmento. O resolver nasce
`StreamMode::Buffered`; a plataforma escolhe. A engine Windows usa
`Streaming` como padrão desde 2026-11-01 e cai para `Buffered` quando o
manifesto não é DASH FLAC/AAC ou quando a abertura do stream falha por
transporte ou decode. O app Apple ativa `StreamMode::Streaming` explicitamente.

Fallback de abertura (`TidalResolver::open`): erro de transporte
(`FetchError::Network`/`Expired`/status), erro de decode, manifesto não-DASH
ou codec fora de FLAC/AAC notifica um `StreamFallback`
(`unsupported|transport|decode`) e repete a abertura pelo caminho `Buffered`
na mesma qualidade. Erros terminais (DRM, criptografia, credencial, tier,
rate limit e cancelamento) não fazem fallback; `TierTooLow`/`Preview`
continuam descendo a escada de qualidade. A engine Windows registra o
`StreamFallback` no log.

Se a source falhar no meio da faixa, o player reabre uma vez pelo
`Resolver::open_buffered` (padrão: `open`) a partir da posição ouvida. O
`TidalResolver` usa o pipeline `Buffered` nessa reabertura. Uma segunda falha
encerra a faixa com erro.

Rebuffer: ring PCM vazio com decoder ainda aberto não é fim de faixa. Depois de
250 ms o player emite `playback.state` com `buffering: true` e publica o campo
no snapshot `status`; quando o ring volta a receber PCM, emite
`buffering: false`. `play`, `pause`, `stop`, `seek` e `next` limpam o campo
(`None`) e emitem `playback.state` quando havia valor visível. A virada de
faixa limpa o campo antes do novo `track.started`, mas o `playback.state` de
clear pode chegar depois do `track.started`. `FileSource` e `DecodedSource`
nunca reportam buffering.

### 2.2 BTS em claro (experimental, ADR 0002)

```
sessão do desktop oficial (sync-token / import-token)
  → cache hit? devolve o arquivo e encerra
  → GET /v1/tracks/{id}/playbackinfopostpaywall
  → recusa se licenseUrl/drmData/ContentProtection existir
  → manifest BTS (base64)
  → recusa se encryptionKey/keyId/encryptionType != NONE
  → download completo da primeira URL
  → grava FLAC em cache
  → decode Symphonia → PCM empacotado
  → WASAPI exclusive
```

Parâmetros do playbackinfo:

- `audioquality`: `LOW`, `HIGH`, `LOSSLESS`, `HI_RES_LOSSLESS`
- `playbackmode=STREAM`
- `assetpresentation=FULL`
- `countryCode` do `.env`

## 3. Regras de DRM

O Talune **não contorna Widevine/FairPlay/PlayReady** e **não busca licença**.
Decisão completa no [ADR 0012](../adr/0012-community-playback-drm-policy.md).

O caminho de playback recusa com erro tipado, antes de baixar áudio:

| Sinal | Erro |
| --- | --- |
| `licenseUrl` não vazio no playbackinfo | `PlaybackError::DrmUnavailable` |
| `drmData` presente no playbackinfo | `PlaybackError::DrmUnavailable` |
| `ContentProtection` em qualquer nível do MPD | `PlaybackError::DrmUnavailable` |
| BTS com `encryptionKey`, `keyId` ou `encryptionType != NONE` | `PlaybackError::Encrypted` |

Comportamento:

- Não há CDM, keystore, proxy de licença, chave embutida nem fallback que
  contorne a proteção.
- A escada de qualidade não tenta outro tier depois de `drm_unavailable` ou
  `Encrypted`. Só um tier em claro devolvido pelo servidor na mesma resposta
  pode tocar.
- O modo legado (`TidalResolver::new(..., true)` / `StreamSource::open(...,
  true)`) é recusado com `PlaybackError::Encrypted`; não existe opt-in
  `OLD_AES`.
- O cache antigo de builds que decifravam `OLD_AES` pode conter FLAC em claro.
  Ele não é usado para criar novo caminho de decifra; limpe com
  `talune cache clear` ao atualizar de uma build anterior.

## 4. Manifest BTS

Campos consumidos (`BtsManifest` em `manifest.rs`):

| Campo | Uso |
| --- | --- |
| `mimeType`, `codecs` | badge de qualidade (futuro) |
| `urls` | primeira URL é a usada; podem haver múltiplas CDNs |
| `encryptionKey` | se não vazio, recusa `Encrypted` |
| `encryptionType` | qualquer valor diferente de `NONE` recusa `Encrypted` |
| `keyId` | se não vazio, recusa `Encrypted` |

- A URL é assinada; não logar query string (o CLI imprime só scheme/host/path).
- Cache do áudio em claro: `%LOCALAPPDATA%\Talune\<id>.flac`.
- `security_token()` foi removido; o `keyId` não é mais exposto para derivação.
- Testes unitários cobrem parse BTS claro e recusa de cifra
  (`manifest_tests.rs`).

## 5. Descriptografia

Não existe caminho de descriptografia no produto. `decryption.rs`, a master key
e as dependências `aes`/`cbc`/`ctr` foram removidos. Um manifesto BTS cifrado
recebe `PlaybackError::Encrypted`; um MPD com `ContentProtection` recebe
`PlaybackError::DrmUnavailable`.

## 6. Decode

- Symphonia 0.6.1 (features `flac`, `aac`, `isomp4`).
- DASH FLAC/AAC: decode incremental por pacote em `PcmDecoder`; a thread de
  decode enche o ring PCM e o player puxa por `Source`. AAC aplica o trim do
  `elst` do init por `skip`/limite de frames.
- BTS/cache hit: `decode_reader` decodifica o arquivo inteiro em memória
  quando o caminho buffered é usado; é o caminho **sem trim**: quem precisa de
  gapless usa `decode` (migra os MP4 trim) e `decode_reader_with_trim` explicitamente.
- Retry retomado exige `Content-Range` com início igual aos bytes já obtidos;
  desalinhado, o cliente descarta o buffer e falha típica em vez de anexar
  bytes do lugar errado.
- Saída: PCM little-endian empacotado, `S16`/`S32`.
- S16, S32 e F32 do decoder são convertidos para o store bits definido, sem
  resample.
- O caminho DASH não trata `UnexpectedEof` como fim de faixa; erro de rede vira
  `Pull::Failed`, não `TrackEnded`.
- Fase 1 aceita DASH FLAC e AAC (`HIGH`/`LOW`); init AAC sem trim cai em
  `Buffered`.

## 7. Fila

O core planeja a fila em `queue.rs`; o controller do root do Windows executa
(referência arquivada em `talune-windows/engine/src/player.rs`).

- Prefetch: a faixa `i+1` é aberta nos últimos 30 s da faixa `i`.
- Se o formato da próxima faixa é igual, o `Output` não é reaberto; escreve
  direto, sem reabrir o dispositivo.
- Se o formato muda, o output atual faz drain e abre novo.
- Shuffle, repeat e histórico pertencem ao controller do engine; a
  persistência da fila fica em `talune-library`. O engine grava o histórico a
  cada `track.ended`.
- `--shuffle` usa seed de 32 bits, Fisher-Yates e pivot na faixa atual; o
  mesmo seed reproduz a ordem.

## 8. Erros

| Situação | Comportamento atual |
| --- | --- |
| 401 na API (`subStatus` `11001..=11003` ou ausente) | `PlaybackError::CredentialRevoked`; com `TokenSource` há uma renovação e uma repetição; o refetch de segmento vira `SourceError::Network("unauthorized")` |
| 403 na API | `PlaybackError::TierTooLow`, `GeoBlocked` ou `Unavailable`, conforme `subStatus` |
| 429 em `playbackinfopostpaywall` | `PlaybackError::RateLimited`; respeita `Retry-After` com teto de 10 s, até 3 tentativas |
| 429 em segmento | `FetchError::RateLimited`; respeita `Retry-After` com teto de 10 s, até 3 tentativas |
| 404 no segmento | `FetchError::Status { status: 404, segment }`, mensagem sem URL |
| rede, timeout ou 5xx no segmento | retry com backoff exponencial dentro de janela de 10 s; depois `FetchError::Network`/`FetchError::Status`, sem URL |
| 403/410/404 ou rede no init ou no segmento 0 | `playback_info` refeito uma vez, plano DASH refeito, init e segmento 0 baixados de novo; sem segunda tentativa |
| manifest sem URL | erro `manifest sem URL` |
| `licenseUrl`/`drmData` no playbackinfo | `PlaybackError::DrmUnavailable`, sem download |
| `ContentProtection` no MPD | `PlaybackError::DrmUnavailable`, sem segmento |
| BTS com `encryptionKey`/`keyId`/`encryptionType != NONE` | `PlaybackError::Encrypted`, sem download |
| modo legado pedido (`legacy=true`) | `PlaybackError::Encrypted`, sem rede |
| WASAPI recusa formato | erro `formato exclusivo` |
| Dispositivo não encontrado | erro `dispositivo não encontrado: <nome>` |
| Resposta curta no probe | erro `resposta curta` |
| Token expirado sem refresh | `token expirado; faça login novamente` |

## 9. Bit-perfect

Definição do app: formato enviado ao dispositivo == formato decodificado, sem
resample, sem DSP, sem mixagem do SO.

Indicador atual: linha impressa pelo CLI no formato
`device: <nome> · <Hz> · <ch> · <bit> · BIT-PERFECT | FORMAT CONVERTED`.
O formato negociado pertence ao `Output` do áudio nativo
(`talune-audio/windows` e `talune-audio/apple`); o player compartilhado
(`talune-player`) só consome `Source` pelos traits `Output`/`OutputFactory`. Sem
conversão no core (ver [audio-engine](audio-engine.md)).

## 10. Critérios de aceite

- `probe` retorna `fLaC` e `licenseUrl` vazio.
- playbackinfo com `licenseUrl`/`drmData` retorna `DrmUnavailable` sem GET de
  áudio.
- MPD com `ContentProtection` retorna `DrmUnavailable` sem segmento.
- BTS com `keyId` retorna `Encrypted` sem GET de áudio.
- Faixa 44.1/16 toca em 44.1/16 no WASAPI exclusive.
- Fila com várias faixas do mesmo álbum não reabre o dispositivo entre faixas.
- Nenhum log contém token ou URL assinada.

## 11. Fora de escopo

- Atmos, MQA, vídeo, Widevine/FairPlay, offline, letras sincronizadas.
- Streaming BTS por `Range` (só DASH em fMP4 na fase 1).
