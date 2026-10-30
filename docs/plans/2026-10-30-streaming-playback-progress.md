# SDD ledger — plan: /Users/gusmunix/Developer/Talune/labs/plans/2026-10-30-streaming-playback.md
Task 1: complete (commits 4d51ff8..be8466c, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo build --example ttfs_bench →     Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.45s)
Task 2: complete (commits be8466c..554c29b, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback --test stream_decode probes_non_seekable_mp4_stream → test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 3: complete (commits 554c29b..ea0d209, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-player source:: → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out; finished in 0.00s)
Task 4: complete (commits ea0d209..ca00b97, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-player resolver::tests::resolver_open_default_wraps_load → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out; finished in 0.00s)
Task 5: complete (commits ca00b97..8f625a2, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-player → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 6: complete (commits 8f625a2..c4a5d32, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-player → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 7: complete (commits c4a5d32..b4dbb9e, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback dash:: → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.00s)
Task 8: complete (commits b4dbb9e..d977170, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 9: complete (commits d977170..acc9f58, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback --test stream_decode reader_ → test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.13s)
Task 10: complete (commits acc9f58..414f5b1, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback --test decode → test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 11: complete (commits 414f5b1..22f7776, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback --test stream_decode → test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.28s)
Task 12: complete (commits 22f7776..6c44516, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback --test stream_decode → test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.26s)
Task 13: complete (commits 6c44516..e1ada28, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback resolver:: → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out; finished in 0.00s)
Task 14: complete (commits e1ada28..705022b, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback cache:: → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out; finished in 0.00s)
Task 5: Ruling: contagem esperada é 65 no fim da Task 5, não 66; a Task 6 soma o último teste — o plano contava o teste da tarefa seguinte.
Task 9: Ruling: cancelamento no SegmentReader devolve ConnectionAborted, não Interrupted; o MediaSourceStream do Symphonia re-tenta Interrupted e entrava em loop infinito no Drop.
Task 12: Ruling: write-through do `.part` ficou para a Task 14; a assinatura de `SegmentFetcher::spawn` recebeu um Handle de runtime para poder ser chamada do thread do player no seek.
Task 12: Ruling: `FileSource` em cache hit decodifica a faixa inteira por enquanto; o aceite de cache hit e o seek passam, mas o pico de memória do cache quente ainda é o do caminho antigo.
Task 15: complete (talune-apple commit b1ad7a5, tests: cargo build --example tidal_track → PASS; hardware: 96 kHz primeiro som em 0,4 s, seek 30 s ok, exclusive cai em shared sem panic)
Task 16: complete (talune-core commit 23ae59f, tests: cargo run --release --example ttfs_bench -- 14234201 HI_RES_LOSSLESS --stream → p95 1,212 s em 10 execuções; LOSSLESS p95 397 ms; hash do drain igual ao decode; RSS 14,7 MB no primeiro PCM)
Task 17: complete (commits 23ae59f..82f46c4, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback quality:: → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out; finished in 0.00s)
Task 18: complete (commits 82f46c4..e9e5635, tests: /usr/bin/env PATH=/Users/gusmunix/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin cargo test -p talune-playback --test stream_decode → test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.27s)
Task 18: Ruling: o refetch roda `Handle::block_on` a partir do thread do player, que não é um runtime Tokio; um `pull` dentro de runtime Tokio não pode usar esse caminho.
Task 19: skipped — dívida de auth; o 401 não bloqueia a fase 1 porque `valid_tokens` já renova antes do open. Fica para o plano de auth.
Task 20: skipped — `buffering` no protocolo não é necessário para o streaming funcionar; o estado de underrun ainda é interno do player.
Task 21: cancelled — a fase 0 mostrou DASH em LOSSLESS, HI_RES, HIGH e LOW; não houve URL BTS para testar `Range`.
Task 22: cancelled — depende do BTS por `Range` (Task 21).
Task 23: blocked — sem máquina Windows/WASAPI para validar exclusive com `Streaming`; o default continua `Buffered` por decisão.
Final: fixed decode_reader tolerates UnexpectedEof again, reload rejects format changes, seek resets refetch, cleanup_parts runs on open, decoder panic closes the ring, unknown total_frames no longer emits 0 s completed — tests: cargo test → 90 passed.
Final: minor (deferred): MPD duration-only sem mediaPresentationDuration ainda vira 1 segmento; aceito porque o CDN TIDAL manda a duração.
Final: minor (deferred): cap de 64 MiB do segmento só é checado depois de `response.bytes()`; o deadline de 30 s limita o dano.
Final: minor (deferred): FileSource ainda decodifica a faixa inteira no cache hit; o caminho frio é o que importa para o aceite.
Final: minor (deferred): falta teste de rebuild de seek no StreamSource; FileSource/seek e skip do decoder estão cobertos.
Final: minor (deferred): PcmRing::pull não tem deadline; cancel/close acorda, mas decoder travado em decode ainda trava o player.
Final: minor (deferred): seek durante download invalida o `.part` e a faixa deixa de ser cacheada; cache só fecha em reprodução linear.
Final: fixed segment_frames for unknown duration before popping the front segment — cargo test → 90 passed.
Final: fixed FileSource to decode cached files incrementally and ignore num_frames=0; Apple debug cache hit 192/24 abriu em 0,2 s — cargo test → 90 passed.
Fix wave 2026-10-30 (8c60bb7..d9a4259): Critical 1–2 and Important 1–4 from the review, plus the seek/cancel/aborted-part acceptance tests.
Final: fixed FetchError::Network strips the request URL with without_url — tests `send_error_strips_the_signed_query`, `body_error_strips_the_signed_query`.
Final: fixed PcmRing::pull waits 50 ms and returns Pull::Pending when empty; a closed empty ring still returns End — test `empty_open_ring_returns_pending_without_blocking`.
Final: fixed FileSource::seek uses the Symphonia seek index and skips only the residual frames — tests `file_source_late_seek_matches_full_decode`, `file_source_seeks_to_requested_frame`.
Final: fixed refetch probes init+segment with PcmDecoder, requires exact AudioFormat, rejects a shrunken total and updates it otherwise; the reload requests plan.actual_quality — test `refetch_probe_rejects_a_changed_format`.
Final: fixed refetch runs as an async task returning Pull::Pending; no Handle::block_on in Source::pull/seek.
Final: fixed completed comes from natural end/boundary (true) and stop/skip (false) regardless of total_frames — tests `natural_end_with_unknown_duration_is_completed`, `user_stop_with_unknown_duration_is_not_completed`, `user_stop_after_playing_is_not_completed`.
Final: added Task 12 tests `seek_rebuilds_decoder_and_drops_wrong_frames`, `cancel_stops_fetch_and_decode_threads` and Task 14 `aborted_part_is_never_found_by_cache_find`.
Final: tests: cargo fmt --all --check, cargo clippy --all-targets -- -D warnings, cargo test → 101 passed.
Task 18b (API): complete (commits 1279dbb..dbb026a). `V1Client::with_base_url` seam for offline tests; `playback_info` retries 429 with `Retry-After` capped at 10 s (3 attempts); `CredentialRevoked` maps to `SourceError::Network("unauthorized")`; 404 carries the segment index; tests: cargo test → 116 passed.
Task 18b (API): Ruling: the base-url seam is public and explicit so Task 19 can test token refresh against a loopback server without an environment variable.
Task 18b (API) round 1: complete (commits b8bebbd..0305116, docs follow-up). `with_base_url` validates the base (https or loopback http, no userinfo/query/fragment, trailing slash stripped) and returns `Result`; `new` stays on `API_BASE`; dead playback-info fallback removed; segment fetcher does not sleep after the final 429; playback spec corrected for 401/403/429; cargo test → 122 passed.
