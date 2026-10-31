# ADR 0010 — Autenticação no padrão dos clientes de mercado

## Contexto

Levantamento de 24 clientes em `labs/refs` e dos artefatos oficiais em
`labs/installers/Tidal`:

| Prática | Quantos usam |
| --- | --- |
| PKCE (`code_challenge`) | 15 de 24 |
| Device code (`urn:ietf:params:oauth:grant-type:device_code`) | 16 de 24 |
| client id mobile `6BDSR…` | 8 |
| client id device `fX2Jx…` | 8 |
| token em keyring do SO | 8 |
| client secret embutido | 10 |
| `client_credentials` | 4, nenhum para playback |

O app oficial Android usa `auth.tidal.com/v1/oauth2/token` com o próprio
client id e suporta device authorization no SDK. O desktop usava cliente interno
e FLAC `OLD_AES`; esse caminho foi removido pelo
[ADR 0012](0012-community-playback-drm-policy.md). O Android usa
Media3/MediaDrm para CENC.

Constatado em teste: o cliente de device não recebe o escopo `playback`, então
`playbackinfo` responde `403 subStatus 11004`. O cliente mobile entrega
`playback r_usr` e devolve DASH/FLAC sem `licenseUrl`.

## Decisão

Adotar o padrão dominante entre os clientes que tocam áudio:

- **Fluxo padrão:** Authorization Code + PKCE S256 com redirect externo
  (`https://tidal.com/android/login/auth`) e colagem da URL de retorno.
- **client id padrão:** mobile `6BDSR…`, identificador, não segredo.
- **Escopos padrão:** `r_usr w_usr`.
- **Sem client secret** no caminho padrão.
- **Refresh token** rotativo, access de 4 h.
- **Token no cofre do SO** (`SecretStore`), nunca em JSON em claro.
- **Override por ambiente** (`TIDAL_CLIENT_ID`, `TIDAL_REDIRECT_URI`,
  `TIDAL_SCOPES`) para usar app próprio, device code ou loopback.

O fluxo de loopback continua disponível para app registrado no portal de
developer; o CLI escolhe automaticamente entre loopback e colagem conforme o
`redirect_uri`.

## Consequências

- Instalação nova autentica sem configurar `.env`.
- Revogação ou rotação do identificador quebra o login até atualização ou
  override por ambiente; o modo legado por sessão do desktop continua como
  último recurso.
- Nenhum segredo é embarcado; apenas identificador público.
- Risco de termos permanece: o identificador é de um cliente oficial da TIDAL,
  não do Talune. Registrado aqui de forma explícita.
- O caminho de device continua disponível para catálogo e para dispositivos
  sem teclado, mas não para playback.
