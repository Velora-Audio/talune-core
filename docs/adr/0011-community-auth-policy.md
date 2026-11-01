# ADR 0011 — Política de autenticação da comunidade

- Status: aceito
- Data: 2026-10-31
- Contexto: `docs/specs/auth.md`, `docs/specs/credentials.md`,
  `docs/specs/security.md`, `labs/auth-specs/2026-10-31-uapp-tidal-login-auth.md`,
  `labs/auth-specs/tidal-auth-e-playback.md` e `labs/installers/Tidal/uapp-re.md`
- Substitui parcialmente: [ADR 0010](0010-auth-market-standard.md) no que diz
  respeito a storage, refresh e política de client ID

## Contexto

O levantamento de 25 clientes em `labs/refs`, dos artefatos oficiais em
`labs/installers/Tidal` e do UAPP mostra o mesmo desenho:

- Authorization Code + PKCE S256 é o fluxo dos clientes que tocam áudio.
- Device code existe, mas o cliente de device não recebe o escopo de playback.
- O tier é concedido ao client OAuth, não à conta. Um client de terceiro recebe
  preview; um client mobile oficial recebe FULL.
- Quase todos os clientes da comunidade usam um client ID público de app da
  TIDAL. Nenhum registra client próprio na v1.
- O UAPP esconde o client ID em código nativo e não usa `client_secret`. O que
  o diferencia é o entitlement do client, não uma técnica de login.
- Storage varia de keyring do SO a JSON em texto claro. Os clientes maduros
  usam keyring e refresh single-flight.

O Talune já adotou o client ID Android público e o fluxo PKCE mobile. Esta ADR
fecha a política para o caminho de comunidade sem copiar código de terceiro.

## Decisão

### 1. Fluxo

- Authorization Code + PKCE público S256 como padrão.
- `state` obrigatório e validado em loopback e colagem.
- Browser do sistema. Loopback (`127.0.0.1`, `localhost` ou `[::1]`) para app
  próprio registrado no portal; redirect externo com colagem para clientes
  mobile; device code só para catálogo, validação de sessão e TV.
- Sem WebView de login, sem implicit flow, sem `client_secret` no caminho
  público.
- Nenhum segredo, token ou URL assinada em log, fixture ou doc.

### 2. Client ID

- O default continua sendo o client ID Android público já adotado pelo projeto.
  Ele é identificador OAuth, não token, e não é segredo.
- O valor não é documentado, logado nem usado como credencial secreta. A
  constante fica em `config.rs` e pode ser sobrescrita por `TIDAL_CLIENT_ID`.
- Não usar o client ID ou qualquer valor do UAPP, do desktop oficial ou de
  outro app de terceiro. A única exceção é o client Android público já
  decisão anterior deste projeto.
- Client próprio registrado no portal é permitido e recomendado quando houver
  tier compatível; o tier de terceiro é menor.
- Device client continua separado e restrito a catálogo/TV.

### 3. Token e storage

- Keyring/cofre do SO em todas as plataformas.
- Access token só em memória.
- Refresh token, `expires_at`, `token_type`, `scope` e `client_id` no cofre.
- Arquivo `0600` é fallback explícito de CLI/dev, nunca padrão de app.
- Windows: DPAPI/Credential Manager pertencem a `talune-windows`; o core só
  recebe o `SecretStore` injetado.
- macOS/iOS: Keychain nativo injetado pelo app; Android: Keystore +
  EncryptedSharedPreferences injetado pelo app; Linux: Secret Service.
- `Auth::new(config, store)` exige o cofre. `default_store()` é atalho de
  CLI/dev e não decide storage de app distribuído.
- Token sem refresh (`sync-token`, `import-token`) não pode ser reemitido. Para
  não quebrar o diagnóstico legado, esse caso mantém o access no cofre. É
  exceção explícita, isolada e removível.
- Migração de `tokens.json` em claro é única: cofre válido vence, legado válido
  é migrado e apagado, cofre corrompido sem legado é erro claro.

### 4. Renovação

- Refresh single-flight por instância de `Auth`.
- 401 → um refresh → um retry, sem refresh em cadeia.
- 429 com `Retry-After`, teto de 10 s e três tentativas nas leituras v1 e no
  `playback_info`. Token endpoint não faz retry automático de 429.
- `Auth` implementa `TokenSource`; o `V1Client` pode renovar sem conhecer o
  cofre.

### 5. Escopos e tier

- Default `r_usr w_usr`.
- Token de app de terceiro pode vir com `at: THIRD_PARTY` e preview de 30 s.
- O tier efetivo é o que o servidor devolve; não existe contorno técnico. A
  qualidade pedida é um pedido, não garantia.
- `client_credentials` não serve para playback e não é fallback de
  `valid_tokens`.

## Risco de ToS e impersonação

O client ID Android público não pertence ao Talune. Reutilizá-lo é
impersonação de cliente perante a TIDAL:

- O tier e o entitlement são concedidos ao app dono do ID, não ao Talune.
- A TIDAL pode rotacionar, revogar ou bloquear o ID a qualquer momento. Isso
  quebra o login de todos os usuários até release ou override.
- O uso pode violar os Termos de Serviço e resultar em restrição ou banimento
  da conta, além de quebra sem aviso.
- Não há garantia de disponibilidade, tier, qualidade ou continuidade.
- Não há caminho técnico limpo para tier full sem client registrado e
  autorizado. Registrar client próprio é o caminho de menor risco, com o tier
  que a TIDAL conceder.
- O valor do ID não é segredo, mas também não deve ser caçado, publicado ou
  trocado por valores do UAPP ou do app oficial.

Mitigação: override por ambiente, detecção de `invalid_client`, procedimento de
rotação documentado em `credentials.md`, nenhum log de client ID, nenhum
secret embutido e decisão de distribuição separada. O modo legado por sessão do
desktop continua com risco próprio (ADR 0002) e não é a saída para este risco.
O leitor de IndexedDB e o comando `sync-token` ficam atrás da feature
`legacy-desktop-session`, desligada por padrão; o release não os inclui.

## Consequências

- Instalação nova autentica sem `.env`.
- O app distribuído precisa injetar o cofre da plataforma; o default de CLI não
  serve.
- Access token não fica em disco no caminho refreshable. Reinício exige refresh,
  que é automático.
- Sessão legada sem refresh continua persistida por exceção e expira em ~4 h.
- Troca de client derruba a sessão: token pertence ao client que o emitiu.
- O core não implementa DPAPI, Credential Manager, Keychain nativo de app,
  Custom Tabs nem `ASWebAuthenticationSession`; isso pertence aos repos de
  plataforma.

## Limites

- Sem certificate pinning no host de auth.
- Sem `update_client`: trocar de credencial exige novo login.
- Sem DPAPI/Credential Manager no core.
- Sem UI, browser integrado ou intents de plataforma no core.
- Tokens de device não tocam playback.
- O client ID público pode ser bloqueado; nenhum código contorna isso.

## Proveniência

A decisão foi informada por leitura de `labs/auth-specs/`,
`labs/installers/Tidal/uapp-re.md`, do RAG em
`labs/installers/Tidal/rag/` e das fichas em `labs/refs/refs.json`. Nenhum
código, string, fixture, client ID ou secret de terceiro foi copiado. As
referências GPL, BUSL, proprietárias ou sem licença serviram apenas para
entender comportamento e protocolo. A implementação no core é própria.
