# Playback spec

Última atualização: 2026-10-31. Código: `crates/talune-api/src/v1.rs`,
`manifest.rs`, `decryption.rs`; `crates/talune-playback/src/lib.rs`.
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
  → manifest DASH FLAC em fMP4
  → GET init + segmento 0
  → probe Symphonia no buffer
  → fetcher em série a partir do segmento 1
  → decode em thread própria → ring PCM de 3 s
  → player puxa PCM → CoreAudio/WASAPI
  → write-through do init + segmentos em .part
```

O primeiro som sai depois de `init` + primeiro segmento. `StreamMode::Buffered`
continua o default até a validação de Windows; o app Apple ativa
`StreamMode::Streaming` explicitamente.

Rebuffer: ring PCM vazio com decoder ainda aberto não é fim de faixa. Depois de
250 ms o player emite `playback.state` com `buffering: true` e publica o campo
no snapshot `status`; quando o ring volta a receber PCM, emite
`buffering: false`. `play`, `pause`, `stop`, `seek` e `next` limpam o campo
(`None`) e emitem `playback.state` quando havia valor visível. A virada de
faixa limpa o campo antes do novo `track.started`, mas o `playback.state` de
clear pode chegar depois do `track.started`. `FileSource` e `DecodedSource`
nunca reportam buffering.

### 2.2 BTS legado (experimental, ADR 0002)

```
sessão do desktop oficial (sync-token / import-token)
  → cache hit? devolve o arquivo e encerra
  → GET /v1/tracks/{id}/playbackinfopostpaywall
  → manifest BTS (base64)
  → download completo da primeira URL
  → se keyId: deriva chave OLD_AES e decifra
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

O Talune **não contorna Widevine/FairPlay**.

No modo legado experimental, o BTS pode vir com `encryptionType: OLD_AES` e
`keyId`. Esse caminho é permitido apenas com sessão própria do usuário, como
modo opt-in e sem redistribuição (ADR 0002).

Se qualquer condição abaixo for verdadeira em um cenário não coberto pelo
OLD_AES, o caminho recusa a faixa:

- `licenseUrl` presente e não vazio;
- `manifestMimeType` fora de `application/vnd.tidal.bts`;
- DRM de vídeo (Widevine/FairPlay);
- URL de áudio responde 403/DRM desconhecido.

Comportamento: erro explícito, sem tentar CDM.

## 4. Manifest BTS

Campos consumidos (`BtsManifest` em `manifest.rs`):

| Campo | Uso |
| --- | --- |
| `mimeType`, `codecs` | badge de qualidade (futuro) |
| `urls` | primeira URL é a usada; podem haver múltiplas CDNs |
| `encryptionKey` | marca `encrypted()` |
| `encryptionType`, `keyId` | `security_token()` para derivar chave OLD_AES |

- A URL é assinada; não logar query string (o CLI imprime só scheme/host/path).
- Cache do áudio decifrado: `%LOCALAPPDATA%\Talune\<id>.flac`.
- Testes unitários cobrem parse BTS com e sem `encryptionKey`
  (`manifest_tests.rs`).

## 5. Descriptografia OLD_AES

`decryption.rs` (testado):

1. `keyId` é base64: `[16 bytes IV][ciphertext]`.
2. O IV decifra com AES-256-CBC usando a master key pública; o plaintext
   entrega `key[16]` + `nonce[8]`.
3. O payload usa AES-128-CTR (`Ctr64BE`) com IV = nonce + zeros.

A master key é pública e não é segredo do usuário.
O caminho é usado só quando `keyId` está presente no manifest e o chamador
passa `prepare_legacy` ou liga `TALUNE_LEGACY=1`. O padrão recusa a faixa
criptografada.

## 6. Decode

- Symphonia 0.6.1 (features `flac`, `aac`, `isomp4`).
- DASH FLAC: decode incremental por pacote em `PcmDecoder`; a thread de decode
  enche o ring PCM e o player puxa por `Source`.
- BTS/cache hit: `decode_reader` decodifica o arquivo inteiro em memória
  quando o caminho buffered é usado.
- Saída: PCM little-endian empacotado, `S16`/`S32`.
- S16, S32 e F32 do decoder são convertidos para o store bits definido, sem
  resample.
- O caminho DASH não trata `UnexpectedEof` como fim de faixa; erro de rede vira
  `Pull::Failed`, não `TrackEnded`.
- Fase 1 aceita DASH FLAC. DASH AAC (`HIGH`/`LOW`) cai em `Buffered`.

## 7. Fila

O core planeja a fila em `queue.rs`; o engine Windows executa em
`talune-windows/engine/src/player.rs`.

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
| `keyId` ausente + `encryptionKey` presente | baixa cifrado e falha no decode |
| WASAPI recusa formato | erro `formato exclusivo` |
| Dispositivo não encontrado | erro `dispositivo não encontrado: <nome>` |
| Resposta curta no probe | erro `resposta curta` |
| Token expirado sem refresh | `token expirado; faça login novamente` |

## 9. Bit-perfect

Definição do app: formato enviado ao dispositivo == formato decodificado, sem
resample, sem DSP, sem mixagem do SO.

Indicador atual: linha impressa pelo CLI no formato
`device: <nome> · <Hz> · <ch> · <bit> · BIT-PERFECT | FORMAT CONVERTED`.
O formato negociado pertence ao `Output` do engine (`talune-windows/engine`,
`talune-apple/native`); o player compartilhado (`talune-player`) só consome
`Source` pelos traits `Output`/`OutputFactory`. Sem conversão no core
(ver [audio-engine](audio-engine.md)).

## 10. Critérios de aceite

- `probe` retorna `fLaC` e `licenseUrl` vazio.
- `decrypt-probe` confirma magic `fLaC` após decifrar.
- Faixa 44.1/16 toca em 44.1/16 no WASAPI exclusive.
- Fila com várias faixas do mesmo álbum não reabre o dispositivo entre faixas.
- Nenhum log contém token ou URL assinada.

## 11. Fora de escopo

- Atmos, MQA, vídeo, Widevine/FairPlay, offline, letras sincronizadas.
- Streaming BTS por `Range` (só DASH em fMP4 na fase 1).
