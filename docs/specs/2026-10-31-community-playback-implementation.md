# Playback comunitário — implementação 2026-10-31

Branch: `feat/community-playback`. Base: `talune-core` `d1db6dd`.
Decisão: [ADR 0012](../adr/0012-community-playback-drm-policy.md).

## 1. Escopo

Aplicar a política de BTS/DASH em claro no core:

- manter BTS FLAC, DASH FLAC, cache, seek e streaming;
- recusar `licenseUrl`, `drmData`, `ContentProtection` e BTS cifrado com erro
  tipado;
- remover `OLD_AES`, chave, decifra e opt-in;
- não buscar licença, não iniciar CDM, não usar keystore;
- não implementar Atmos.

## 2. Mudanças

### 2.1 API (`talune-api`)

- `PlaybackInfo` ganhou `drm_data: Option<Value>` e os métodos
  `drm_protected()`/`ensure_clear()`.
- `V1Client::playback_info` valida `licenseUrl`/`drmData` antes de devolver o
  manifesto. `PlaybackError` ganhou `DrmUnavailable` e `Encrypted`.
- `BtsManifest::encrypted()` agora considera `encryptionKey`, `keyId` e
  `encryptionType != NONE`; `ensure_clear()` devolve `Encrypted`.
- `security_token()` foi removido.
- `decryption.rs` foi removido; `aes`, `cbc` e `ctr` saíram do `Cargo.toml` e
  do lock.

### 2.2 Playback (`talune-playback`)

- `prepare` não tem mais `prepare_legacy`/`allow_legacy`; valida o playbackinfo
  e o BTS antes do GET de áudio.
- `DashManifest::parse` transforma `ContentProtection` em
  `PlaybackError::DrmUnavailable`, preservado pelo `anyhow`.
- `TidalResolver::new(client, legacy)` mantém a assinatura externa. Com
  `legacy=true`, `load`/`open` devolvem `Encrypted` antes da rede.
- `StreamSource::open(..., legacy=true)` também devolve `Encrypted` antes da
  rede. O caminho em claro não mudou: cache, preparo do primeiro segmento,
  fetcher, decode, ring e seek continuam iguais.
- `reload_plan` valida `ensure_clear()` no refetch.

### 2.3 CLI e exemplo

- Comando `decrypt-probe` removido.
- `ttfs_bench` perdeu `--legacy` e o ramo de decifra; manifesto cifrado agora
  falha em `ensure_clear()`.

### 2.4 Documentação

- Specs `playback`, `audio-engine`, `security`, `cli`, `testing`,
  `product`, `tidal/playback-v1`, `status`, `route`, `system`, `README`,
  `roadmap`, `AGENTS.md` e `CONSTRAINTS.md`.
- ADR 0002 marcado como substituído no ponto de `OLD_AES`; ADR 0010 atualizado.
- ADR 0012 criado com decisão, comportamento e proveniência.

## 3. Testes

Novos ou atualizados:

| Teste | Cobre |
| --- | --- |
| `rejects_license_url_and_drm_data` | `ensure_clear()` para `licenseUrl`/`drmData` |
| `clear_bts_is_allowed` | BTS sem cifra e `encryptionType: NONE` |
| `encrypted_bts_is_refused_without_a_legacy_path` | `keyId`, `OLD_AES`, `AES` → `Encrypted` |
| `playback_info_rejects_a_drm_license` | playbackinfo DRM sem retry |
| `playback_info_rejects_drm_data` | `drmData` sem retry |
| `rejects_content_protection` | MPD protegido → `DrmUnavailable` |
| `legacy_flag_is_refused` | resolver `legacy=true` → `Encrypted`, sem rede |
| `drm_refusal_does_not_walk_the_quality_ladder` | DRM não tenta tier menor |
| `legacy_stream_is_refused` | `StreamSource` `legacy=true` → `Encrypted` |

Regressão existente mantida: cache `.part`, cache quente corrompido, seek,
refetch, ring, decode, BTS→Buffered, DASH streaming e 27 testes do player.

## 4. Validação

Executado no worktree isolado:

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Resultado: 162 testes, 0 falhas; fmt e clippy verdes. A execução usou o
`talune-protocol` local disponível no worktree compartilhado.

## 5. Pendências por plataforma

### Windows (`talune-windows`)

- Nenhuma mudança de código necessária para compilar: `TidalResolver::new`
  mantém dois argumentos.
- O engine deve parar de oferecer `--legacy`/opt-in `OLD_AES` na UI/CLI e
  mostrar `DrmUnavailable`/`Encrypted` como recusa, não como erro genérico.
- Validar que o cache antigo do usuário é limpo na migração.
- Streaming DASH em exclusive/DAC continua pendente como antes.

### Apple (`talune-apple`)

- `TidalResolver::new` compila sem mudança; exemplos que passam `legacy=true`
  agora recebem `Encrypted`.
- Remover flags de modo legado dos exemplos/app e tratar os dois erros.
- Limpar cache derivado de build anterior.
- CoreAudio shared continua validado; exclusive/DAC/bit-perfect pendente.

### Android (`talune-android`)

- Não consome este core ainda. Quando consumir, não portar `OLD_AES` nem
  MediaDrm para áudio; o contrato é o mesmo erro tipado.
- Atmos/EAC3_JOC continua fora do produto.

## 6. Dívida conhecida

- Cache sem versão de procedência; arquivos de build antiga podem ter sido
  decifrados por `OLD_AES`. Limpeza manual documentada.
- `SourceError` do player não carrega `PlaybackError`; refetch de segmento
  perde o tipo e vira `Network` com mensagem.
- O erro `DrmUnavailable` mapeia para `DenialReason::Unavailable` no protocolo,
  porque o contrato não tem variante própria de DRM.
- Não há teste de integração com playbackinfo real protegido; os testes usam
  servidor local e fixtures redigidas.

## 7. Proveniência

Leitura de `labs/playback-specs/2026-10-31-uapp-tidal-bts-drm.md`,
`labs/playback-specs/tidal-playback-pipeline.md`,
`labs/auth-specs/tidal-auth-e-playback.md` e
`labs/installers/Tidal/uapp-re.md`. Nenhum código, chave, ID ou fixture de
terceiros foi copiado. Licenças GPL/BUSL/sem licença ficaram como leitura
conceitual.
