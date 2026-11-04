# Auditoria core 2026-10-31

Data: 2026-10-31. Branch: `audit/2026-10-31-core`, a partir da `main`
10b6c66. Escopo: o que é local e de alta confiança no `talune-core`; sem
push, merge ou delete; sem tocar `talune-windows`, `talune-apple`,
`talune-protocol` ou o acervo de pesquisa.

Atualização 2026-10-31: a pendência de `Auth` com `default_store` foi resolvida
na branch `feat/community-auth`; ver
[community-auth-implementation.md](2026-10-31-community-auth-implementation.md)
e ADR 0011. O texto abaixo fica como registro da auditoria.

## 1. Análise do briefing GLM

O briefing confirma o estado da `main`: arquitetura, streaming DASH, cache
`.part`, retry, EOF, player, fallback BTS e segurança de URL estão sólidos.
Os pontos required foram todos endereçados abaixo, exceto a implementação
Windows do cofre, que pertence a outro repositório por decisão explícita.

## 2. Mudanças feitas

### 2.1 Token em texto plano no Windows

`secret.rs:12-18` usa `FileStore` fora do macOS e `store.rs` chamava
`default_store()` direto em `load/save/clear_tokens`. O core agora recebe
o cofre da plataforma:

- `store::{load_tokens_with, save_tokens_with, clear_tokens_with}`
  recebem `&dyn SecretStore`; as funções antigas delegam para elas.
- `SecretStore` reexportado na raiz de `talune-api`.
- Teste `injected_store_round_trips_without_default_store` prova a
  injeção com um cofre em memória.

Não foi inventada implementação Windows (DPAPI/Credential Manager): ela
pertence a `talune-windows` e virou pendência documentada. `default_store`
segue existindo só para o CLI dev, e as specs de segurança e credenciais
dizem isso explicitamente. `Auth` ainda persiste pelo `default_store`
(login/refresh); trocar isso exige `Auth::with_store` ou equivalente no
repo dono do app, registrado como pendência.

### 2.2 Documentação desatualizada

- `AGENTS.md §9`: áudio agora descreve streaming DASH opt-in com ring PCM
  de 3 s e BTS sem `Range`; plataforma registra validação macOS 2026-10-29/30
  e WASAPI shared com `Streaming` em 2026-10-30.
- `docs/route.md`: preload atribuído a `crates/talune-player` (antes dizia
  `talune-windows/engine`); migração e próximos passos marcam shared
  validado e exclusive/DAC pendente.
- `docs/specs/audio-engine.md`: §2/§3 descrevem os dois modos (Buffered e
  Streaming); §6 remove ring/RANGE das pendências (BTS por `Range`
  cancelado, com referência à Task 21); §9 do macOS troca "não compila,
  não validado" pelo resultado real (BTS OLD_AES + CoreAudio shared em
  2026-10-29; DASH 16/44, 96/24 e 192/24 em 2026-10-30).
- `docs/specs/playback.md §9`: formato negociado pertence ao `Output` do
  engine; o player compartilhado só consome `Source` pelos traits.
- `docs/specs/security.md §2/§4`: tabela de storage reflete o `SecretStore`
  (Keychain no macOS, arquivo `0600` fora dele) com migração única do
  `tokens.json` legado; DPAPI com dono `talune-windows`.
- `docs/specs/credentials.md §8`: backends atuais e ponto de injeção.
- Plano `2026-10-30-streaming-playback.md` Task 23: cabeçalho "bloqueada"
  virou "parcial em 2026-10-31" com a evidência do Windows.
- `docs/status.md`: contagem 144 → 157; bloqueio de plataforma e pendência
  de BTS/`Range` atualizados (BTS cancelado, só exclusive/DAC pendente).

### 2.3 Task 23 e default

Shared validado no Windows em 2026-10-30, exclusive/DAC/bit-perfect/
gapless/corte de rede não medidos. Default continua `Buffered`
(`StreamMode::default`, `TidalResolver::new`). Nenhuma promoção a
default sem DAC/exclusive/bit-perfect/gapless/corte de rede.

### 2.4 Contagem de testes

157 testes verdes (antes 144 no doc, 154 reais na `main`): api 46,
library 3, playback 54 + 2 de decode + 14 de stream, player 7 + 4 de
payload + 27 de integração. O doc agora diz 157 com o mesmo recorte de
antes (27 de integração, 14 de streaming).

### 2.5 Correções opcionais aplicadas

- Cache quente corrompido cai para a rede (`stream/source.rs`): `from_file`
  já remove o arquivo inválido (`FileSource::open`), e o `open` agora
  continua para o `playback_info` em vez de propagar o erro. Teste
  `corrupt_hot_cache_falls_back_to_the_network` com servidor DASH local.
- Arredondamento do refetch (`stream/source.rs:667-671`): `total_frames`
  passa por `frames_for_seconds` (`.round()` em vez de truncamento) nos
  dois pontos de cálculo, para a duração do MPD não recusar a faixa por
  1 frame. Teste `frames_for_seconds_rounds_instead_of_truncating`.
- `cleanup_parts` no hot path: movido para `spawn_blocking` dentro do
  `open` assíncrono; semântica idêntica, sem bloquear o executor.
- Commit de cache bloqueando tokio, `Handle` de runtime na FFI e CI sem
  macOS: não alterados; ver pendências.

### 2.6 Compatibilidade com o protocolo em voo

Durante a sessão, `talune-protocol` avançou (b14956a/5ca0386, auditoria
paralela): `Quality` ganhou `Unknown(String)` e perdeu `Copy`, quebrando
a compilação do core. Adaptação mecânica, sem mudança semântica, só no
core: `Clone` em `Ceiling::declared/measured/effective/observe`
(`talune-api/src/quality.rs`) e no `ladder`
(`talune-playback/src/quality.rs`). `Quality::parse` continua devolvendo
`None` para desconhecido, então nenhum teste de semântica mudou. A
semântica de `Unknown` na escada/teto (ordenação, `min`) é decisão de
contrato e ficou como pendência cross-repo.

## 3. Flake de gapless

`gapless_switch_clears_stale_buffering` falhou 3 vezes em 95 execuções
pré-correção (sempre na mesma asserção, linha 1422: `buffering_count == 0`
quando o esperado era 1). Causa raiz no teste, não na máquina de
estados: `reset_buffering()` só marca `buffering_dirty`, e o
`State(buffering=None)` é emitido por `flush_buffering()` na iteração
seguinte do loop do player, ou seja, depois do `TrackStarted(2)`.
`collect_until` retornava ao ver o `TrackStarted` e o clear ainda não
tinha chegado ao canal.

Correção: após o `TrackStarted(2)`, o teste drena 200 ms de eventos
antes de contar. Continua exigindo exatamente um clear `None`, zero
`Some(true)` e snapshot `None`, então nenhum bug de máquina de estados
é mascarado. Veredito: 40/40 execuções verdes pós-correção
(`cargo test -p talune-player --test player` em loop).

## 4. Testes

- `cargo fmt --all --check`: verde.
- `cargo clippy --all-targets -- -D warnings`: verde.
- `cargo test`: 157 passed, 0 failed.

## 5. Pendências cross-repo (não mexer sem o dono)

1. `talune-windows`: `SecretStore` com DPAPI/Credential Manager; migrar a
   persistência de sessão para fora do `FileStore`; avaliar
   `Auth::with_store` (hoje `login`/`refresh` usam `default_store`).
2. `talune-windows`: validar `StreamMode::Streaming` em exclusive/DAC,
   bit-perfect, gapless e corte de rede de 10 s antes de trocar o default.
3. `talune-protocol` + core: semântica de `Quality::Unknown` na escada de
   qualidade e no `Ceiling` (ordenação, `min`, badge de qualidade).
4. FFI futura: `StreamInner` guarda `tokio::runtime::Handle`; definir quem
   é dono do runtime na fronteira C antes de expor `talune-ffi`.
5. CI: adicionar `macos-latest` à matriz (não validado se a suíte passa
   no runner da Apple; mudança pequena, risco de vermelho desconhecido).
6. Commit de cache (`.part`) ainda faz I/O síncrono dentro da task do
   fetcher; mover para `spawn_blocking` exige carregar o `PartWriter`
   entre threads com cuidado (hoje já é `Arc<Mutex<Option<...>>>`, mas a
   chamada está no caminho quente do fetch).
