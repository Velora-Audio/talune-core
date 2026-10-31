# Third-party notices

## License policy

Talune contains no GPL, AGPL or BUSL code. It is **not** “permissive licenses
only”: the MPL-2.0 crates below are an accepted, documented exception with an
exit plan. See
[ADR 0014](docs/adr/0014-license-exceptions-and-exit.md) and the
[license audit](docs/specs/2026-10-31-license-audit.md).

## Rust crates

| Crate | Version | License | Use |
| --- | --- | --- | --- |
| `rusty_aac` | 2.0.1 | Apache-2.0 | HE-AAC/SBR and AAC decode |
| `symphonia` | 0.6.1 | MPL-2.0 | FLAC, AAC-LC fallback and MP4 demux |
| `symphonia-bundle-flac` | 0.6.1 | MPL-2.0 | FLAC |
| `symphonia-codec-aac` | 0.6.1 | MPL-2.0 | AAC-LC |
| `symphonia-common` | 0.6.1 | MPL-2.0 | Symphonia base |
| `symphonia-core` | 0.6.1 | MPL-2.0 | Symphonia base |
| `symphonia-format-isomp4` | 0.6.1 | MPL-2.0 | MP4 demux |
| `symphonia-metadata` | 0.6.1 | MPL-2.0 | Metadata |
| `option-ext` | 0.2.0 | MPL-2.0 | Transitive through `dirs` |

`rusty_aac` is used unmodified, with its default SIMD feature disabled. Its
license text is available at
<https://github.com/Remade-With-Rust/remade_ffmpeg_rs/blob/main/LICENSE>.

The MPL-2.0 crates are used unmodified. Their source is available from their
crates.io releases. `symphonia` is used by the core and Windows release graph;
the Apple native release graph does not include it, but Apple dev/test does.
`option-ext` is in the core/Windows normal graph and Apple dev/test graph.

## Target-only dependency

`r-efi` 6.0.0 is `MIT OR Apache-2.0 OR LGPL-2.1-or-later`. It is a UEFI-only
target dependency and is not in the current normal core, Windows or Apple
build. If a UEFI target is added, select MIT or Apache-2.0; do not select
LGPL-2.1-or-later.

## Unicode data

`icu_*`, `unicode-normalization` and `unicode-ident` use the Unicode-3.0
license. The license notice must ship with distributions that include them.

## Exit plan

- `option-ext`: remove `dirs` or replace it with a permissive path resolver.
- `symphonia`: replace only when a permissive decoder passes the FLAC 16/24,
  AAC-LC, HE-AAC/SBR, AAC trim and DASH tests.
- No replacement is approved yet. Do not call the product “permissive-only”
  until this section is empty.

## Test fixtures

`crates/talune-playback/tests/fixtures/aac-lc.mp4` and `he-aac.mp4` come from
[CIoudGuy/tidalfast](https://github.com/CIoudGuy/tidalfast), MIT. The full
notice is in `crates/talune-playback/tests/fixtures/NOTICE.md`.

Copyright (c) 2026 Carmine Paolino

Copyright (c) 2026 CIoudGuy
