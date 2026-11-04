# Streaming por segmento — plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: use `superpowers:subagent-driven-development` (recomendado) ou `superpowers:executing-plans` para executar tarefa por tarefa. Os passos usam checkbox (`- [ ]`).

**Goal:** o Talune começa a tocar uma faixa TIDAL depois de `init` + primeiro segmento, decodificando em fluxo, sem baixar a faixa inteira antes do primeiro som.

**Architecture:** o corte fica no `Resolver`, não no `prepare()`. O player passa a consumir `Source` (PCM puxado) em vez de `Arc<Decoded>`. O `talune-playback` ganha um `StreamSource` que baixa segmentos em série, decodifica em thread própria e entrega PCM por um ring de 3 s; o ring de 2 s do device já existe. `StreamMode::Buffered` continua o default, então Windows e Apple só mudam quando ativados.

**Tech Stack:** Rust 2024, tokio, reqwest, symphonia 0.6.1, cpal/CoreAudio/WASAPI via `talune-player`, protocolo `talune-protocol` v1.2.

**Spec:** pesquisa de playback fora deste repositório, não versionada.

> **Estado 2026-10-30:** Tasks 1–20 concluídas; Tasks 21–22 canceladas (todas as faixas medidas usam DASH, sem URL BTS); Task 23 parcial: shared validado no Windows, exclusive/DAC bloqueado, default `Buffered`.
> Caixa sem tick marca teste/etapa que não foi feita, mesmo quando o código existe.
> Pós-plano: `FileSource` virou incremental; cache hit de 192/24 abriu em 0,2 s.

**Levantamento:** observação de comportamento e protocolo fora deste
repositório, não versionada.

---

## Global Constraints

- Nenhum código GPL, BUSL, proprietário ou sem licença é copiado. Ideias de repos MIT/Apache apenas.
- Nenhuma mudança de contrato na fase 1. `talune-protocol` só entra na fase 2.
- macOS primeiro. Windows permanece `StreamMode::Buffered` até a fase 3.
- Baseline: **58 testes** verdes antes da primeira tarefa.
- Todo merge roda `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- Commits atômicos, Conventional Commits, um commit por tarefa.
- `prepare()` e `prepare_legacy()` mantêm assinatura e comportamento.
- Nenhum comentário novo em código, salvo se o arquivo já usa o padrão.
- Atualizar `project-map.json`, `CHANGELOG.md` e `docs/status.md` quando o comportamento mudar.
- Não apagar arquivo de cache em erro de rede.
- `cargo` fora do PATH: usar `export PATH="$HOME/.cargo/bin:$PATH"`.

## Review Focus

Estas são as cinco falhas que a spec implica e que testes comuns não pegam. Cada uma tem teste na tarefa indicada.

1. **Rede cai no meio de um segmento.** O decoder não pode tratar `UnexpectedEof` como fim de faixa e emitir `TrackEnded` falso. Testes nas tarefas 9 e 11.
2. **Seek durante buffer vazio.** O engine não pode travar esperando um `pull` que nunca volta. Teste na tarefa 12.
3. **Formato muda entre faixas.** Se a próxima faixa tem taxa/profundidade diferente, o device precisa reabrir sem tocar o buffer antigo. Teste na tarefa 5.
4. **Stop/next com fetch em voo.** Não pode sobrar thread, task tokio ou conexão. Teste na tarefa 12.
5. **`.part` de sessão abortada.** Não pode ser promovido a cache completo nem servido como faixa inteira. Teste na tarefa 14.

---

## File Structure

### talune-player

| Arquivo | Responsabilidade |
| --- | --- |
| `src/source.rs` (novo) | `Source`, `Pull`, `SourceError`, `SourceHandle`, `DecodedSource` |
| `src/resolver.rs` (modificar) | `OpenFuture` + `Resolver::open` default |
| `src/player.rs` (modificar) | consumir `Source`; fim por `Pull::End`; preload lazy |
| `src/lib.rs` (modificar) | exportar os tipos novos |

### talune-playback

| Arquivo | Responsabilidade |
| --- | --- |
| `src/stream/mod.rs` (novo) | `StreamMode`, `open`, reexports |
| `src/stream/http.rs` (novo) | cliente HTTP compartilhado |
| `src/stream/fetch.rs` (novo) | `FetchPlan`, `SegmentFetcher`, retry, write-through |
| `src/stream/reader.rs` (novo) | `SegmentReader: Read + Seek + Send + Sync` |
| `src/stream/decode.rs` (novo) | `PcmDecoder`, ring PCM, thread de decode |
| `src/stream/source.rs` (novo) | `StreamSource` (orquestra fetch, decode, seek) |
| `src/stream/file.rs` (novo) | `FileSource` (cache quente, seekable) |
| `src/dash.rs` (modificar) | `segment_for_time`, `segment_start_seconds`, `total_seconds` |
| `src/cache.rs` (modificar) | `.part`, `commit_part`, limpeza |
| `src/resolver.rs` (modificar) | `TidalResolver::with_mode`, `open` streaming |
| `examples/ttfs_bench.rs` (novo) | medição da fase 0 |
| `tests/stream_decode.rs` (novo) | hash PCM, reader, ring |

### talune-apple

| Arquivo | Responsabilidade |
| --- | --- |
| `native/examples/tidal_track.rs` (modificar) | ativar `StreamMode::Streaming` |

---

## Fase 0 — medir e travar oráculo

### Task 1: benchmark de tempo até o primeiro som

**Files:**
- Create: `talune-core/crates/talune-playback/examples/ttfs_bench.rs`
- Create: `talune-core/crates/talune-playback/tests/fixtures/.gitkeep` (só se não existir)
- Verify: resultado do bench registrado fora do repositório (não versionado)

**Interfaces:**
- Consumes: `talune_api::{Auth, Config, V1Client}`, `talune_playback::dash::DashManifest`, `talune_playback::decode`.
- Produces: binário `ttfs_bench <track_id> <quality> [--probe-only]` que imprime uma tabela `etapa ms bytes` e um JSON com os mesmos campos.

- [x] **Step 0: fechar a lista de hipóteses da fase 0**

O bench responde, com número, antes de qualquer desenho:

1. Quantos bytes o probe consome de `init + segmento 0` em 16/44 e 24/192?
2. Qual o MB/s real por qualidade em 3 faixas e 3 execuções?
3. O fator de tempo real (MB/s ÷ bitrate) fica acima de 2× em série?
4. LOSSLESS e HIGH vêm DASH ou BTS?
5. A URL BTS devolve 206 para `Range: bytes=0-1023`?
6. O segmento tem tamanho uniforme (~4 s) ou varia?
7. O ring de 2 s do CoreAudio aguenta jitter sem underrun?
8. Seek no meio do segmento é sample-exact por reabertura + skip?

Cada resposta vai para o registro de bench fora do repositório com o comando usado. Task que depende de hipótese não confirmada não começa.

- [x] **Step 1: escrever o esqueleto do bench**

Uso:
```
cargo run --example ttfs_bench -- 14234201 HI_RES_LOSSLESS
cargo run --example ttfs_bench -- 14234201 HI_RES_LOSSLESS --probe-only
```

O bench carrega `.env` do core como os exemplos Apple, obtém token com `Auth::valid_tokens`, e mede com `Instant`:

1. `playback_info`
2. parse do MPD
3. GET do init
4. GET de cada segmento (uma linha por segmento, com ms e bytes)
5. soma do download
6. probe do Symphonia sobre `init + segmento 1`
7. decode do primeiro pacote
8. decode total (para hash)

Imprime `manifestMimeType`, `audioQuality`, `dash.sample_rate`, `dash.bit_depth`, `dash.segment_count`, e se o CDN respondeu `206` a um `Range: bytes=0-1023`.

- [x] **Step 2: compilar**

Run: `cd talune-core && cargo build --example ttfs_bench`
Expected: compila sem warning.

- [x] **Step 3: rodar em 16/44,1 e 24/192**

Run:
```
cargo run --release --example ttfs_bench -- 14234201 LOSSLESS
cargo run --release --example ttfs_bench -- 14234201 HI_RES_LOSSLESS
```
Expected: tabela completa nas duas qualidades, sem panic.

- [x] **Step 4: registrar o resultado**

Registrar a tabela crua e a conclusão de qual etapa domina o tempo no registro de bench fora do repositório. Não inventar número; copiar a saída.

- [x] **Step 5: commit**

```bash
cd talune-core
git add crates/talune-playback/examples/ttfs_bench.rs
git commit -m "test(playback): add time-to-first-sound benchmark"
```

**Aceite:** as duas execuções produzem tabela e a soma das etapas fecha com o tempo total observado (±10%).

---

### Task 2: spike do probe não-seekable

**Files:**
- Modify: `talune-core/crates/talune-playback/examples/ttfs_bench.rs`
- Test: `talune-core/crates/talune-playback/tests/stream_decode.rs` (novo, só o teste do probe local)

**Interfaces:**
- Consumes: `DashManifest` + bytes do init e do primeiro segmento.
- Produces: função de teste `probe_stream(init: &[u8], first: &[u8]) -> (u32, u16, u16, u16)` que devolve taxa, canais, bits e bits válidos.

- [x] **Step 1: escrever o teste que falha**

```rust
#[test]
fn probes_non_seekable_mp4_stream() {
    let init = include_bytes!("fixtures/init.mp4");
    let first = include_bytes!("fixtures/seg1.m4s");
    let (rate, channels, bits, valid) = probe_stream(init, first).expect("probe");
    assert_eq!(rate, 44_100);
    assert_eq!(channels, 2);
    assert_eq!(bits, 16);
    assert_eq!(valid, 16);
}
```

Se os fixtures ainda não existirem, baixar uma vez com o bench (modo `--dump-fixtures <dir>`) e commitar os dois arquivos. Tamanho esperado: init < 2 KB, seg1 < 1 MB.

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback --test stream_decode probes_non_seekable_mp4_stream`
Expected: FAIL, `probe_stream` não definido.

- [x] **Step 3: implementar `probe_stream`**

Assinatura em `tests/stream_decode.rs`:
```rust
fn probe_stream(init: &[u8], first: &[u8]) -> anyhow::Result<(u32, u16, u16, u16)>
```
Usar `Cursor<Vec<u8>>` encadeado (`init` + `first`), `MediaSourceStream`, `get_probe().probe` com hint `"mp4"`. Não usar `File`.

- [x] **Step 4: rodar e ver passar**

Run: `cargo test -p talune-playback --test stream_decode probes_non_seekable_mp4_stream`
Expected: PASS.

- [x] **Step 5: rodar o bench com `--probe-only`**

Expected: `probe_ms` preenchido, formato igual ao manifesto.

- [x] **Step 6: commit**

```bash
git add crates/talune-playback/tests/stream_decode.rs crates/talune-playback/tests/fixtures crates/talune-playback/examples/ttfs_bench.rs
git commit -m "test(playback): verify symphonia probes non-seekable fmp4"
```

**Aceite:** probe funciona sem `Seek`, com formato correto. **Isto não prova o caso real:** `Cursor` é seekable e completo. O gate de verdade é a Task 11, que decodifica pelo `SegmentReader` bloqueante e compara hash com `decode()`. Se a Task 11 falhar, parar a fase 1b.

---

## Fase 1a — abstração no player (zero mudança de comportamento)

### Task 3: trait `Source` e `DecodedSource`

**Files:**
- Create: `talune-core/crates/talune-player/src/source.rs`
- Modify: `talune-core/crates/talune-player/src/lib.rs`
- Test: `talune-core/crates/talune-player/src/source.rs` (`#[cfg(test)]`)

**Interfaces:**
- Produces:
```rust
pub type SourceHandle = std::sync::Arc<std::sync::Mutex<Box<dyn Source>>>;

pub trait Source: Send {
    fn format(&self) -> AudioFormat;
    fn total_frames(&self) -> Option<u64>;
    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull;
    fn seek(&mut self, frame: u64) -> Result<(), SourceError>;
    fn buffered_frames(&self) -> usize;
}

pub enum Pull { Frames(usize), Pending, End, Failed(SourceError) }

pub enum SourceError {
    Network(String),
    Decode(String),
    RateLimited,
    Cancelled,
}

pub struct DecodedSource { /* Arc<Decoded> + cursor */ }
impl DecodedSource { pub fn new(decoded: std::sync::Arc<Decoded>) -> Self; }
```

- [x] **Step 1: teste do `pull` em pedaços**

```rust
#[test]
fn decoded_source_pulls_in_chunks_and_ends() {
    let decoded = Arc::new(fixture_decoded(10)); // helper: 10 frames de 16 bits estéreo
    let mut source = DecodedSource::new(decoded);
    let mut out = vec![0u8; 32]; // 8 frames
    assert!(matches!(source.pull(&mut out, 2), Pull::Frames(2)));
    assert!(matches!(source.pull(&mut out, 8), Pull::Frames(8)));
    assert!(matches!(source.pull(&mut out, 2), Pull::End));
}
```

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-player source::tests::decoded_source_pulls_in_chunks_and_ends`
Expected: FAIL, módulo `source` não existe.

- [x] **Step 3: implementar**

`pull` copia `min(max_frames, out.len() / frame_bytes, restantes)` frames. `out` pode ser maior que `max_frames`; o limite é sempre o menor dos três. `seek` reposiciona o cursor em frames e devolve `Ok`. `buffered_frames` devolve frames restantes. `total_frames` devolve `Some(frames)`.

- [x] **Step 4: rodar e ver passar**

Run: `cargo test -p talune-player source::`
Expected: PASS.

- [x] **Step 5: commit**

```bash
git add crates/talune-player/src/source.rs crates/talune-player/src/lib.rs
git commit -m "feat(player): add pull-based audio source abstraction"
```

---

### Task 4: `Resolver::open` com default compatível

**Files:**
- Modify: `talune-core/crates/talune-player/src/resolver.rs`
- Modify: `talune-core/crates/talune-player/src/lib.rs`
- Test: `talune-core/crates/talune-player/src/resolver.rs`

**Interfaces:**
- Consumes: `Source`, `DecodedSource`.
- Produces:
```rust
pub type OpenFuture =
    Pin<Box<dyn Future<Output = anyhow::Result<Box<dyn Source>>> + Send>>;

pub trait Resolver: Send + Sync + 'static {
    fn load(&self, track_id: i64, quality: &str) -> LoadFuture;
    fn open(&self, track_id: i64, quality: &str) -> OpenFuture {
        // default: load() + DecodedSource
    }
    fn radio(&self, seed: i64) -> RadioFuture { /* inalterado */ }
}
```

- [x] **Step 1: teste do default**

```rust
#[tokio::test]
async fn resolver_open_default_wraps_load() {
    let resolver = FakeResolver;
    let mut source = resolver.open(1, "LOSSLESS").await.expect("open");
    assert_eq!(source.format().sample_rate, 44_100);
    assert!(matches!(source.pull(&mut [0u8; 8], 2), Pull::Frames(2)));
}
```
`FakeResolver::load` devolve um `Decoded` de 10 frames.

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-player resolver::tests::resolver_open_default_wraps_load`
Expected: FAIL, `open` não existe.

- [x] **Step 3: implementar**

`open` chama `self.load(...).await?` e devolve `Box::new(DecodedSource::new(Arc::new(decoded)))`.

- [x] **Step 4: rodar**

Run: `cargo test -p talune-player resolver::`
Expected: PASS.

- [x] **Step 5: commit**

```bash
git add crates/talune-player/src/resolver.rs crates/talune-player/src/lib.rs
git commit -m "feat(player): add Resolver::open with buffered default"
```

---

### Task 5: player consome `Source`

**Files:**
- Modify: `talune-core/crates/talune-player/src/player.rs`
- Test: `talune-core/crates/talune-player/src/player.rs` (testes existentes + 2 novos)

**Interfaces:**
- Consumes: `SourceHandle`, `Pull`, `SourceError`.
- Produces:
  - `Segment { source: SourceHandle, .. }`
  - `Loaded { source: SourceHandle, .. }`
  - `enum WriteOutcome { Wrote(usize), Pending, Ended, Failed(String) }`
  - `fn write_from(&mut self, back: &Segment) -> WriteOutcome`

- [x] **Step 1: escrever o teste de fim por `Pull::End`**

```rust
#[test]
fn track_ends_when_source_returns_end() {
    // queue de 1 faixa, fonte de 10 frames, output mock
    // roda pump até status Stopped
    assert_eq!(events.last_track_ended().seconds, 10.0 / 44_100.0);
}
```

- [x] **Step 2: escrever o teste de `Pending` sem travar**

```rust
#[test]
fn pending_source_does_not_advance_write_frame() {
    // fonte que devolve Pending na primeira chamada e Frames(2) na segunda
    // pump() duas vezes; write_frame só avança na segunda
}
```

- [x] **Step 3: escrever os testes de rebase, formato e Repeat::One**

```rust
#[test]
fn rebase_moves_source_cursor() { /* pause/resume em exclusivo; pull após resume devolve o frame ouvido */ }

#[test]
fn format_change_reopens_output_with_declared_gap() { /* próxima source 48 kHz contra 44.1 kHz */ }

#[test]
fn repeat_one_reopens_the_same_track() { /* fonte conta aberturas; Repeat::One deve abrir 2× */ }
```

- [x] **Step 4: rodar e ver falhar**

Run: `cargo test -p talune-player player::tests::track_ends_when_source_returns_end`
Expected: FAIL, `Segment` ainda usa `Arc<Decoded>`.

- [x] **Step 5: refatorar**

Regras:
- `pump()`: `write_from` devolve `Wrote(n)`; se `n == 0`, `sleep(STARVED_WAIT)` (o CoreAudio já dorme, o WASAPI não); `Pending` → `sleep(STARVED_WAIT)`; `Ended` → `front_finished()`; `Failed` → `report(...)` + `front_finished()` com `completed=false`.
- `write_from`: trava o `SourceHandle`, chama `pull(&mut self.scratch, WRITE_CHUNK_FRAMES)`, aplica volume quando shared, escreve no output.
- `front_finished` e `finish` usam `heard_frame` e `total_frames()`, não `decoded.frames()`.
- `seek`: `source.seek(offset + frame)?` antes de `rebase`.
- `rebase` é o ponto único de reposicionamento: chama `source.seek(frame)` e ajusta `offset`. Ele é usado por pause/resume em exclusivo, `reopen_heard`, DeviceLost e recuperação; todos precisam do seek na source.
- `Repeat::One` não reusa mais `Arc<Decoded>`: chama `Resolver::open` de novo (cache quente resolve) ou reinicia a source atual pelo `seek(0)`.
- `heard_frame`: `min(offset + heard, total_frames.unwrap_or(u64::MAX))`.
- `preload` e `try_append_next`: comparar `format()` das sources; sem `decoded`.
- `Repeat::One`: guardar `track_id` e reabrir; não reusar `Arc`.

- [x] **Step 5: rodar a suíte inteira**

Run: `cargo test -p talune-player`
Expected: 58 existentes + 1 (Task 3) + 1 (Task 4) + 5 (Task 5) + 1 (Task 6) = **66** verdes.

- [x] **Step 7: rodar clippy**

Run: `cargo clippy -p talune-player --all-targets -- -D warnings`
Expected: limpo.

- [x] **Step 8: commit**

```bash
git add crates/talune-player/src/player.rs
git commit -m "refactor(player): consume pull-based source"
```

**Aceite:** comportamento idêntico ao atual com `DecodedSource`; nenhum teste existente muda de expectativa.

---

### Task 6: preload lazy

**Files:**
- Modify: `talune-core/crates/talune-player/src/player.rs`
- Test: `talune-core/crates/talune-player/src/player.rs`

**Interfaces:**
- Produces: `const PRELOAD_REMAINING_SECONDS: f64 = 30.0;`
- `fn should_preload(&self, back: &Segment) -> bool`

- [x] **Step 1: teste**

```rust
#[test]
fn preload_waits_until_last_30_seconds() {
    // faixa de 120 s, fonte mock, queue de 2
    // ao iniciar, NextSlot deve continuar Idle
    // após avançar 91 s de frames, preload dispara
}
```

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-player player::tests::preload_waits_until_last_30_seconds`
Expected: FAIL, preload dispara em `begin_current`.

- [x] **Step 3: implementar**

`begin_current` para de chamar `preload()` direto. `pump()` chama `self.maybe_preload()` a cada iteração; `maybe_preload` calcula `remaining = total_frames - heard_frame` e só chama `preload()` se `remaining <= 30 s * rate`. Se `total_frames` for `None`, estimar pela duração do segmento × contagem (`dash.total_seconds()`); só cair no preload imediato se nem isso existir, e logar o caso.

- [x] **Step 4: rodar**

Run: `cargo test -p talune-player player::tests::preload`
Expected: PASS.

- [x] **Step 5: commit**

```bash
git add crates/talune-player/src/player.rs
git commit -m "fix(player): preload next track only near the end"
```

**Aceite:** com fila de 2 faixas, a segunda só começa a abrir nos últimos 30 s.

---

## Fase 1b — streaming no playback

### Task 7: helpers de tempo no DASH

**Files:**
- Modify: `talune-core/crates/talune-playback/src/dash.rs`
- Test: `talune-core/crates/talune-playback/src/dash.rs`

**Interfaces:**
- Produces:
```rust
pub const MAX_SEGMENTS: usize = 10_000;

impl DashManifest {
    pub fn total_seconds(&self) -> Option<f64>;
    pub fn segment_start_seconds(&self, index: usize) -> Option<f64>;
    pub fn segment_for_time(&self, seconds: f64) -> Option<usize>;
    pub fn segment_starts(&self) -> Vec<f64>;
}
```

`MAX_SEGMENTS` protege contra MPD com `$Number$` sem contagem (Syncify 500, claystudio 3000, frebergguru 10 000 são os limites vistos no corpus).

- [x] **Step 1: testes com manifesto de timeline fixa**

```rust
#[test]
fn maps_time_to_segment() {
    let manifest = DashManifest::parse(FIXTURE).unwrap();
    assert_eq!(manifest.total_seconds(), Some(12.0));
    assert_eq!(manifest.segment_for_time(0.0), Some(0));
    assert_eq!(manifest.segment_for_time(3.9), Some(0));
    assert_eq!(manifest.segment_for_time(4.0), Some(1));
    assert_eq!(manifest.segment_for_time(99.0), None);
}
```
Usar um MPD de fixture já existente nos testes de `dash.rs`; se o `Segment.time` for 0 no `SegmentList`, `segment_start_seconds` soma `duration`.

- [x] **Step 1b: teste do MPD sem `SegmentTimeline`**

```rust
#[test]
fn duration_template_without_timeline_expands_to_all_segments() {
    // mediaPresentationDuration="PT12S", SegmentTemplate@duration="4"
    let manifest = DashManifest::parse(FIXTURE_DURATION_ONLY).unwrap();
    assert_eq!(manifest.segment_count, 3);
    assert_eq!(manifest.total_seconds(), Some(12.0));
    assert_eq!(manifest.segment_for_time(4.0), Some(1));
}
```

Hoje `dash.rs:363-371` colapsa esse caso em **um** segmento. Sem a correção, o streaming toca 4 s e emite `TrackEnded` falso.

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback dash::tests::maps_time_to_segment`
Expected: FAIL.

- [x] **Step 3: implementar**

`total_seconds` usa `duration_seconds()` e, se ausente, soma `timeline[*].duration / timescale`. `segment_for_time` percorre a timeline acumulando duração. Índice fora do intervalo devolve `None`.

`Mpd` passa a ler `MPD@mediaPresentationDuration` (formato ISO 8601, ex.: `PT419.0S`). Se `SegmentTemplate@duration` existir sem `SegmentTimeline`, gerar `ceil(mediaPresentationDuration / duration)` segmentos, limitado por `MAX_SEGMENTS`. Se a contagem passar do teto, `parse` devolve erro tipado, não trunca em silêncio.

- [x] **Step 4: rodar**

Run: `cargo test -p talune-playback dash::`
Expected: PASS.

- [x] **Step 5: commit**

```bash
git add crates/talune-playback/src/dash.rs
git commit -m "feat(playback): map playback time to dash segment"
```

---

### Task 8: cliente HTTP compartilhado

**Files:**
- Create: `talune-core/crates/talune-playback/src/stream/http.rs`
- Modify: `talune-core/crates/talune-playback/src/lib.rs` (`pub mod stream;`)

**Interfaces:**
- Produces:
```rust
pub fn client() -> &'static reqwest::Client;
```
Configuração: `connect_timeout(10 s)`, `read_timeout(20 s)`, sem timeout total, `pool_idle_timeout(90 s)`.

- [x] **Step 1: teste de identidade**

```rust
#[test]
fn http_client_is_shared() {
    assert!(std::ptr::eq(client(), client()));
}
```

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback stream::http::tests::http_client_is_shared`
Expected: FAIL.

- [x] **Step 3: implementar**

`OnceLock<reqwest::Client>`. Não usar `unwrap` cego: se o builder falhar, cair em `Client::new()`.

- [x] **Step 4: rodar**

Run: `cargo test -p talune-playback stream::http`
Expected: PASS.

- [x] **Step 5: trocar o cliente do `prepare_inner`**

`prepare_inner` cria `reqwest::Client` com timeout **total** de 60 s (`lib.rs:42-44`). Usar `stream::http::client()` também ali. Isso remove o teto total que mata BTS grande e mantém keep-alive entre faixa e segmento.

- [x] **Step 6: rodar a suíte**

Run: `cargo test -p talune-playback`
Expected: 14 testes verdes, nenhum timeout alterado nos testes (eles usam servidor local).

- [x] **Step 7: commit**

```bash
git add crates/talune-playback/src/stream/http.rs crates/talune-playback/src/lib.rs
git commit -m "feat(playback): share one http client across segments"
```

---

### Task 9: `SegmentReader` sem EOF prematuro

**Files:**
- Create: `talune-core/crates/talune-playback/src/stream/reader.rs`
- Test: `talune-core/crates/talune-playback/tests/stream_decode.rs`

**Interfaces:**
- Produces:
```rust
pub struct SegmentReader { /* init + receiver + current */ }
impl SegmentReader {
    pub fn new(
        init: Vec<u8>,
        rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, FetchError>>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self;
}
impl std::io::Read for SegmentReader { /* ... */ }
impl std::io::Seek for SegmentReader { /* sempre Err(Unsupported) */ }
```

- [x] **Step 1: teste de três casos**

```rust
#[test]
fn reader_returns_eof_only_after_channel_closes() {
    // canal recebe b"abc"; primeiro read devolve 3; segundo bloqueia e devolve 0 só após drop(tx)
}

#[test]
fn reader_surfaces_network_error_as_connection_aborted() {
    // canal envia Err(FetchError::Network); read devolve Err(ConnectionAborted)
}

#[test]
fn reader_honours_cancel() {
    // cancel=true; read devolve Err(Interrupted)
}
```

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback --test stream_decode reader_`
Expected: FAIL.

- [x] **Step 3: implementar**

O reader mantém `init` como primeiro bloco lógico. `read`:
1. se `current` tem bytes, copia;
2. senão `rx.recv_timeout(50 ms)` em loop, checando `cancel` a cada volta;
3. `Ok(bytes)` → vira `current`;
4. `Err(FetchError)` → `io::ErrorKind::ConnectionAborted`;
5. canal fechado (`Disconnected`) → `Ok(0)` (EOF real);
6. `cancel` → `Interrupted`.

`SegmentFetcher` fecha o sender no `Drop` e no cancelamento. É isso que desbloqueia o reader: sem fechar o canal, `recv_timeout` gira para sempre e o join de 1 s abandona thread viva.

`Seek` devolve `Unsupported` sempre. `is_seekable` fica com o default do Symphonia a partir de `Seek`.

- [x] **Step 4: rodar**

Run: `cargo test -p talune-playback --test stream_decode reader_`
Expected: PASS.

- [x] **Step 5: commit**

```bash
git add crates/talune-playback/src/stream/reader.rs crates/talune-playback/tests/stream_decode.rs
git commit -m "feat(playback): add blocking segment reader"
```

**Aceite:** erro de rede nunca vira EOF silencioso.

---

### Task 10: extrair `PcmDecoder` sem mudar bytes

**Files:**
- Create: `talune-core/crates/talune-playback/src/stream/decode.rs`
- Modify: `talune-core/crates/talune-playback/src/lib.rs` (`decode` passa a usar o decoder)
- Test: `talune-core/crates/talune-playback/tests/decode.rs`

**Interfaces:**
- Produces:
```rust
pub struct PcmDecoder { /* format, decoder, track_id */ }
impl PcmDecoder {
    pub fn open<R: symphonia::core::io::MediaSource>(
        source: R,
        hint: Option<&str>,
    ) -> anyhow::Result<Self>;
    pub fn format(&self) -> AudioFormat;
    pub fn next_chunk(&mut self) -> anyhow::Result<Option<Vec<u8>>>;
}

pub fn decode_reader<R: symphonia::core::io::MediaSource>(
    source: R,
    hint: Option<&str>,
) -> anyhow::Result<Decoded>;
```

- [x] **Step 1: teste de equivalência**

```rust
#[test]
fn decoder_reader_matches_file_decode() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
    let file = File::open(&path).unwrap();
    let streamed = decode_reader(file, Some("flac")).unwrap();
    let full = talune_playback::decode(&path).unwrap();
    assert_eq!(fnv1a(&streamed.pcm), fnv1a(&full.pcm));
    assert_eq!(streamed.format(), full.format());
}
```

- [x] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback --test decode decoder_reader_matches_file_decode`
Expected: FAIL.

- [x] **Step 3: mover o loop**

Mover o corpo de `decode()` para `decode_reader`. `decode(path)` abre o `File`, monta o hint pela extensão e chama `decode_reader`. `PcmDecoder::next_chunk` devolve PCM intercalado no mesmo formato de saída atual (16 bits se fonte ≤16, 32 bits caso contrário).

**Regra de EOF:** remover o `match` que transforma qualquer `IoError::UnexpectedEof` em fim (`lib.rs:179-185`). No caminho streaming, `UnexpectedEof` é erro de rede e deve virar `SourceError::Network`. Fim só com `Ok(None)` ou quando o reader devolver `Ok(0)` depois do último segmento. Teste: reader que injeta `UnexpectedEof` no meio devolve `Failed(Network)`, não `TrackEnded`.

**Codec:** fase 1 aceita só DASH FLAC. DASH AAC cai em `Unsupported` e o resolver usa `Buffered`; seek por reabertura perde estado MDCT/SBR (lição de cliente de referência externo).

- [x] **Step 4: rodar os dois testes de decode**

Run: `cargo test -p talune-playback --test decode`
Expected: ambos PASS, hashes iguais.

- [x] **Step 5: commit**

```bash
git add crates/talune-playback/src/stream/decode.rs crates/talune-playback/src/lib.rs crates/talune-playback/tests/decode.rs
git commit -m "refactor(playback): extract incremental pcm decoder"
```

---

### Task 11: ring PCM e thread de decode

**Files:**
- Modify: `talune-core/crates/talune-playback/src/stream/decode.rs`
- Test: `talune-core/crates/talune-playback/tests/stream_decode.rs`

**Interfaces:**
- Produces:
```rust
pub struct PcmRing { /* Mutex<VecDeque<Vec<u8>>> + Condvar + closed + error */ }
impl PcmRing {
    pub fn new(capacity_frames: usize) -> Arc<Self>;
    pub fn push(&self, chunk: Vec<u8>, frames: usize) -> bool; // bloqueia até caber
    pub fn try_push(&self, chunk: Vec<u8>, frames: usize) -> bool; // não bloqueia
    pub fn pull(&self, out: &mut [u8], max_frames: usize) -> Pull;
    pub fn buffered_frames(&self) -> usize;
    pub fn close(&self);
    pub fn fail(&self, error: SourceError);
}

pub fn spawn_decoder<R: Read + Seek + Send + Sync + 'static>(
    source: R,
    hint: &'static str,
    skip_frames: u64,
    ring: Arc<PcmRing>,
    cancel: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()>;
```

- [x] **Step 1: teste de ring**

```rust
#[test]
fn ring_applies_backpressure_and_returns_end() {
    let ring = PcmRing::new(4); // 4 frames
    assert!(ring.try_push(vec![0u8; 8], 2)); // 2 frames
    assert!(ring.try_push(vec![0u8; 8], 2)); // cheio
    assert!(!ring.try_push(vec![0u8; 8], 2)); // recusou
    ring.close();
    let mut out = vec![0u8; 16];
    assert!(matches!(ring.pull(&mut out, 4), Pull::Frames(4)));
    assert!(matches!(ring.pull(&mut out, 4), Pull::End));
}
```

- [x] **Step 2: teste de thread com fixture**

```rust
#[test]
fn decoder_thread_produces_same_pcm_as_full_decode() {
    // lê tone.flac em pedaços de 4 KiB por um reader de teste
    // spawn_decoder(skip=0); drena o ring; compara fnv1a com decode()
}
```

- [x] **Step 3: rodar e ver falhar**

Run: `cargo test -p talune-playback --test stream_decode ring_ decoder_thread_`
Expected: FAIL.

- [x] **Step 4: implementar**

`PcmRing::push` espera no `Condvar` enquanto `buffered + frames > capacity`. `pull` copia até `max_frames`, remove chunks vazios. `close` marca fim; `fail` marca erro e acorda. A thread de decode: abre `PcmDecoder`, descarta `skip_frames` frames, depois empurra cada chunk; em erro, `ring.fail(SourceError::Decode(...))`; em fim, `ring.close()`.

- [x] **Step 5: rodar**

Run: `cargo test -p talune-playback --test stream_decode`
Expected: todos PASS, hash igual.

- [x] **Step 6: commit**

```bash
git add crates/talune-playback/src/stream/decode.rs crates/talune-playback/tests/stream_decode.rs
git commit -m "feat(playback): decode segments on a dedicated thread"
```

---

### Task 12: `StreamSource` com fetch, seek e cancelamento

**Files:**
- Create: `talune-core/crates/talune-playback/src/stream/fetch.rs`
- Create: `talune-core/crates/talune-playback/src/stream/source.rs`
- Create: `talune-core/crates/talune-playback/src/stream/file.rs`
- Create: `talune-core/crates/talune-playback/src/stream/mod.rs`
- Test: `talune-core/crates/talune-playback/src/stream/source.rs` (testes unitários) + `tests/stream_decode.rs`

**Interfaces:**
- Produces:
```rust
pub struct FetchPlan {
    pub init_url: String,
    pub segment_urls: Vec<String>,
    pub segment_starts: Vec<f64>,
    pub total_seconds: Option<f64>,
    pub actual_quality: String,
}

pub enum FetchError {
    Network(String),
    Expired,
    RateLimited(Option<u64>),
    Status(u16),
    TooLarge(u64),
    Cancelled,
}

pub struct SegmentFetcher;
impl SegmentFetcher {
    pub fn spawn(
        plan: FetchPlan,
        start_index: usize,
        cache: Option<PathBuf>,
        cancel: Arc<AtomicBool>,
    ) -> (mpsc::Receiver<Result<Vec<u8>, FetchError>>, tokio::task::JoinHandle<()>);
}

pub struct StreamSource { /* ... */ }
impl StreamSource {
    pub async fn open(
        client: V1Client,
        track_id: i64,
        quality: &str,
        legacy: bool,
    ) -> anyhow::Result<Self>;
}
impl Source for StreamSource { /* ... */ }

pub enum StreamMode { Buffered, Streaming }
```

- [ ] **Step 1: teste de seek e cancelamento**

```rust
#[test]
fn seek_rebuilds_decoder_and_drops_wrong_frames() {
    // fonte fake com 4 segmentos de 10 frames
    // seek para frame 25; primeiro pull devolve frame 25, não 0
}

#[test]
fn cancel_stops_fetch_and_decode_threads() {
    // abre source, dispara cancel, espera 500 ms
    // assert thread::panicking() == false e contador de threads volta ao baseline
}

#[test]
fn seek_inside_buffered_window_does_not_issue_get() {
    // contador de GETs no fetcher fake; seek para +5 s dentro do ring
    // assert GETs == 0
}

#[test]
fn stream_open_uses_complete_cache_before_network() {
    // cache::find devolve tone.flac; open não chama playback_info
}
```

Para testar sem rede, os testes unitários de `source.rs` usam um fetcher fake interno (`#[cfg(test)]`), que lê os segmentos de um `Vec<Vec<u8>>`. Testes de integração em `tests/` cobrem só reader e decoder.

- [ ] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback --test stream_decode seek_ cancel_`
Expected: FAIL.

- [x] **Step 3: implementar fetch**

`SegmentFetcher::spawn`:
- tokio task; GET init, envia no canal;
- para cada segmento a partir de `start_index`, GET, envia;
- canal `mpsc::channel(3)`;
- retry com backoff exponencial dentro de uma janela de 10 s para timeout/reset/5xx;
- 403/410 → devolve `FetchError::Expired`;
- grava write-through no `.part` quando `cache` existe, por offset de segmento;
- `cancel` checado antes de cada GET e durante o corpo;
- **deadline por segmento** de 30 s: o `read_timeout` de 20 s é por leitura e não pega corpo que goteja. Use `tokio::time::timeout(30 s, response.bytes())`;
- teto de 64 MiB por segmento, checado em `Content-Length` antes de ler o corpo; acima disso, `FetchError::TooLarge`;
- fecha o sender no `Drop` e no cancelamento.

- [x] **Step 4: implementar `StreamSource::open`**

1. `cache::find(track_id, quality)`; se existir arquivo completo, abrir `FileSource` e retornar sem rede.
2. `playback_info`; `ensure_full_track`.
3. Se não for DASH, se `legacy`/BTS, ou se o codec não for FLAC → `Unsupported` (resolver cai no `Buffered`).
4. Guardar `actual_quality = info.audio_quality` e usar essa chave no cache, não a qualidade pedida.
5. Parse do MPD; montar `FetchPlan` com `segment_starts` e `actual_quality`.
6. GET direto do `init` e do segmento 0, com timeout total de 30 s (mesmo cliente compartilhado). Isso evita baixar duas vezes o primeiro segmento.
7. Probe com `init + segmento 0` pelo `PcmDecoder::open` real (não uma cópia no teste) para obter `AudioFormat` e `valid_bits`.
8. Criar `PcmRing::new(3 * rate)`; `SegmentReader` recebe `init` + segmento 0 e depois o canal.
9. `SegmentFetcher::spawn(start_index = 1)`, com o mesmo canal.
10. `spawn_decoder` com esse reader e `skip_frames = 0`.
11. `total_frames = total_seconds * rate`.

- [x] **Step 5: implementar `Source`**

`pull` delega ao ring. `seek(frame)`:
1. calcula `k = segment_for_time(frame / rate)`.
2. **Atalho:** se `k` está no segmento atual ou no canal já baixado, só descarta PCM do ring até o frame alvo e ajusta o decoder por `skip`; nenhum GET novo. Isto é o que permite o aceite de ≤150 ms.
3. **Fora da janela:** seta `cancel`, fecha o canal, dá join na thread de decode e no fetcher (timeout 1 s), cria novo fetcher a partir de `k`, novo `SegmentReader` com `init` + canal, `spawn_decoder` com `skip_frames = frame - segment_start_frames`, limpa o ring.
4. Se outra seek chegar antes do join terminar, a última vence (guarda `pending_seek: Option<u64>` e coalesce; não enfileira).

`Drop for StreamSource`: seta `cancel`, fecha o canal, join com timeout. Sem isso, `stop`/`next` deixa thread viva.

`buffered_frames` soma ring + canal comprimido convertido para frames.

- [x] **Step 6: rodar**

Run: `cargo test -p talune-playback --test stream_decode`
Expected: PASS, sem thread vazada.

- [ ] **Step 7: teste de pausa/resume e DeviceLost**

```rust
#[test]
fn rebase_after_pause_resumes_at_heard_frame() { /* player exclusivo; pause, resume, compara primeiro frame */ }
```

- [x] **Step 8: commit**

```bash
git add crates/talune-playback/src/stream
git commit -m "feat(playback): add segmented stream source with seek"
```

**Aceite:** seek para frame arbitrário devolve o frame certo; cancel não deixa thread viva.

---

### Task 13: `TidalResolver` com modo explícito

**Files:**
- Modify: `talune-core/crates/talune-playback/src/resolver.rs`
- Modify: `talune-core/crates/talune-playback/src/stream/mod.rs`
- Test: `talune-core/crates/talune-playback/src/resolver.rs`

**Interfaces:**
- Consumes: `stream::StreamSource`, `StreamMode`.
- Produces:
```rust
impl TidalResolver {
    pub fn with_mode(self, mode: StreamMode) -> Self;
}
impl Resolver for TidalResolver {
    fn open(&self, track_id: i64, quality: &str) -> OpenFuture;
}
```

- [ ] **Step 1: teste de fallback**

```rust
#[tokio::test]
async fn streaming_falls_back_to_buffered_for_bts() {
    // fake V1Client que devolve BTS; open deve devolver DecodedSource
}
```

- [ ] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback resolver::tests::streaming_falls_back`
Expected: FAIL.

- [x] **Step 3: implementar**

`open`:
- `Buffered` → `self.load(...)` (default).
- `Streaming` → `StreamSource::open(...)`; se `Err(Unsupported)`, logar e cair em `load`.
- `legacy` → sempre `Buffered`.

`with_mode` consome e devolve `Self`, para encadear em `TidalResolver::new(...).with_mode(StreamMode::Streaming)`.

- [x] **Step 4: rodar**

Run: `cargo test -p talune-playback resolver::`
Expected: PASS.

- [x] **Step 5: commit**

```bash
git add crates/talune-playback/src/resolver.rs crates/talune-playback/src/stream/mod.rs
git commit -m "feat(playback): wire streaming mode into tidal resolver"
```

---

### Task 14: cache write-through com `.part`

**Files:**
- Modify: `talune-core/crates/talune-playback/src/cache.rs`
- Modify: `talune-core/crates/talune-playback/src/stream/fetch.rs`
- Test: `talune-core/crates/talune-playback/src/cache.rs`

**Interfaces:**
- Produces:
```rust
pub struct PartWriter { /* arquivo + quality real + segmentos esperados/escritos + validade */ }
impl PartWriter {
    pub fn new(track_id: i64, actual_quality: &str, expected_segments: usize) -> Result<Self>;
    pub fn append(&mut self, bytes: &[u8]) -> Result<()>;
    pub fn invalidate(&mut self);
    pub fn commit(self, extension: &str) -> Result<PathBuf>;
}
pub fn cleanup_parts(max_age: std::time::Duration) -> Result<usize>;
```

O writer é sequencial e só commita se `escritos == esperados` e `valid == true`. Qualquer seek o invalida.

- [x] **Step 1: testes**

```rust
#[test]
fn commit_promotes_complete_part_to_final_cache() { /* 3/3 segmentos → .m4a existe, .part sumiu */ }

#[test]
fn incomplete_part_is_discarded() { /* 2/3 segmentos → commit falha e remove o .part */ }

#[test]
fn cleanup_ignores_recent_and_live_parts() { /* .part de agora e de pid vivo ficam */ }
```

- [ ] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback cache::tests::commit_`
Expected: FAIL.

- [x] **Step 3: implementar**

Reusar o padrão que `cache::store` já usa (`cache.rs:87-99`): arquivo oculto `.{key}.{pid}.{nanos}.part` no mesmo diretório, `fs::rename` atômico no commit e `prune_to(max_bytes())` depois.

- `PartWriter::new` usa `actual_quality`, não a qualidade pedida. Se HI_RES vier LOSSLESS, a chave é LOSSLESS.
- `append` recebe `init`, segmento 0 e depois os segmentos na ordem; conta quantos entraram.
- `commit` só promove com `escritos == esperados`; senão apaga e devolve erro.
- `invalidate` é chamado em seek, cancel e erro de rede. `.part` inválido nunca vira `.m4a`.
- `cleanup_parts(24 h)` remove apenas partes antigos de pid morto. **Nunca** apaga o `.part` em uso pela faixa atual ou pela próxima.
- Não criar LRU novo: `cache.rs` já poda em 8 GiB por mtime.

- [x] **Step 4: teste do `.part` abortado**

```rust
#[test]
fn aborted_part_is_never_found_by_cache_find() {
    // grava .part; assert cache::find devolve None
}
```

- [x] **Step 5: rodar**

Run: `cargo test -p talune-playback cache::`
Expected: PASS.

- [x] **Step 6: commit**

```bash
git add crates/talune-playback/src/cache.rs crates/talune-playback/src/stream/fetch.rs
git commit -m "feat(playback): write streaming cache to part file"
```

**Aceite:** `.part` órfão nunca é servido como faixa completa; commit só com todos os segmentos, incluindo `init` + segmento 0.

---

### Task 15: Apple ativa streaming

**Files:**
- Modify: `talune-apple/native/examples/tidal_track.rs`
- Verify: `talune-apple/native/src/coreaudio.rs` (sem mudança; ring de 2 s já existe)

**Interfaces:**
- Consumes: `TidalResolver::with_mode(StreamMode::Streaming)`.

- [x] **Step 1: trocar o resolver do exemplo**

```rust
let resolver = TidalResolver::new(client, legacy).with_mode(StreamMode::Streaming);
```

- [x] **Step 2: compilar**

Run: `cd talune-apple/native && cargo build --example tidal_track`
Expected: compila.

- [x] **Step 3: teste em hardware**

Run:
```
TALUNE_TEST_QUALITY=HI_RES_LOSSLESS cargo run --example tidal_track -- 14234201
```
Expected: primeiro som em ≤ 5 s; log mostra `192000 Hz 24/32`.

- [x] **Step 4: teste de seek**

Adicionar ao exemplo `TALUNE_TEST_SEEK=<segundos>`; ao receber `TrackStarted`, chamar `player.seek(seconds)`.
Expected: áudio muda de posição em ≤ 1,5 s.

- [x] **Step 5: teste de hog mode**

Run: `TALUNE_TEST_EXCLUSIVE=1 ...`
Expected: `exclusive` ou `fallback ... format_unsupported`, nunca panic.

- [x] **Step 6: commit**

```bash
cd talune-apple
git add native/examples/tidal_track.rs
git commit -m "test(native): play tracks through streaming source"
```

---

### Task 16: medir aceite e comparar

**Files:**
- Modify: `talune-core/crates/talune-playback/examples/ttfs_bench.rs` (modo `--stream`)
- Modify: registro de bench fora do repositório (não versionado)

- [x] **Step 0: adicionar `--stream` ao bench**

O bench da Task 1 mede `prepare` + `decode`, não a feature. Adicionar modo `--stream` que:
1. chama `StreamSource::open`;
2. marca `t_open` quando `open` retorna;
3. marca `t_first_pcm` no primeiro `pull` que devolve `Frames`;
4. marca `t_track_started` no `TrackStarted` do player (com device);
5. imprime os três tempos.

O aceite usa `t_track_started - t0`, não a soma do bench antigo.

- [x] **Step 1: rodar 10× em cache frio**

Comando:
```
rm -rf ~/Library/Caches/Talune
for i in $(seq 1 10); do cargo run --release --example ttfs_bench -- 14234201 HI_RES_LOSSLESS --stream; done
```
Expected: p95 de `t_track_started` ≤ 5 s.

- [x] **Step 2: rodar 16/44,1**

Expected: p95 ≤ 3 s.

- [x] **Step 3: medir memória**

Rodar o exemplo com `/usr/bin/time -l` e anotar `maximum resident set size`.
Expected: ≤ 64 MB acima do baseline medido na fase 0.

- [x] **Step 4: comparar hash**

O bench compara o PCM streamado com `decode()` da faixa em cache.
Expected: hash igual.

- [x] **Step 5: registrar o resultado fora do repositório**

Editar o registro de bench fora do repositório. Não é versionado; não há `git add`.

**Aceite:** tabela preenchida e todos os limites atingidos. Se TTFS > 10 s, não promover `Streaming` a default.

---

## Fase 1c — qualidade e device

### Task 17: `Ceiling` e escada de qualidade

**Files:**
- Create: `talune-core/crates/talune-playback/src/quality.rs`
- Modify: `talune-core/crates/talune-playback/src/resolver.rs`
- Modify: `talune-core/crates/talune-playback/src/lib.rs`
- Test: `talune-core/crates/talune-playback/src/quality.rs`

**Interfaces:**
- Consumes: `talune_api::Ceiling`, `talune_protocol::payloads::Quality`.
- Produces:
```rust
pub fn ladder(requested: &str, ceiling: Option<Quality>) -> Vec<&'static str>;
pub fn next_lower(current: &str) -> Option<&'static str>;
```
`ladder("HI_RES_LOSSLESS", Some(Quality::Lossless))` devolve
`["LOSSLESS", "HIGH"]`. Sem teto, devolve a escada completa a partir do pedido.
`next_lower("HI_RES_LOSSLESS") == Some("LOSSLESS")`, `next_lower("HIGH") == None`.

- [x] **Step 1: testes da escada**

```rust
#[test]
fn ceiling_skips_hi_res() {
    assert_eq!(ladder("HI_RES_LOSSLESS", Some(Quality::Lossless)), vec!["LOSSLESS", "HIGH"]);
}

#[test]
fn denial_walks_down_one_step() {
    assert_eq!(next_lower("HI_RES_LOSSLESS"), Some("LOSSLESS"));
    assert_eq!(next_lower("LOSSLESS"), Some("HIGH"));
    assert_eq!(next_lower("HIGH"), None);
}
```

- [ ] **Step 2: rodar e ver falhar**

Run: `cargo test -p talune-playback quality::`
Expected: FAIL, módulo não existe.

- [x] **Step 3: implementar**

`Quality` já tem `min` e ordem em `talune-api::quality`. `ladder` converte o pedido, aplica `ceiling.effective()` e devolve a sequência até `HIGH`. Se o pedido for `LOW`, a escada é só `LOW`; não subir qualidade.

- [x] **Step 4: ligar no resolver**

`TidalResolver` ganha `with_ceiling(Ceiling)`. `open` usa `ladder(...)[0]`; em `PlaybackError` de recusa/preview, tenta o próximo degrau uma vez por degrau e registra a qualidade efetiva. `prepare` também passa a usar `ladder`, para o caminho `Buffered` não pedir acima do teto.

- [ ] **Step 5: teste de recusa**

```rust
#[tokio::test]
async fn denied_hi_res_falls_back_to_lossless() {
    // servidor HTTP local: HI_RES → Denied; LOSSLESS → DASH FLAC
    // open devolve source e o log/evento mostra actual=LOSSLESS
}
```

- [x] **Step 6: rodar**

Run: `cargo test -p talune-playback quality:: resolver::`
Expected: PASS.

- [x] **Step 7: commit**

```bash
git add crates/talune-playback/src/quality.rs crates/talune-playback/src/resolver.rs crates/talune-playback/src/lib.rs
git commit -m "feat(playback): apply quality ceiling and fallback ladder"
```

**Aceite:** pedido acima do teto nunca vai à rede; recusa desce um degrau, não cai para preview nem para 16/44 silencioso.

---

## Fase 2 — robustez de rede

### Task 18: matriz de status e refetch de `playback_info`

**Files:**
- Modify: `talune-core/crates/talune-playback/src/stream/fetch.rs`
- Modify: `talune-core/crates/talune-playback/src/stream/source.rs`
- Modify: `talune-core/crates/talune-api/src/v1.rs` (expor `Retry-After` e mapear `PlaybackError`)
- Test: `talune-core/crates/talune-playback/tests/stream_decode.rs`

**Interfaces:**
- Produces: `FetchError::{Expired, RateLimited(Option<u64>), Status(u16), Network, Cancelled}`
- `StreamSource` guarda `client: V1Client` para refazer `playback_info`.
- `talune-api` expõe `PlaybackError` já tipado (`v1.rs:50`), não status cru.

- [x] **Step 1: teste com servidor fake**

Servidor local que responde 403 na primeira rodada e 200 na segunda; `StreamSource` deve refazer `playback_info` uma vez e continuar.
Expected: `TrackStarted` normal, sem erro.

- [x] **Step 2: teste 429**

Servidor devolve `Retry-After: 2`; o fetcher espera ≥ 2 s e tenta de novo; segunda resposta 200.
Expected: sucesso, sem `RATE_LIMITED`.

- [x] **Step 3: implementar**

- 403/410 → `playback_info` novo; trocar URLs; recalcular `k` por tempo, nunca por índice; retry único.
- 429 → respeitar `Retry-After` com teto de 10 s; vale para segmento **e** para `playback_info`. Para a API, `v1.rs` precisa ler o header antes de consumir o corpo.
- `PlaybackError::CredentialRevoked` → `SourceError::Network("unauthorized")`; refresh real fica na Task 19. Fazer branch pelo enum, não pelo status HTTP.
- 5xx/timeout/reset → retry com backoff exponencial dentro de uma janela de 10 s; depois devolve o erro tipado, sem URL.
- 404 → falha tipada com índice do segmento.

- [x] **Step 4: rodar**

Run: `cargo test -p talune-playback --test stream_decode status_`
Expected: PASS.

- [x] **Step 5: commit**

```bash
git add crates/talune-playback/src/stream/fetch.rs crates/talune-playback/src/stream/source.rs crates/talune-playback/tests/stream_decode.rs
git commit -m "feat(playback): handle expired segment urls and rate limits"
```

---

### Task 19: `TokenSource` e retry 401

**Files:**
- Modify: `talune-core/crates/talune-api/src/v1.rs`
- Modify: `talune-core/crates/talune-api/src/auth.rs`
- Test: `talune-core/crates/talune-api/src/v1.rs`

**Escopo:** dívida de auth, não de streaming. Só executar se o 401 bloquear a fase 1; caso contrário, mover para o plano de auth.

**Interfaces:**
- Produces:
```rust
pub trait TokenSource: Send + Sync {
    fn access_token(&self) -> String;
    fn refresh(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send + '_>>;
}
```
`V1Client::with_token_source(...)`; `V1Client` mantém `new(token, country)` para compatibilidade.

- [x] **Step 1: teste de retry único**

Mock de `TokenSource` que devolve token velho e depois novo; servidor fake responde 401 na primeira e 200 na segunda.
Expected: uma chamada de refresh, uma repetição, sucesso.

- [x] **Step 2: implementar**

`V1Client` guarda `Option<Arc<dyn TokenSource>>`. Em 401: refresh uma vez, troca o token, repete. Se repetir 401, devolve `DenialReason`/erro atual.

- [x] **Step 3: rodar**

Run: `cargo test -p talune-api token_source`
Expected: PASS.

- [x] **Step 4: commit**

```bash
git add crates/talune-api/src/v1.rs crates/talune-api/src/auth.rs
git commit -m "feat(api): refresh token once on unauthorized"
```

---

### Task 20: estado de rebuffer no protocolo

**Files:**
- Modify: `talune-protocol/schema/...` (status snapshot)
- Modify: `talune-protocol/src/lib.rs`
- Modify: `talune-core/crates/talune-player/src/event.rs`
- Test: `talune-protocol/tests/...`

**Interfaces:**
- Produces: campo opcional `buffering: Option<bool>` em `StatusSnapshot` e `PlaybackState`; sem evento `playback.buffering` separado.

- [x] **Step 1: spec e schema primeiro**

Adicionar o campo opcional em `talune-protocol`, regenerar fixtures e atualizar `docs/specs/protocol.md`.

- [x] **Step 2: teste de compatibilidade**

Payload antigo sem `buffering` continua válido; payload novo com `true` também.

- [x] **Step 3: implementar no core**

`StreamSource` expõe `is_buffering()`; player emite `State` com `buffering=true` quando o ring está vazio por > 250 ms e `false` ao retomar.

- [x] **Step 4: commitar nos dois repos, protocolo primeiro**

```bash
cd talune-protocol && git commit -m "feat(protocol): add optional buffering state"
cd ../talune-core && git commit -m "feat(player): report buffering state"
```

---

## Fase 3 — BTS, Windows e default

### Task 21: BTS por `Range`

> **Cancelada em 2026-10-30:** `ttfs_bench --probe-only` em 11344866, 14221362, 14230281 e 251380837 devolveu `application/dash+xml`; não há URL BTS para medir `Range`. O plano torna a task opcional quando LOSSLESS é DASH. Reabrir se uma faixa BTS aparecer.

**Files:**
- Create: `talune-core/crates/talune-playback/src/stream/bts.rs`
- Modify: `talune-core/crates/talune-playback/src/stream/source.rs`

**Interfaces:**
- Produces: `BtsSource` que implementa `Source` sobre um `Read + Seek` remoto com chunks de 1 MiB.

- [ ] **Step 1: medir `Range` na URL BTS real**

No `ttfs_bench`, pedir `Range: bytes=0-1023` na URL BTS e imprimir status. Se vier 200 sem `Accept-Ranges`, o BTS não suporta seek e a task é cancelada.
Expected: 206 com `Content-Range`.

- [ ] **Step 2: teste com servidor fake que suporta 206**

Expected: seek para 50% baixa só o range pedido.

- [ ] **Step 2: teste com servidor que ignora `Range`**

Expected: cai para forward-only; seek para trás reinicia a conexão.

- [ ] **Step 3: implementar e medir**

Se a fase 0 mostrar que LOSSLESS usa DASH, esta tarefa vira opcional e é marcada como tal no CHANGELOG.

---

### Task 22: OLD_AES em stream

> **Cancelada em 2026-10-30:** depende do `BtsSource` da Task 21; não há stream BTS para ligar o decrypt por range.

**Files:**
- Modify: `talune-core/crates/talune-api/src/decryption.rs`
- Modify: `talune-core/crates/talune-playback/src/stream/bts.rs`

**Interfaces:**
- Produces: `decrypt_range(key: &[u8], offset: u64, data: &[u8]) -> Vec<u8>` com o contador CTR derivado do offset.
- **Restrição:** `offset % 16 == 0`. O bloco CTR começa no múltiplo de 16; um range desalinhado precisa decifrar o bloco inteiro e descartar o prefixo.

- [ ] **Step 1: teste de equivalência**

Decifrar em dois pedaços com offsets múltiplos de 16 == decifrar o arquivo inteiro.
Expected: bytes idênticos. Teste também offset desalinhado (ex.: 1000): decifra do bloco 992 e descarta 8 bytes.

- [ ] **Step 2: implementar e ligar no `BtsSource`**

- [ ] **Step 3: commit**

```bash
git commit -m "feat(playback): stream legacy encrypted audio"
```

---

### Task 23: Windows em streaming e default

> **Parcial em 2026-10-31:** shared validado no Windows em 2026-10-30 (código
> em `talune-windows` c75af40, device Odyssey G5 shared, LOSSLESS 44,1/16,
> primeiro som em 0,4 s frio e 0,3 s quente); exclusive/DAC, bit-perfect,
> gapless e corte de rede não medidos; default continua `Buffered`.

**Files:**
- Modify: `talune-windows/engine` (resolver)
- Modify: `talune-core/crates/talune-playback/src/stream/mod.rs` (default)

- [ ] **Step 1: validar WASAPI exclusive com `Streaming` no Windows**

- [ ] **Step 2: rodar a suíte**

Run: `cd talune-windows/engine && cargo test`
Expected: verde.

- [ ] **Step 3: trocar o default**

`StreamMode::Streaming` vira default em `TidalResolver::new`; `Buffered` fica acessível por `with_mode(Buffered)`.

- [ ] **Step 4: atualizar docs, CHANGELOG, tags**

`talune-core v0.3.0`; apps acompanham.

---

## Ordem de execução

```
Task 1  → Task 2  (fase 0: medir e provar probe)
Task 3  → Task 4  → Task 5  → Task 6      (player, sem comportamento novo)
Task 7  → Task 8  → Task 9  → Task 10 → Task 11
Task 12 → Task 13 → Task 14 → Task 15 → Task 16 → Task 17
Task 18 → Task 19 → Task 20                (fase 2)
Task 21 → Task 22 → Task 23                (fase 3)
```

Cada tarefa termina com commit próprio. Não iniciar a seguinte com teste vermelho.

## Critério de parada

Parar e reavaliar se qualquer um acontecer:

- Task 2 falha: Symphonia não faz probe de fMP4 não-seekable. O desenho do reader muda.
- Task 5 muda mais de ~10 pontos do player além dos previstos.
- Task 12 não consegue garantir cancelamento em 1 s.
- Task 16 mede TTFS > 10 s em 24/192.
- Qualquer teste existente muda de expectativa sem justificativa escrita no commit.

## Rollback

`StreamMode::Buffered` é o default até a Task 23. Reverter o merge da fase 1b é trocar uma linha no resolver do app, sem tocar no player. O caminho antigo (`prepare` + `decode`) permanece compilado e testado.
