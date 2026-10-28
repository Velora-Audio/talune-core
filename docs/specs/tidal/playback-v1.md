# Protocolo v1 — playback

Detalhes em [docs/specs/playback.md](../playback.md).

## Request

```
GET https://api.tidal.com/v1/tracks/{id}/playbackinfopostpaywall
  ?audioquality=LOSSLESS
  &playbackmode=STREAM
  &assetpresentation=FULL
  &countryCode=BR
Authorization: Bearer <user token>
```

## Response relevante

```json
{
  "trackId": 123,
  "audioQuality": "LOSSLESS",
  "audioMode": "STEREO",
  "assetPresentation": "FULL",
  "manifestMimeType": "application/vnd.tidal.bts",
  "manifest": "<base64>",
  "licenseUrl": null
}
```

## Manifest decodificado

```json
{
  "mimeType": "audio/flac",
  "codecs": "flac",
  "encryptionKey": null,
  "urls": ["https://..."]
}
```

## Regra

- `licenseUrl` vazio + sem `drmData` = FLAC.
- `encryptionType: OLD_AES` + `keyId`: modo legado experimental (ADR 0002),
  somente com sessão própria.
- Widevine/FairPlay/DRM de vídeo: recusar; não contornar.
