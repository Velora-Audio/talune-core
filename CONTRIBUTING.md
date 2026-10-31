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

## Regras

- Nenhum segredo em código, log, fixture ou commit.
- Nenhum código GPL/AGPL no produto.
- Nenhum bypass de DRM.
- UI nativa; sem runtime web ou híbrido.
- Mudança de comportamento exige spec e teste.
- `skills-lock.json` precisa bater com `.agents/skills`.

## Review

- Um revisor lê o diff e a spec.
- CI precisa estar verde.
- Tag `vX.Y.Z` só depois do merge.

## Git e branches

- Não commite nem faça push direto na `main`.
- Use branch curta: `feat/...`, `fix/...`, `docs/...`, `test/...`, `refactor/...`, `chore/...`, `ci/...`, `build/...`, `perf/...`, `hotfix/...`, `release/...`, `audit/...` ou `integration/...`.
- Instale os hooks: `./scripts/install-git-hooks.sh` ou `.\scripts\install-git-hooks.ps1`.
- Hooks validam branch, Conventional Commits e whitespace.
- Não use `--no-verify`.
- Abra PR; o CI e o review são o gate final.
