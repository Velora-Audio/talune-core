# Security and privacy spec

Última atualização: 2026-10-31.

## 1. Ativos

- Client secret do app de desenvolvedor.
- Access token e refresh token.
- URLs assinadas de áudio.
- Sessão (JWT) do desktop oficial — modo legado experimental.
- Biblioteca e histórico do usuário.
- Credenciais Last.fm (futuro).

## 2. Ameaças

| Ameaça | Impacto | Controle atual |
| --- | --- | --- |
| Secret em commit | crítico | `.env` no `.gitignore`; `status` mostra secret mascarado |
| Token em log | alto | nenhum comando imprime token; URL só scheme/host/path |
| Token em disco plano | médio | `SecretStore` da plataforma (Keychain no
macOS; arquivo `0600` fora dele, só para CLI dev); fora do macOS o texto
segue em disco até o DPAPI |
| URL assinada vazada | médio | CLI não imprime query string |
| MITM | alto | TLS via rustls em todas as chamadas |
| Token de terceiros vazar | crítico | nada de client id/secret de terceiros no repo |
| DRM bypass | crítico | `licenseUrl`/`drmData`/`ContentProtection`/BTS cifrado recusam com erro tipado; sem CDM, licença ou chave |

## 3. Regras

1. Nenhum segredo hardcoded.
2. Nenhum token em log, crash report ou telemetria.
3. Nenhuma URL de áudio completa em log.
4. Nenhum bypass de Widevine/FairPlay/PlayReady e nenhuma busca de licença,
   CDM ou chave.
5. Nenhum client id/secret de terceiros no repositório (inclusive o client
   interno do desktop: referir-se a ele genericamente).
6. Dependências com licença compatível (workspace proprietário; GPL/AGPL
   proibidos no binário).
7. Builds de release assinados (quando existir distribuição).

## 4. Storage

| Dado | Onde hoje | Planejado |
| --- | --- | --- |
| Tokens | `SecretStore` da plataforma (Keychain no macOS; arquivo `0600` fora
dele, só para CLI dev), com migração única do `tokens.json` legado | DPAPI/Credential Manager no Windows (dono: `talune-windows`) antes do MVP gráfico |
| FLAC em claro | `%LOCALAPPDATA%\Talune\<id>.flac`, sem expiração | LRU + limpeza ao fechar; builds antigas podem ter cache derivado de OLD_AES, limpar ao migrar |
| Secret dev | `.env` local, fora do Git | backend de login no app distribuído |

O `FileStore` fora do macOS é texto em disco com `0600`: aceitável só
enquanto o projeto é CLI de desenvolvimento. DPAPI no Windows é
pré-requisito da fase 3 e pertence a `talune-windows`; o core expõe o
`SecretStore` para injeção (`store::{load,save,clear}_tokens_with`) e mantém
o `default_store` só para o CLI dev.

## 5. Fluxo legado experimental (ADR 0002)

Riscos específicos e controles:

- O token do desktop oficial é lido por regex do IndexedDB local, somente
  leitura, sem escrever no perfil do TIDAL.
- Sem refresh: o token vale ~4 h.
- Proibido redistribuir o token, o client interno ou chave derivada.
- `import-token` só aceita stdin para o token não vazar em argv/histórico.

## 6. Privacidade

- Sem analytics no MVP.
- Crash report apenas opt-in e sem PII.
- Histórico local nunca sai da máquina.
- Last.fm só envia o necessário para scrobble.

## 7. ToS e legal

O modo legado usa endpoints não documentados e sessão do desktop oficial. Isso
viola os Termos de Serviço do TIDAL, pode resultar em banimento e quebrar sem
aviso. Decisão registrada no ADR 0002, restrita a uso pessoal e opt-in.

DRM: contornar Widevine/FairPlay é ilegal em várias jurisdições. O app não faz
isso. Conteúdo protegido recusa o caminho de playback.

O usuário é responsável pela própria conta e pelo uso do software.

## 8. Resposta a incidente

1. Revogar tokens (logout + refresh/revogação no dashboard).
2. Rotacionar client secret.
3. Remover artefato vazado.
4. Verificar logs e releases.
5. Registrar em `docs/adr/`.

## 9. Pendências de hardening

- Migrar tokens para DPAPI.
- Timeout no download do caminho de áudio (`prepare`).
- Limite/limpeza do cache FLAC plaintext.
- Secret scan no CI.
