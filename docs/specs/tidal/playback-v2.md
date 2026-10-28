# Protocolo v2 — trackManifests

Fonte: `https://openapi.tidal.com/v2`.

## Request

```
GET /v2/trackManifests/{trackId}
  ?adaptive=false
  &formats=FLAC_HIRES
  &formats=FLAC
  &manifestType=MPEG_DASH
  &uriScheme=HTTPS
  &usage=PLAYBACK
Authorization: Bearer <user token>
Accept: application/vnd.api+json
```

## Response

```json
{
  "data": {
    "id": "1550546",
    "type": "trackManifests",
    "attributes": {
      "uri": "https://im-cf.manifest.tidal.com/...mpd",
      "formats": ["FLAC"],
      "trackPresentation": "FULL",
      "drmData": null,
      "hash": "..."
    }
  }
}
```

## Observações

- `drmData` ausente = sem DRM declarado.
- `trackPresentation` pode ser `PREVIEW`.
- `previewReason` explica o bloqueio:
  - `FULL_REQUIRES_SUBSCRIPTION`
  - `FULL_REQUIRES_PURCHASE`
  - `FULL_REQUIRES_HIGHER_ACCESS_TIER`
- `manifestType` só aceita `HLS` e `MPEG_DASH`.
- O token atual tem `at: THIRD_PARTY`; isso pode limitar full playback.

## Resultado do teste

Track `1550546`:

- `trackPresentation: PREVIEW`
- `previewReason: FULL_REQUIRES_HIGHER_ACCESS_TIER`
- `formats: ["FLAC"]`
- `drm: ausente`
- URI DASH em `im-cf.manifest.tidal.com`.

Conclusão: o endpoint v2 funciona, mas entrega preview para este token.
