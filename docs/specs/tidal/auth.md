# Protocolo v1 — auth

Resumo operacional. Detalhes em [docs/specs/auth.md](../auth.md).

## Authorize

```
GET https://login.tidal.com/authorize
  ?response_type=code
  &client_id=...
  &redirect_uri=...
  &code_challenge_method=S256
  &code_challenge=...
  &state=...
```

## Token

```
POST https://auth.tidal.com/v1/oauth2/token
Authorization: Basic base64(client_id:client_secret)
Content-Type: application/x-www-form-urlencoded

grant_type=authorization_code
code=...
redirect_uri=...
code_verifier=...
```

Refresh:

```
grant_type=refresh_token
refresh_token=...
```

Client credentials:

```
grant_type=client_credentials
```

## Observações

- `client_credentials` não tem access tier para v1; retorna 401/6004.
- Device login não está disponível para apps externos.
- Redirect precisa estar registrado no TIDAL Developer.
