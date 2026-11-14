# Contributing

## Fluxo

1. Descreva o problema ou a feature em uma issue.
2. Escreva ou atualize a spec em `docs/specs`.
3. Decida se o contrato muda. Se mudar, comece por `talune-protocol`.
4. Implemente em fatia pequena, com teste.
5. Rode os comandos abaixo.
6. Atualize `docs/status.md`, `docs/route.md` e `CHANGELOG.md`.
7. Commit atômico em Conventional Commits.

## Comandos

```powershell
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release -p talune-cli
```

## Target do Cargo

Não versione `build.target-dir`: caminho absoluto quebra no Windows e no CI.
Defina `CARGO_TARGET_DIR` no ambiente, apontando para um temporário do SO —
macOS: `export CARGO_TARGET_DIR="$TMPDIR/cargo-target"` em `~/.zshrc`;
Linux: `"${XDG_CACHE_HOME:-$HOME/.cache}/cargo-target"` ou `/tmp/cargo-target`;
Windows: `[Environment]::SetEnvironmentVariable('CARGO_TARGET_DIR', "$env:LOCALAPPDATA\Temp\cargo-target", 'User')` (limpo pelo Sensor de Armazenamento).

## Regras

- Nenhum segredo em código, log, fixture ou commit.
- Nenhum código GPL/AGPL no produto.
- Nenhum bypass de DRM.
- UI Svelte 5 sobre Tauri 2, com o WebView do sistema; sem Electron, Chromium
  embutido ou Node no runtime.
- Mudança de comportamento exige spec e teste.
- `skills-lock.json` precisa bater com `.agents/skills`.

## Review

- Um revisor lê o diff e a spec.
- CI precisa estar verde.
- Tag `vX.Y.Z` só depois do merge.

## Git e branches

- `main` recebe só `release/*` e `hotfix/*`, sempre por PR com merge commit e tag.
- `develop` recebe `feat/`, `fix/`, `docs/`, `test/`, `refactor/`, `chore/`, `ci/`, `build/`, `perf/` e `audit/` por PR com squash; um PR vira um commit.
- Feature sai de `develop` e volta para `develop`; rebase em `develop`, nunca merge.
- Nada de commit ou push direto em `main` ou `develop`.
- Instale os hooks: `./scripts/install-git-hooks.sh` ou `.\scripts\install-git-hooks.ps1`.
- Hooks validam branch, Conventional Commits e whitespace.
- Não use `--no-verify`.
- Abra PR; o CI e o review são o gate final.
- Branch mergeada é apagada.
- Release é `release/x.y.z` de `develop` para `main`, mais tag `vX.Y.Z`; hotfix é `hotfix/*` de `main` para `main` com backmerge em `develop`.
- Não existe staging.
