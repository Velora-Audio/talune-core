# AGENTS.md — Talune Core

Instruções para agentes de IA e humanos neste repositório. Leia
[docs/route.md](docs/route.md) antes de qualquer tarefa.

## 1. Papel deste repo

Este repositório contém o núcleo portátil do Talune. Ele não contém UI, não
abre dispositivo de áudio e não empacota aplicativo.

Regra de corte: se a mudança precisa de janela, device, driver, permissão de
sistema ou ciclo de vida de app, ela pertence a outro repositório.

Repos irmãos ativos:

| Repo | Conteúdo |
| --- | --- |
| `talune-protocol` | contrato versionado, schema e fixtures |
| `talune-audio` | áudio nativo: sidecar WASAPI, servidor do named pipe, DPAPI, armazenamento de segredo e CoreAudio |
| `talune-design` | tokens, tipografia e assets |
| `talune-client` | cliente Svelte 5 + Tauri 2: shell, UI, composition root do engine e áudio nativo de mobile |

As antigas plataformas nativas foram aposentadas e não fazem parte do
workspace.

## 2. Mapa do repositório

| Caminho | Conteúdo |
| --- | --- |
| `crates/talune-api` | OAuth, tokens, v1/v2, manifests, sessão desktop |
| `crates/talune-library` | SQLite: favoritos, downloads, labels, histórico, fila |
| `crates/talune-playback` | download, cache, decode, DASH e fila |
| `crates/talune-player` | player compartilhado: fila, preload, gapless e recuperação |
| `crates/talune-cli` | binário `talune`, cliente de desenvolvimento |
| `crates/talune-engine-pipe` | transporte do engine: pipe, framing, sessão e supervisor |
| `crates/talune-engine-dispatch` | despacho de domínio portátil (S0+S1: `status`, `queue.get`, `snapshot`; ADR 0004 da raiz) |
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
   com erro tipado; sem chave, decifração, CDM ou opt-in.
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
3. `talune-audio`: sidecar, servidor do pipe, cofre e CoreAudio.
4. `talune-design`: tokens e assets quando a mudança toca a UI.
5. `talune-client`: shell, UI e composition root.

Nunca altere o contrato apenas dentro do cliente. Nunca faça fork local de um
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

## 8. Regra no core, encenação no cliente

A regra dura de camada está no ADR 0005 da raiz
(`docs/adr/0005-hard-layer-rule-client-vs-rust.md`), com as regras R1 a R8. Aqui
valem em especial: fila, `previous` e `next`, repeat, shuffle, volume efetivo,
decisão de qualidade e normalização de metadados moram neste repo (R1, R2, R6);
na dúvida, a regra vem para o Rust (R7).

O produto tem um cliente só: Svelte 5 sobre Tauri 2, nos cinco alvos. A
paridade entre clientes deixou de ser o risco. O risco é a regra escorregar do
core para o cliente, porque não existe um segundo cliente para discordar.

- Regra que vale para mais de um alvo mora aqui, não no cliente: catálogo,
  auth, fila, decode, playback e o despacho de domínio
  (`talune-engine-dispatch`).
- O cliente só encena o estado que vem pelo contrato; texto, layout, atalho,
  composição de tela e ciclo de vida de app ficam no cliente.
- O composition root do cliente injeta dispatch e áudio. Ele não mapeia método,
  não valida parâmetro de domínio e não implementa catálogo, auth, fila ou
  decode.
- O transporte muda por plataforma — named pipe no Windows, core no processo
  atrás do plugin Tauri no mobile — mas o comportamento não.
- Feature que muda comportamento entra na spec e nos testes deste repo antes
  de chegar ao cliente.
- O que depende de áudio, device, janela, permissão de sistema ou ciclo de vida
  fica na camada nativa: `talune-audio` no desktop e plugin do cliente no
  mobile. WASAPI e CoreAudio podem divergir sem quebrar a experiência.
- Recurso do TIDAL — auth, catálogo, biblioteca, faixa e fila — é implementado
  uma vez aqui e consumido pelo cliente nos cinco alvos. Bug corrigido aqui
  corrige os cinco; não reimplemente no cliente.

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
- **Plataforma**: o sidecar WASAPI, o servidor do named pipe e o DPAPI vivem em
  `talune-audio/windows`; o CoreAudio vive em `talune-audio/apple`. O controller
  e o composition root do Windows migram para o `talune-client`. A validação foi
  feita no código hoje arquivado: CoreAudio em macOS em 2026-10-29/30 (shared;
  streaming DASH 16/44, 96/24 e 192/24); WASAPI shared com `Streaming` em
  2026-10-30; exclusive/DAC pendente.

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
| `main` | produção; única que roda CI | `staging`, `release/*` ou `hotfix/*` | tag |
| `staging` | pré-release | `develop` ou `release/*` | `main` |
| `develop` | integração; default branch | `feat/`, `fix/`, `docs/*` | `staging` |
| `feat/`, `fix/`, `docs/*` etc. | trabalho curto | `develop` | `develop` |
| `release/x.y.z` | estabilização | `develop` | `staging` e `main` |
| `hotfix/*` | correção urgente | `main` | `main` e `develop` |

Regras de merge:

- CI roda só em `push` na `main`; `develop`, `staging`, `release/*`, `hotfix/*`, feature e PR não disparam pipeline.
- O gate local é a barreira de PR: rode fmt, clippy, test e build release antes de mergear.
- Feature, fix e docs entram por squash em `develop`; um PR vira um commit.
- Release entra em `main` por merge commit, seguida da tag `vX.Y.Z`.
- Hotfix entra em `main` por squash e volta em `develop` por merge.
- Nunca mergear `develop` numa feature; rebase a feature em `develop`.
- Nunca commit ou push direto em `main`; o merge vem de `staging` ou `release/*`.
- Nunca `--no-verify`.
- Branch mergeada é apagada.
- Fluxo, versão e tag: skill `talune-release-and-versioning` na raiz e ADR 0003.

## Git e branches

- Crie branch curta: `feat/...`, `fix/...`, `docs/...`, `test/...`, `refactor/...`, `chore/...`, `ci/...`, `build/...`, `perf/...`, `hotfix/...`, `release/...`, `audit/...` ou `integration/...`.
- Instale os hooks locais com `./scripts/install-git-hooks.sh` (macOS/Linux) ou `.\scripts\install-git-hooks.ps1` (Windows).
- Os hooks bloqueiam commit/push em `main`/`develop`, validam Conventional Commits e checam whitespace.
- Não use `--no-verify`. Se o hook falhar, corrija a causa.
- O gate local é a barreira de PR; o CI roda só em push na `main`, antes da tag. O plano gratuito do GitHub não oferece branch protection em repo privado.

## Modelos e custo

Teto por 1M de tokens: input **$1,50** e output **$2,50**. Modelo acima do teto não entra em agente, default ou fallback.

| Contexto | Modelo |
|---|---|
| Leitura e análise em massa | `opencode/deepseek-v4.1-flash-free` |
| Código geral | `opencode-go/deepseek-v4.1-flash` |
| Patch pequeno/médio | `opencode-go/qwen3.8-flash` |
| Terminal/DevOps | `opencode-go/glm-5.3-flash` |
| Contexto >200K, PDF ou imagem | `antigravity-shim/gemini-4-argon-high` |
| Tarefa difícil | `opencode-go/deepseek-v4.1-flash#xhigh` |

- Nunca use `opencode-go/gemini-4-argon`. Custa $2/$10 por 1M.
- Rota de assinatura (`claude-agent`, `claude-luciana`, `antigravity-shim`) consome cota. Não é `$0`.
- Nomeie o modelo no prompt do subagente. O modelo é fixo no frontmatter.
- `max` só com pedido explícito.
