# Spec: regularizar a tag `v0.2.0` do `talune-core`

Data: 2026-11-09. Tipo: versionamento/higiene (só leitura; nenhum comando de escrita executado).
Repo: `talune-core`, checkout atual `release/v1` (`cd6f7d9`).
Ref: AGENTS raiz §8 (Git) e §9 item 7 (auditoria); ADR 0003 (decisões 6, 7, 9 e tabela).

## 1. Estado verificado

- `git tag -n`: `v0.1.0` ("chore: bootstrap portable Talune core repository") e
  `v0.2.0` ("core v0.2.0: shared player, credential candidates, DASH").
- `v0.2.0` é tag anotada (`bd768e8`) que aponta `6ce0604` (merge `TALUNE-v1`, 2026-10-29).
  Contém: `talune-player` compartilhado, `credential candidates`, qualidade, DASH ampliado, ADR 0007.
- **Tag publicada**: `git ls-remote --tags origin` retorna `refs/tags/v0.2.0` (`bd768e8`) e o peel
  `6ce0604`. Vale o "nunca reescreva tag publicada" (§8 raiz + ADR 0003 decisão 6).
- `CHANGELOG.md`: só `## [0.1.0] - 2026-10-27`; **sem entrada `[0.2.0]`**. Todo o trabalho posterior
  (incluindo wire 1.19) está sob `## [Unreleased]`, que descreve "artefato MINOR `0.1.1` → `0.2.0`".
- `Cargo.toml` (`[workspace.package]`): `version = "0.2.0"` — **igual ao número da tag, mas com
  conteúdo diferente** (240 commits após `v0.2.0` até `release/v1`, ex. wire 1.19 em `aa43fb9`).
  É a divergência que a auditoria §9.7 reprova: tag sem entrada + manifesto sem tag correspondente.
- ADR 0003 decisão 7: tags `v0.2.0` sem entrada "ficam como história; não são reescritas nem precedente".
  A tabela do ADR está desatualizada para o core (`0.1.1` / wire `1.17` via `0.15.0`; hoje: artefato
  `0.2.0`, protocolo `0.17.0`, wire 1.19).

## 2. Caminho proposto (nada abaixo é executado por agente)

1. **Manter `v0.2.0` intocada** (publicada; mover/apagar/recriar é vedado).
2. **Dono adiciona nota histórica `[0.2.0] - 2026-10-29`** no `CHANGELOG.md`, descrevendo o que a tag
   contém (player compartilhado, credential candidates, DASH — ver `git show v0.2.0 --stat`),
   marcada como histórica, sem inventar gate de release (espírito da decisão 7 + pendência
   "nota histórica, não entrada de release inventada").
3. **Dono sobe o artefato atual para `0.3.0`** (MINOR em 0.x = quebra/aditivo; wire 1.19 é aditiva
   com depreciação de `cover.quality`): editar `version` em `Cargo.toml`, mover o bloco da wire 1.19
   de `[Unreleased]` para `## [0.3.0]` com data, atualizar a tabela do ADR 0003 na raiz.
   (Agente não toca `Cargo.toml`/histórico — condições de parada do AGENTS do core.)
4. **Dono cria `v0.3.0`** no commit de release em `main` (ou em `release/v1`, conforme fluxo vigente
   do repo) com CI verde, depois do passo 3. A partir daí: tag ↔ entrada ↔ manifesto batem.

Alternativa rejeitada: mover `v0.2.0` para o conteúdo atual — viola tag publicada e a decisão 7.
Alternativa rejeitada: tag retroativa para o conteúdo atual com outro número sem bump — criaria
`v0.2.x` fora de ordem sobre artefato já numerado `0.2.0`.

## 3. Comandos exatos (só o dono executa)

```bash
git show v0.2.0 --stat
git ls-remote --tags origin
# 1. editar CHANGELOG.md: adicionar nota histórica [0.2.0] - 2026-10-29 (conteúdo de 6ce0604)
# 2. editar Cargo.toml: version = "0.3.0"; editar CHANGELOG.md: [Unreleased/wire-1.19] -> ## [0.3.0] - <data>
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
git commit -m "chore(core): release 0.3.0" CHANGELOG.md Cargo.toml Cargo.lock
git tag -a v0.3.0 -m "core 0.3.0: wire 1.19"
git push origin v0.3.0
```

Sem `--no-verify`. Se o fluxo exigir release via `main`, fazer o merge de estabilização antes da tag.

## 4. Checagens da auditoria §9 item 7 (após o dono executar)

- `git show v0.2.0 --stat` inalterado (`6ce0604`); `git ls-remote --tags origin` sem `v0.2.0` novo.
- `CHANGELOG.md` tem `[0.2.0]` (histórica, 2026-10-29) e `[0.3.0]` (release real).
- Tag `v0.3.0` bate com `version = "0.3.0"` no manifesto.
- Tabela do ADR 0003 (raiz) bate com manifesto (`0.3.0`) e wire (`1.19` via protocolo `0.17.0`).
- `git status` limpo; fmt/clippy/test verdes.
