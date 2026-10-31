# Integração community — core

Data: 2026-10-31.

## 1. Escopo

Integração local de `feat/community-auth` e `feat/community-playback` na `main`
de `talune-core`, ambas com base `d1db6dd`, mais a adaptação ao protocolo v1.4
(0.2.0). Nenhum código de terceiros foi copiado e nenhum segredo entrou no
repositório.

Ordem executada:

1. `feat/community-auth`
2. `feat/community-playback`
3. Ajuste de compilação para `StatusSnapshot.seq`
4. Documentação de integração

## 2. Decisões

### 2.1 Auth

- `Auth::new(config, store)` exige `Arc<dyn SecretStore>`; o core não escolhe
  cofre para o app distribuído. `default_store()` continua atalho de CLI/dev.
- Refresh + metadados ficam no cofre; access token só em memória no caminho
  refreshable.
- Refresh é single-flight entre clones; 401 faz um refresh e um retry; 429
  respeita `Retry-After` limitado.
- O client ID Android público é uma decisão explícita, registrada na ADR 0011.
  É identificador, não segredo. O uso desse client fora do app Android tem
  risco de ToS e de bloqueio; não é um P0 resolvido.

### 2.2 Playback

- BTS e DASH só tocam em claro. `Buffered` continua o default; `Streaming` é
  opt-in.
- `licenseUrl`, `drmData`, `ContentProtection` e BTS cifrado recusam com erro
  tipado (`DrmUnavailable`/`Encrypted`). Não há CDM, licença, chave ou
  fallback que contorne proteção.
- `OLD_AES` foi removido: `decryption.rs`, master key, `prepare_legacy`,
  comando `decrypt-probe` e dependências `aes`/`cbc`/`ctr` saíram.
  `TidalResolver::new(..., true)` agora recusa com `PlaybackError::Encrypted`.
- Atmos não está implementado. Nenhuma promessa de áudio imersivo.
- A política de DRM/ToS foi registrada, mas não declarada resolvida. O risco de
  usar endpoints e sessão não documentados continua.

### 2.3 Protocolo v1.4

- O core compila contra `talune-protocol` 0.2.0.
- `StatusSnapshot.seq` é opcional e o player preenche `None`; a sequência é
  responsabilidade do transporte/engine.
- `response.method`, `event.seq`, `volume.set`, `previous` e
  `Quality::Unknown` são aditivos e não mudam o player.

## 3. Mudanças

- `crates/talune-api/src/auth.rs`, `secret.rs`, `store.rs`, `v1.rs`: store
  injetado, refresh single-flight, retry 429, migração de `tokens.json`.
- `crates/talune-api/src/decryption.rs`: removido.
- `crates/talune-api/src/manifest.rs` e `manifest_tests.rs`: recusa de BTS
  cifrado e metadados DRM.
- `crates/talune-playback/src/{lib,resolver,dash,stream/source}.rs`: remoção do
  caminho legado e recusa de DRM antes de rede/preview.
- `crates/talune-player/src/player.rs`: `seq: None` nos dois snapshots.
- `crates/talune-cli/src/main.rs`: `Auth::new(config, store)` e remoção do
  `decrypt-probe`.
- `Cargo.lock`: `talune-protocol` 0.2.0 e remoção de `aes`/`cbc`/`ctr`.
- Docs: ADR 0011, ADR 0012, specs de auth/playback/security/cli, status, rota e
  changelog.

## 4. Conflitos e resolução

`feat/community-playback` conflitou em três documentos com o merge anterior de
auth. Resolução:

- `docs/specs/cli.md`: mantidos `sync-token` e `import-token`; `decrypt-probe`
  removido; refresh/metadados no cofre e `logout` revogando.
- `docs/specs/security.md`: união das regras (Widevine/FairPlay/PlayReady, sem
  busca de licença/CDM/chave), client ID Android permitido como identificador
  público (ADR 0011), tabela de storage única e pendências de DPAPI/Keychain/
  Keystore.
- `docs/status.md`: contagem final de testes atualizada para 182.

Nenhum conflito de código.

## 5. Testes executados

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Resultado: fmt e clippy verdes; 182 testes passando. O primeiro ciclo falhou na
compilação porque o protocolo v1.4 exige o campo `seq` nos literais de
`StatusSnapshot`; corrigido em `talune-player` com `seq: None` e repetido até
ficar verde.

## 6. Pendências

- Android: adaptar `Auth::new(config, store)` e injetar Keystore.
- Windows host: rodar `cargo test`/`clippy` do engine e validar DPAPI, DACL do
  pipe e refresh em sessão real.
- DAC real: bit-perfect e exclusive continuam sem prova em hardware.
- Protocolo: push para `origin/main` feito em 2026-10-31; tag `v1.4.0`
  pendente de review.
- Atmos não implementado; DRM/ToS não resolvidos como P0.
