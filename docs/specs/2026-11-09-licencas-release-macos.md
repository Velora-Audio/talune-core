# Spec: licenças para o primeiro release macOS (DMG) — 2026-11-09

## Objective

Liberar o primeiro DMG macOS sem violar a regra do produto (AGENTS.md raiz §5,
`talune-core/AGENTS.md` §4.6): nenhum GPL/AGPL no binário. Três crates exigem
decisão do dono antes do release: `symphonia` 0.6.x + `option-ext` (MPL-2.0,
exceção aceita hoje só para "Windows release; Apple dev/test") e `rusty_aac`
2.0.1 (Apache-2.0 declarado, fora da lista de exceções do ADR 0014).

Usuário: dono do produto (único que cria tag e declara release). Sucesso: dono
escolhe uma opção por crate, ADR 0014 + audit + THIRD-PARTY atualizados, gate
de licença verde no alvo mac, aviso presente no `.app`/DMG.

## Estado atual verificado

Comandos executados em 2026-11-09 (macOS, sem instalar nada):

- `cargo tree --target aarch64-apple-darwin -e normal -i <crate>` em
  `talune-client/engine` e em `talune-client/src-tauri`.
- `cargo metadata --format-version 1 --filter-platform aarch64-apple-darwin`
  em `talune-client/engine`, com extração das licenças declaradas.
- Leitura de `talune-core/crates/talune-playback/Cargo.toml`,
  `talune-client/engine/Cargo.toml`, `talune-client/src-tauri/Cargo.toml`,
  `THIRD-PARTY.md`, ADR 0014, audit 2026-10-31, registry
  `~/.cargo/registry/src/*/rusty_aac-2.0.1/{Cargo.toml,LICENSE,README.md}`.
- `cargo-deny` não instalado; nenhum `deny.toml` no core (`glob` vazio).

Resultado (alvo `aarch64-apple-darwin`, grafo normal):

| Crate | Licença declarada | Caminho no grafo mac |
| --- | --- | --- |
| `rusty_aac` 2.0.1 | Apache-2.0 | `talune-playback` → `taluned-win` (`talune-client/engine`) → `talune-client` (`src-tauri`, dep `target.cfg(macos)`) |
| `symphonia` 0.6.1 | MPL-2.0 | idem |
| `symphonia-bundle-flac`, `symphonia-codec-aac`, `symphonia-common`, `symphonia-core`, `symphonia-format-isomp4`, `symphonia-metadata` | MPL-2.0 | transitivos de `symphonia` |
| `option-ext` 0.2.0 | MPL-2.0 | `dirs-sys` 0.5.0 ← `dirs` 6.0.0 (MIT OR Apache-2.0) ← `talune-api` / `talune-library` / `talune-playback` → `taluned-win` → `talune-client` |
| `dirs` 6.0.0 / `dirs-sys` 0.5.0 | MIT OR Apache-2.0 | vide acima |

Árvores literais (resumo):

- `rusty_aac v2.0.1 ← talune-playback ← taluned-win [← talune-client no src-tauri]`.
- `symphonia v0.6.1 ← talune-playback ← taluned-win [← talune-client]`.
- `option-ext ← dirs-sys ← dirs ← talune-api ← talune-engine-dispatch ← taluned-win`
  (e ramos paralelos via `talune-library` e `talune-playback`).

Pontos que divergem dos docs atuais:

1. ADR 0014 §"O `talune-apple-native` normal não usa `symphonia`…" e
   THIRD-PARTY.md ("Apple native release graph does not include it") estão
   desatualizados para a topologia atual: o composition root
   `talune-client/engine` (`taluned-win`, dependência incondicional de
   `talune-playback`) é dependência `cfg(macos)` do `src-tauri`, logo o DMG
   macOS **inclui** `symphonia*` e `option-ext` no grafo normal — não só em
   dev/test.
2. `rusty_aac 2.0.1` já está listado em `THIRD-PARTY.md` como Apache-2.0, mas
   não aparece na auditoria 2026-10-31 nem no ADR 0014 (lista de exceções e
   plano de saída não o citam). Falta decisão registrada.
3. `talune-playback/Cargo.toml`: `rusty_aac = { version = "2.0.1",
   default-features = false }` (SIMD desligado, conforme THIRD-PARTY) e
   `symphonia = { version = "0.6.1", default-features = false, features =
   ["flac", "aac", "isomp4", "opt-simd"] }`. `decode.rs` usa os dois: tenta
   `rusty_aac::AacDecoder` primeiro, cai para `symphonia` como fallback/demux
   MP4 (`get_probe`, `get_codecs`). `cache.rs` usa `dirs::cache_dir`.

`rusty_aac` no registry:

- `Cargo.toml` (normalizado): `license = "Apache-2.0"`, repo
  `https://github.com/Remade-With-Rust/remade_ffmpeg_rs`, `authors = ["Mata
  Network"]`, sem build script, features `default = ["simd"]`.
- Arquivo `LICENSE`: texto da Apache-2.0 (cabeçalho conferido nos 15 primeiros
  linhas).
- `README.md`: alega Rust puro, sem C/FFI, sem runtime deps, verificado contra
  a suíte de conformidade ISO/IEC 14496-26 com FFmpeg 8.1.2 como referência de
  medição ("within 1 LSB of FFmpeg"), fuzzing e `cargo vet`. Origem em FFmpeg
  **como referência de conformidade, não como código derivado declarado** —
  nada no manifesto/README indica fork ou vínculo LGPL/GPL. Verificação de
  proveniência além do registry (diff contra FFmpeg, scan de headers) **não**
  foi feita nesta spec.

## Risco por crate

MPL-2.0 é copyleft por arquivo: obrigações (crates unmodified) = manter avisos
de copyright/licença, disponibilizar o fonte dos arquivos MPL correspondentes
(os releases crates.io bastam enquanto unmodified) e documentar a exceção; se
um arquivo MPL for modificado, o arquivo modificado deve ser disponibilizado
sob MPL. Não há contaminação do binário inteiro como na GPL, e a regra
"sem GPL/AGPL" continua atendida — mas a afirmação "só permissivas" segue
falsa e cada release precisa informar a exceção.

- `symphonia*` 0.6.1 (MPL-2.0): risco **médio, bloqueia release sem decisão**.
  Está no grafo normal do DMG (contradiz ADR 0014). Uso real em `decode.rs`
  (demux MP4 + fallback AAC/FLAC). Obrigações: aviso + fonte (crates.io) no
  bundle; manter unmodified. Saída é cara (paridade FLAC/AAC/HE-AAC/trim/DASH,
  ADR 0014).
- `option-ext` 0.2.0 (MPL-2.0): risco **baixo, saída barata**. Transitivo via
  `dirs` (usado em `cache.rs` e paths de `talune-api`/`talune-library`).
  Mesmas obrigações MPL. Saída: remover `dirs` ou trocar por resolvedor
  próprio/permissivo — mas isso é mudança de código, não cabe neste release.
- `rusty_aac` 2.0.1 (Apache-2.0 declarado): risco **baixo-médio, pendência
  formal**. Apache-2.0 é permissiva e compatível com a política; zero deps
  declaradas; sem FFI. Risco residual: proveniência (projeto jovem, alega
  medição contra FFmpeg; sem auditoria de clean-room nesta spec) e ausência no
  ADR 0014/audit (gate futuro com allowlist pode falhar por "crate não
  listado"). Não é copyleft, não exige fonte além do aviso.

Nenhum GPL/AGPL/BUSL/SSPL encontrado no grafo normal mac neste levantamento.

## Adendo pós-fast-forward (+21 core, +8 client, +1 protocol)

Rechecagem em 2026-11-09 após fast-forward, alvo `aarch64-apple-darwin`,
`cargo tree -e normal --prefix none` em `talune-client/engine` e
`talune-client/src-tauri` + `cargo metadata --filter-platform`:

- Novo: `webbrowser` 1.2.6 (MIT OR Apache-2.0), via `talune-api`
  (`src/lastfm.rs`, `src/auth.rs` — fluxo Last.fm/scrobble com abertura de
  browser). Licença dentro da allowlist; sem exceção necessária, só aviso.
- Novo: `sha2` (MIT OR Apache-2.0, workspace) em `talune-api` (cliente
  Last.fm assinado). Dentro da allowlist.
- Servidor loopback sem framework novo: `tokio::net::TcpListener` em
  `127.0.0.1:0` (`auth.rs`) + HTTP manual; nenhum `axum`/`warp`/`tiny-http`
  no grafo normal.
- Observação: `webpki-roots` 1.0.11 aparece como CDLA-Permissive-2.0
  (transitivo de rustls, pré-existente ao HTTP do produto, não dos +21
  commits). CDLA-Permissive-2.0 é permissiva, mas não está na allowlist
  proposta do gate futuro — incluir na allowlist ou trocar por
  `webpki-roots` alternativo quando o `deny.toml` for criado.
- `symphonia*`, `option-ext`, `rusty_aac`: inalterados (versões e caminhos
  iguais ao levantamento acima). Conclusão e recomendação O1 inalteradas.

## Opções

### O1. Estender a exceção MPL ao Apple release com aviso (recomendado para `symphonia` + `option-ext`)

Aceitar `symphonia*` e `option-ext` no DMG macOS nos mesmos termos do Windows:
unmodified, aviso + fonte, exceção rastreada com plano de saída. Dono atualiza
ADR 0014 e audit; aviso embarca no bundle (ver passos). Custo: só docs +
empacotamento. Mantém decode atual (sem regressão de FLAC/AAC/MP4).

### O2. Substituir decoder AAC (alternativa de médio prazo, não para este DMG)

Trocar `symphonia-codec-aac` por `rusty_aac` como único AAC e `symphonia` só
como demux, ou remover `symphonia` quando houver paridade (critérios ADR 0014:
FLAC 16/44.1 e 24/96 hash estável, AAC-LC ≤ 1 LSB, HE-AAC/SBR 44,1 kHz, trim
`elst`/`iTunSMPB`, seek/DASH sem regressão, Rust puro sem FFI). Não existe
substituto aprovado; `claxon`/`hound` cobrem FLAC, não AAC/MP4. Requer suíte de
paridade verde + ADR nova. Não bloqueia O1; pode correr em paralelo.

### O3. Feature-gate por plataforma (alternativa arquitetural)

Gatar `symphonia`/`dirs` no `talune-playback` (ex.: feature `decode-symphonia`,
`paths-dirs`) e ligar só onde a exceção vale; no mac, usar `rusty_aac` +
resolvedor próprio. Custo: refator de `decode.rs`/`cache.rs`, novos testes por
alvo, risco de divergência de comportamento entre Windows e mac (viola o
espírito de "regra uma vez no core"). Só faz sentido junto com O2.

Para `rusty_aac`: as opções são (a) registrar como dependência Apache-2.0
aprovada (sem exceção, só aviso THIRD-PARTY) — recomendado; ou (b) exigir
auditoria de proveniência prévia (scan de código + pin de versão + `cargo vet`)
antes de aprovar — adia o DMG.

Para `option-ext`: O1 agora + saída barata (remover `dirs`) como follow-up com
critério "paths idênticos nos testes e zero MPL em `cargo tree -e normal`".

## Recomendação

1. `symphonia*` + `option-ext`: **O1** — estender exceção ao Apple release com
   aviso no bundle. Motivo: DMG atual já puxa os dois via `taluned-win`;
   remover agora é refator com risco de regressão de decode/paths; MPL
   unmodified com aviso cumpre a licença sem violar "sem GPL/AGPL".
2. `rusty_aac` 2.0.1: **opção (a)** — aprovar como Apache-2.0 com aviso,
   pin em `2.0.1`, `default-features = false` mantido; registrar
   follow-up opcional de proveniência (não bloqueante).
3. Não atrasar o DMG por O2/O3; abrir follow-ups com critérios do ADR 0014.

## Passos concretos (dono decide; agente não commita)

1. ADR 0014: trocar "Windows herda a exceção; Apple só em dev/test" por
   "Windows e macOS (DMG via `talune-client/engine` → `taluned-win` →
   `talune-playback`) herdam a exceção; dev/test em ambos". Adicionar linha
   `rusty_aac 2.0.1 — Apache-2.0, aprovado, sem exceção, pin + SIMD
   desligado`. Registrar decisão O1 e follow-ups O2/`dirs`.
2. Audit: criar adendo ou nova revisão do audit citando esta spec, com as
   árvores `aarch64-apple-darwin` acima e a ressalva de que a checagem FFmpeg
   de proveniência do `rusty_aac` não foi feita.
3. `THIRD-PARTY.md` (core): corrigir o parágrafo `symphonia` ("Apple native
   release graph does not include it" → "incluído no DMG macOS via
   `taluned-win`"); manter tabela (já lista os três). Espelhar aviso onde o
   cliente empacota (ver item 4).
4. Aviso no bundle mac: incluir `THIRD-PARTY.md` (ou equivalente gerado) no
   `.app` — sugestão: `Talune.app/Contents/Resources/THIRD-PARTY.md` — e
   referenciá-lo na UI Sobre/Créditos; incluir fonte MPL (links crates.io +
   nota unmodified) e texto Apache-2.0/Unicode-3.0. Confirmar caminho exato no
   repo `talune-client` (empacotamento Tauri) antes do release.
5. Travar versão: manter `rusty_aac = "=2.0.1"` ou revisar a cada bump com
   re-checagem de licença; idem `symphonia 0.6.1`, `option-ext 0.2.0`.
6. Gate: quando adotar `cargo-deny`, `allowlist = [MIT, Apache-2.0, BSD, ISC,
   Zlib, Unicode-3.0]` + `exceção explícita MPL-2.0 (symphonia*, option-ext)`
   e deny em GPL/AGPL/BUSL/SSPL/desconhecida; rodar no CI para o alvo
   `aarch64-apple-darwin` (não só host).

## Comandos

```powershell
cargo tree --target aarch64-apple-darwin -e normal -i rusty_aac
cargo tree --target aarch64-apple-darwin -e normal -i symphonia
cargo tree --target aarch64-apple-darwin -e normal -i option-ext
cargo metadata --format-version 1 --filter-platform aarch64-apple-darwin
cargo deny check licenses
```

(`cargo deny` só se já instalado; não instalar nesta tarefa. Nesta spec ele
não estava instalado e não foi executado.)

## Project Structure

- Spec: `talune-core/docs/specs/2026-11-09-licencas-release-macos.md` (este
  arquivo; único arquivo criado).
- Decisão: `talune-core/docs/adr/0014-license-exceptions-and-exit.md`.
- Evidência: `talune-core/docs/specs/2026-10-31-license-audit.md` (+ adendo).
- Avisos: `talune-core/THIRD-PARTY.md` + bundle mac (`talune-client`,
  `Contents/Resources/`, tela Sobre).
- Código envolvido (não tocado): `talune-core/crates/talune-playback`
  (`Cargo.toml`, `src/stream/decode.rs`, `src/cache.rs`),
  `talune-client/engine/Cargo.toml`, `talune-client/src-tauri/Cargo.toml`.

## Code Style

Nenhum código nesta spec. Docs seguem o padrão dos ADRs/audits: tabelas de
crate/versão/licença/uso, árvores literais curtas, afirmação comercial correta
("sem GPL/AGPL/BUSL; MPL-2.0 excepcional, revisada") — nunca "só permissivas".

## Testing Strategy

Sem testes novos nesta spec. Verificação foi por inspeção + `cargo tree` /
`cargo metadata` no alvo mac. Paridade de decode (FLAC/AAC/HE-AAC/trim/DASH)
permanece como critério de qualquer troca futura (ADR 0014), não deste release.

## Boundaries

- Always: citar evidência (comando + saída resumida); manter crates unmodified;
  embarcar avisos no bundle.
- Ask first: qualquer bump de `rusty_aac`/`symphonia`/`dirs`; qualquer
  feature-gate ou remoção de `dirs`; declarar release/tag (só o dono).
- Never: commitar nesta tarefa (só markdown solicitado); acessar `labs/refs`;
  copiar código de referência; declarar "apenas permissivas"; incluir
  GPL/AGPL/BUSL no binário; instalar ferramentas.

## Success Criteria

- [ ] Dono escolheu O1 (ou alternativa) para `symphonia*`/`option-ext` e (a)
  ou (b) para `rusty_aac`, por escrito.
- [ ] ADR 0014 atualizado: exceção mac + `rusty_aac` aprovado + follow-ups.
- [ ] Audit com adendo cobrindo `aarch64-apple-darwin` e `rusty_aac`.
- [ ] `THIRD-PARTY.md` corrigido (trecho Apple) e espelhado no bundle mac.
- [ ] `THIRD-PARTY` presente no `.app` (`Contents/Resources/`) e linkado na UI
  Sobre; DMG contém o `.app` com o aviso.
- [ ] `cargo tree -e normal` no alvo mac sem GPL/AGPL/BUSL/SSPL; `cargo deny
  check licenses` verde quando o gate existir.
- [ ] Nenhum outro arquivo alterado por esta spec.

## Open Questions

1. Dono aprova O1 (exceção MPL no DMG mac) ou prefere adiar o DMG para
   remover `symphonia`/`dirs` antes?
2. `rusty_aac`: aprovação direta como Apache-2.0 (a) ou com auditoria de
   proveniência prévia (b)? Pin exato `=2.0.1`?
3. Caminho canônico do aviso no `.app`/Tauri e texto da tela Sobre — onde no
   `talune-client`?
4. `option-ext`: follow-up de remoção do `dirs` entra em qual milestone, com
   qual resolvedor substituto?
5. Gate `cargo-deny`/`deny.toml`: quem cria, em qual repo, e CI roda para
   `aarch64-apple-darwin` além do host?
6. Necessário incluir fonte MPL dentro do DMG (além de links crates.io) para
   atender "disponibilizar fonte correspondente"?
