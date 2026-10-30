# ADR 0008 — Credenciais de app e rotação

## Contexto

O tier de reprodução pertence ao **app**, não ao usuário. Um app third-party
registrado no portal de developer recebe `PREVIEW`
(`FULL_REQUIRES_HIGHER_ACCESS_TIER`), mesmo quando a conta tem plano Max.
Medição registrada em `docs/specs/tidal/playback-v2.md`.

O acesso completo existe em três credenciais distintas:

| Credencial | Tier | Observação |
| --- | --- | --- |
| client_id do próprio app | prévia | único caminho em conformidade |
| client_id de app oficial | completo | credencial de terceiro |
| sessão do desktop oficial | completo | por usuário, expira em ~4 h |

O `ADR 0002` já isola o terceiro caso como modo legado opt-in. Falta definir
como o app escolhe e troca de credencial sem espalhar constante pelo código.

Restrições que moldam a decisão:

1. Credencial embarcada é extraível de qualquer binário.
2. Update de app tem latência de dias; configuração remota tem latência de
   minutos.
3. `redirect_uri` pertence ao client_id. Com credencial de terceiro, o
   redirect aponta para página da TIDAL e o app não recebe callback
   automático.
4. PKCE dispensa `client_secret`. Repos independentes confirmam exchange e
   refresh sem secret.

## Decisão

Centralizar credenciais em `crates/talune-api/src/credential.rs`, com lista
ordenada de candidatos e resolução em um único ponto.

```rust
pub struct Credential {
    pub client_id: &'static str,
    pub client_secret: Option<&'static str>,
    pub flow: Flow,
    pub redirect: Redirect,
    pub ceiling: Quality,
}

pub enum Flow { Pkce, Device, Session }

pub enum Redirect {
    Loopback,            // 127.0.0.1:porta
    Scheme(&'static str),// esquema próprio, ASWebAuthenticationSession
    External,            // usuário cola a URL de retorno
}
```

Regras:

- Precedência de resolução: **configuração remota → variável de ambiente →
  candidato embarcado**.
- Fallback automático para o próximo candidato em `401`, `4005` e `4033`.
- Um candidato por fluxo, em ordem de preferência; nenhum candidato é
  assumido disponível sem medição registrada.
- O log registra o índice e o teto do candidato usado, nunca o identificador
  nem o secret.
- PKCE é o fluxo padrão. `client_secret` só existe quando o candidato exigir.
- O teto declarado no candidato é hipótese; o teto efetivo vem da primeira
  resposta de playback e substitui a hipótese.

Política de produto:

- O padrão do Talune é o candidato do próprio app, em conformidade.
- Candidatos de terceiro são opt-in, isolados no mesmo módulo, e exigem
  decisão explícita do dono do produto. Não são padrão em build de release.
- Nenhum candidato de terceiro entra em repositório público, fixture ou doc.

## Consequências

- Troca de credencial passa a ser atualização de dado, não refactor.
- Revogação de um candidato degrada para o próximo sem recompilar.
- Se todos os candidatos de um fluxo forem revogados, o app só recupera com
  release ou configuração remota; o modo legado por sessão continua como
  último recurso.
- O teto de qualidade passa a ser medido, não presumido, o que corrige a
  exibição de qualidade ao usuário.
- A estrutura atende às três plataformas, inclusive iOS, onde `Scheme` e
  `External` são os únicos redirects possíveis.
