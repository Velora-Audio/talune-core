# Usuário da sessão na biblioteca (usuario-da-sessao-na-biblioteca)

Data: 2026-11-10. Repo: `talune-core` (composição em `talune-client`). Contrato:
wire 1.22, sem mudança. Skills: `debugging-and-error-recovery`,
`api-and-interface-design`, `security-best-practices`. Complementa
[auto-sync-colecao](2026-11-10-auto-sync-colecao.md) §1.1.

## 1. Sintoma

`library.sync` falhava com `404 Not Found em https://api.tidal.com/v1/users//favorites/tracks`.
As contagens ficavam zeradas e a Coleção mostrava "Não foi possível carregar".

## 2. Causa raiz

O composition root chamava `Dispatcher::with_api(client, "")`
(`talune-client/engine/src/root.rs` e `mac.rs`), então `api_user` era
`Some("")`. `library.sync`, `library.save` e `library.remove` usavam esse valor
direto em `users/{user}/favorites/...` e `V1Client::favorite_*` não validava o
segmento. O id existia o tempo todo: é o claim `uid` do access token
(`talune_api::token_user_id`, já usado pelo CLI), mas nenhum ponto do engine o
lia. `AuthState` e `StoredTokens` não carregam o id, e o token só existe depois
do login, então um valor fixado na partida (deslogado) não serve.

## 3. Decisão

O id vem do token vivo da sessão e é resolvido no core, a cada chamada (R1, R2 do
ADR 0005); o cliente não conhece nem repassa o id.

- `V1Client::session_user_id()`: lê o token do `TokenSource` (token após login ou
  refresh) e, sem ele, o token do cliente; devolve o `uid` só se for segmento
  seguro (`[A-Za-z0-9_-]+`). Sem sessão ou com token opaco, `None`. Nunca devolve
  nem registra o token.
- `Dispatcher::with_session_api(client)`: injeta o cliente sem id fixo. O
  composition root usa este método no Windows e no macOS. `with_api(client, user)`
  segue para id explícito; id vazio ou em branco cai na sessão.
- `library.sync`, `library.save` e `library.remove` resolvem o usuário antes de
  qualquer rede. Sem id: `unauthorized` ("sessão necessária"), sem requisição.
- `V1Client::favorite_*`, `add_favorite` e `remove_favorite` recusam usuário
  vazio ou fora do segmento seguro antes de montar a URL (defesa em
  profundidade): nunca existe `users//`. `favorite_*` devolvem erro local;
  `add_favorite` e `remove_favorite` devolvem `FavoriteError::Unauthorized`.
- A capability `library.write` e o `saved` do catálogo passam a depender só do
  cliente de API e da biblioteca; antes dependiam de `api_user`, que sempre
  estava `Some` no root.

O cliente não muda: `colecaoSync` já trata `unauthorized` como convite de login
(`exigeLogin`).

## 4. Testes

`talune-api` (`v1.rs`): `session_user_id` com `uid` string e numérico, com token
vivo vindo do `TokenSource` após a partida deslogada, sem sessão e com token
opaco; `favorite_*`/`add_favorite`/`remove_favorite` com usuário vazio, em
branco, `../admin`, `a/b` e `a?b` não fazem requisição; caminho feliz monta
`users/777/favorites/tracks`.

`talune-engine-dispatch` (`tests/dispatch.rs`): `library.sync` com sessão pede
`/users/777/favorites/{tracks,albums,artists,playlists}` e nenhuma URL com `//`;
sem id (token vazio ou opaco) responde `unauthorized` sem requisição e sem
vazar o token; `with_api(client, "")` cai na sessão; `library.save` e
`library.remove` sem id respondem `unauthorized` sem requisição; `library.save`
com sessão usa o id do token.

## 5. Validar no app real (fica com o dono)

1. Logar no app e abrir a Coleção. O sync deve sair do erro e as contagens do
   rail (`library_stats`) devem ficar maiores que zero para uma conta com
   favoritos.
2. Conferir o id: o engine não tem log de requisição (não verificado) e nunca
   deve imprimir o token. Para ver a URL, use um proxy de depuração (por exemplo
   mitmproxy) e confira que as quatro requisições são
   `.../v1/users/<número>/favorites/<tracks|albums|artists|playlists>`, com o
   número igual ao id da conta TIDAL. O `uid` está no payload do access token
   (segunda parte do JWT); não cole o token em issue, log ou doc.
3. Deslogado, a Coleção mostra o convite de login e não faz requisição ao TIDAL.

## 6. Fora de escopo

- Banco por usuário (`library-{uid}.sqlite`) e rebind no login: o banco segue um
  arquivo único por máquina, então trocar de conta ainda mistura espelhos
  (pendência de [auto-sync-colecao](2026-11-10-auto-sync-colecao.md) §1.1).
- Expor o id em `auth.status`: o contrato não tem o campo e a UI não precisa dele.

## 7. Não verificado

- Rede real do TIDAL: nenhum `library.sync` contra `api.tidal.com` foi executado;
  os testes usam servidor local. Supõe-se que o access token do login tenha o
  claim `uid`, como o CLI já supõe (`token_user_id` em `talune-cli`).
- `engine/src/root.rs` (Windows) não compila neste Mac; a troca é a mesma do
  `mac.rs`, que compilou e passou no gate.
