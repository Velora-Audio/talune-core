# Triagem de branches — 2026-10-31

Gestor de branch: GLM. Base da avaliação: `main` `10b6c66`, remoto limpo.
Ordem cross-repo respeitada: protocol mergeado antes do core.

## Branches avaliadas

| Branch | Base | Commits | Decisão |
| --- | --- | --- | --- |
| `audit/2026-10-31-core` (`c5b77fb`) | `10b6c66` (filha direta) | 6 | Merge FF em `main`, como hardening |

Nenhuma branch rejeitada. Backup pré-merge em
`/private/var/folders/9c/nvxsw1ns4s1d_rmmf2_b19f40000gn/T/opencode/talune-audit-backup-20261031`.

## Commits mergeados

- `3375fe9` `docs(core): sync specs with dash streaming and windows partial`
- `7810ef5` `fix(core): clone quality for non-copy protocol enum`
- `3ceef0b` `feat(api): accept injected secret store for platform keychains`
- `5b23e86` `fix(playback): corrupt cache falls back to network, round totals`
- `e7b7258` `test(player): drain trailing clear in gapless buffering test`
- `c5b77fb` `docs(core): audit 2026-10-31 with changes, tests and cross-repo debt`

## Testes executados antes do merge

- `cargo fmt --all --check`: verde.
- `cargo clippy --all-targets -- -D warnings`: verde.
- `cargo test`: 157 passed, 0 failed (api 46, library 3, playback 54 + 2 + 14,
  player 7 + 4 + 27).

## Limite declarado

Merge é hardening: cofre injetável, cache corrompido cai para rede,
arredondamento de frames, `spawn_blocking` no cleanup, flake de gapless.
Auth/DRM NÃO estão resolvidos por esta branch.

## P0/P1 remanescentes

Atualização 2026-10-31: itens 3 e 4 foram tratados na branch
`feat/community-playback` (ADR 0012); os demais seguem abertos.

1. `Auth` persiste por `default_store` em login/refresh; falta `Auth::with_store`
   ou equivalente (dono: repo do app). Resolvido na branch
   `feat/community-auth` com `Auth::new(config, store)`; ver ADR 0011.
2. `desktop_session` sem gate de política.
3. `licenseUrl`/`drmData` não aplicados.
4. OLD_AES (BTS legado) e client id de terceiro seguem no código; política DRM
   é decisão de produto, não desta branch.
5. `SecretStore` do Windows (DPAPI/Credential Manager) não existe; fora do
   macOS o token segue em arquivo.
6. Semântica de `Quality::Unknown` na escada de qualidade e no `Ceiling`
   (ordenação, `min`), com o protocolo.
7. FFI: `StreamInner` guarda `tokio::runtime::Handle`; dono do runtime na
   fronteira C indefinido.
8. CI do core sem `macos-latest`.
9. Commit de cache (`.part`) com I/O síncrono no caminho do fetcher.
