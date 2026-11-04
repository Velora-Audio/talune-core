# AGENTS.md — Talune Core

Instruções para agentes de IA e humanos neste repositório. Leia
[docs/route.md](docs/route.md) antes de qualquer tarefa.

## 1. Papel deste repo

Este repositório contém o núcleo portátil do Talune. Ele não contém UI, não
abre dispositivo de áudio e não empacota aplicativo.

Regra de corte: se a mudança precisa de janela, device, driver, permissão de
sistema ou ciclo de vida de app, ela pertence a outro repositório.

Repos irmãos:

| Repo | Conteúdo |
| --- | --- |
| `talune-protocol` | contrato versionado, schema e fixtures |
| `talune-windows` | engine WASAPI e app WinUI 3 |
| `talune-apple` | apps macOS e iOS |
| `talune-android` | apps Android e Android TV |
| `talune-design` | tokens, tipografia e assets |

## 2. Mapa do repositório

| Caminho | Conteúdo |
| --- | --- |
| `crates/talune-api` | OAuth, tokens, v1/v2, manifests, sessão desktop |
| `crates/talune-library` | SQLite: favoritos, downloads, labels, histórico, fila |
| `crates/talune-playback` | download, cache, decode, DASH e fila |
| `crates/talune-cli` | binário `talune`, cliente de desenvolvimento |
| `docs/specs` | specs vivas por domínio |
| `docs/adr` | decisões estruturais |
| `docs/specs/tidal` | operações da API TIDAL usadas pelo produto |
| `workspace` | manifesto e bootstrap dos repos irmãos |

## 3. Comandos

Windows: toolchain `stable-x86_64-pc-windows-gnu` + MinGW nesta máquina.

```powershell
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

Antes de finalizar, os quatro precisam estar verdes. O `cargo build --release`
não é redundante: `clippy --all-targets` e `test` arrastam dev-dependencies, e a
unificação de features pode esconder feature faltando no build real. No Windows
GNU o build de release precisa de `dlltool` (binutils do MinGW) no `PATH`.

## 4. Invariantes

1. Nenhum segredo em commit, log, fixture ou doc. `.env` e `tokens.json` nunca
   entram no Git. Nunca imprimir access token, refresh token, JWT, URL assinada
   ou client secret.
2. Nenhum bypass de Widevine, PlayReady ou FairPlay.
3. `OLD_AES` foi removido do produto. Manifesto cifrado ou protegido recusa
   com erro tipado; sem chave, decifra, CDM ou opt-in.
4. Nenhum comentário novo em código, salvo protocolo complexo e pedido
   explícito. Código se explica por nomes.
5. Spec antes de código. Mudança de comportamento atualiza a spec afetada,
   `docs/status.md` e, quando aplicável, `talune-protocol`.
6. Nenhum código GPL/AGPL no binário do produto.
7. Mudanças pequenas, commits atômicos, Conventional Commits.
8. O core não recebe tipo de UI, handle de janela ou nome de device.
9. O core não devolve URL assinada. Devolve ticket opaco ao adapter.
10. O core não grava token. Recebe um `SecretStore` da plataforma.

## 5. Ordem de mudança entre repos

1. `talune-protocol`: contrato e fixtures.
2. `talune-core`: implementação e testes.
3. Apps: regenerar bindings, consumir a nova versão e rodar conformidade.

Nunca altere o contrato apenas dentro de um app. Nunca faça fork local de um
tipo do protocolo.

## 6. Skills

Skills instaladas em `.agents/skills`. Mapa em [docs/skills.md](docs/skills.md).
Invoque a skill relevante antes de tarefa grande: spec, implementação, review,
debug ou release.

## 7. Fluxo

1. Ler `docs/route.md`, `docs/status.md` e a spec do domínio.
2. Escrever ou ajustar a spec quando o comportamento muda.
3. Implementar em fatia pequena com teste.
4. Rodar fmt, clippy e test.
5. Atualizar status e rota.

## 8. Paridade entre clientes

Os clientes são pareados por form factor: `talune-windows` ↔ `talune-apple/macos`
e `talune-android` ↔ `talune-apple/ios`.

- Regra que vale para dois ou mais dos quatro clientes mora aqui, não no app:
  catálogo, auth, fila, decode e playback.
- O app só encena o estado que vem pelo contrato; texto, layout e atalho ficam
  no app.
- O transporte muda por plataforma (named pipe no Windows, FFI no macOS, iOS e
  Android), mas o comportamento não.
- Feature que muda comportamento entra na spec e nos testes deste repo antes de
  chegar a qualquer cliente.
- O que depende de áudio, device, janela, permissão de sistema ou ciclo de vida
  fica na camada nativa de cada plataforma. WASAPI e CoreAudio podem divergir sem
  quebrar a paridade de experiência.
- Recurso do TIDAL — auth, catálogo, biblioteca, faixa e fila — é implementado uma
  vez aqui e consumido pelos quatro clientes. Bug corrigido aqui corrige os
  quatro; não reimplemente no app.

## 9. Condições de parada

Pare e pergunte antes de:

- tocar em `.env`, `tokens.json`, `Cargo.toml`/lock ou histórico do Git;
- introduzir constante de credencial no código;
- implementar decryption de áudio ou reativar `OLD_AES`;
- mudar redirect URI ou scopes;
- usar `unwrap()`/`panic!` em caminho de produção;
- mover código entre repos sem atualizar dependências e CI;
- iniciar UI ou áudio de plataforma dentro deste repositório.

## 10. Bloqueios conhecidos

- **Access tier**: app de desenvolvedor recebe preview de 30 s
  (`FULL_REQUIRES_HIGHER_ACCESS_TIER`); v1 exige `r_usr`, internal-only.
- **Modo legado**: depende de sessão do desktop oficial; token expira em ~4 h.
- **Áudio**: DASH FLAC usa streaming por segmento (opt-in `StreamMode::Streaming`,
  ring PCM de 3 s); BTS legado segue sem `Range`. Default continua `Buffered`.
- **Plataforma**: WASAPI, controller e daemon vivem em `talune-windows/engine`.
  CoreAudio vive em `talune-apple/native`, validado em macOS em 2026-10-29/30
  (shared; streaming DASH 16/44, 96/24 e 192/24). WASAPI shared validado com
  `Streaming` em 2026-10-30; exclusive/DAC pendente.

## 11. Shell

Windows tem Coreutils for Windows (`winget install Microsoft.Coreutils`). Use
os comandos Unix nativos no PowerShell: `ls`, `cat`, `grep`, `find`, `xargs`,
`sort`, `tee`, `head`, `tail`, `wc`. Não traduza para `Get-ChildItem`,
`Select-String` ou cmdlets equivalentes.

Se um alias do PowerShell interceptar, chame `ls.exe`/`grep.exe` ou remova o
alias. `NUL` substitui `/dev/null`. O escape do PowerShell é crase, não `\`.
`dir`, `more`, `expand`, `kill`, `timeout` e `whoami` não são fornecidos.

## Fluxo de branches

| Branch | Papel | Origem | Destino |
| --- | --- | --- | --- |
| `main` | estável; só release e tag | `release/*` | tag |
| `develop` | integração; default branch | `feat/`, `fix/`, `docs/*` | `main` via release |
| `feat/`, `fix/`, `docs/*` etc. | trabalho curto | `develop` | PR para `develop` |
| `release/x.y.z` | estabilização | `develop` | PR para `main` |
| `hotfix/*` | correção urgente | `main` | PR para `main`, depois backmerge em `develop` |

Regras de merge:

- Feature, fix e docs entram por squash em `develop`; um PR vira um commit.
- Release entra em `main` por merge commit, seguida da tag `vX.Y.Z`.
- Hotfix entra em `main` por squash e volta em `develop` por merge.
- Nunca mergear `develop` numa feature; rebase a feature em `develop`.
- Nunca commit ou push direto em `main` ou `develop`.
- Nunca `--no-verify`.
- Branch mergeada é apagada.
- PR para `develop` exige CI verde; PR para `main` exige branch `release/*` ou `hotfix/*`.
- Não existe staging.

## Git e branches

- Crie branch curta: `feat/...`, `fix/...`, `docs/...`, `test/...`, `refactor/...`, `chore/...`, `ci/...`, `build/...`, `perf/...`, `hotfix/...`, `release/...`, `audit/...` ou `integration/...`.
- Instale os hooks locais com `./scripts/install-git-hooks.sh` (macOS/Linux) ou `.\scripts\install-git-hooks.ps1` (Windows).
- Os hooks bloqueiam commit/push em `main`/`develop`, validam Conventional Commits e checam whitespace.
- Não use `--no-verify`. Se o hook falhar, corrija a causa.
- Mudança entra por PR; o CI é o gate final. O plano gratuito do GitHub não oferece branch protection em repo privado, então o hook local é a primeira barreira e o CI é a segunda.
