# ADR 0014 — Exceções de licença e plano de saída

- Status: aceito com plano de saída
- Data: 2026-10-31
- Contexto: `THIRD-PARTY.md`,
  `docs/specs/2026-10-31-license-audit.md`,
  `docs/adr/0004-proprietary-license.md` e
  `docs/adr/0006-symphonia-0-6.md`

## Contexto

A regra do produto é simples: nenhum GPL, AGPL, BUSL ou código proprietário de
terceiro no binário. Isso não é o mesmo que “só licenças permissivas”.

A auditoria de 2026-10-31 encontrou duas famílias MPL-2.0 no grafo normal do
core e do Windows:

- `symphonia` e os crates `symphonia-*` 0.6.1;
- `option-ext` 0.2.0, transitivo de `dirs`.

MPL-2.0 é weak copyleft. Não é viral como GPL, mas tem obrigações por arquivo
quando o crate é modificado, e exige aviso e disponibilização do código-fonte
MPL correspondente.

O `r-efi` 6.0.0 aparece no lock como
`MIT OR Apache-2.0 OR LGPL-2.1-or-later`. Ele é target-only de UEFI e não entra
no grafo normal de core, Windows ou Apple. Se um target UEFI for adicionado, a
opção MIT/Apache deve ser escolhida; LGPL não é aceitável.

O `talune-apple-native` normal não usa `symphonia` nem `option-ext`. Eles
aparecem apenas no grafo de dev/test, via `talune-playback` dos exemplos.

## Decisão

1. **Aceitar MPL-2.0 como exceção temporária**, não como permissiva.
   `symphonia` e `option-ext` ficam unmodified, com aviso em
   `THIRD-PARTY.md`.
2. **Não aceitar GPL, AGPL, BUSL ou proprietário de terceiro** no binário.
3. **Não usar a branch LGPL do `r-efi`**. Em target UEFI, escolher MIT ou
   Apache-2.0; o build atual não inclui UEFI.
4. **Manter `Unicode-3.0`** nos crates de ICU/Unicode. É permissiva, mas exige
   aviso próprio; não é MIT/Apache.
5. **Não declarar “apenas permissivas”** em README, release note ou resposta
   comercial. A descrição correta é: “sem GPL/AGPL/BUSL; MPL-2.0 excepcional,
   revisada”.
6. **Plano de saída:** substituir MPL-2.0 quando existir alternativa
   permissiva com paridade de decode e testes. Até lá, a exceção é rastreada,
   não silenciosa.

## Plano de saída

### `option-ext`

É o caso mais barato. `option-ext` entra por `dirs`. A saída é remover `dirs`
do core ou trocar por resolução de diretório própria/por plataforma com
licença permissiva. Critério: paths de cache/config/state idênticos nos testes
e nenhuma dependência MPL no `cargo tree -e normal`.

### `symphonia`

É o caso caro. O decode depende de FLAC, AAC-LC, MP4/DASH, trim de AAC e
HE-AAC. A saída exige um decoder permissivo com paridade nos testes atuais:

- FLAC 16/44.1 e 24/96 com hash PCM estável;
- AAC-LC com diferença máxima de 1 LSB;
- HE-AAC/SBR em 44,1 kHz;
- trim por `elst`/`iTunSMPB`;
- seek e streaming DASH sem regressão;
- Rust puro, sem C/FFI e sem GPL.

Nenhum substituto está aprovado nesta ADR. `claxon`/`hound` podem cobrir FLAC,
mas não substituem o conjunto AAC/MP4. A troca só acontece com suíte de
paridade verde e decisão nova.

## Consequências

- `THIRD-PARTY.md` passa a listar a exceção e o plano.
- O CI deve ganhar um gate de licença (`cargo-deny` ou `cargo-about`) quando a
  política for aplicada automaticamente.
- Release passa a informar “MPL-2.0 excepcional” enquanto a dependência
  existir.
- Windows herda a exceção via `talune-playback`; Apple só em dev/test.
- Nenhum arquivo GPL/AGPL/BUSL entra no produto.

## Proveniência

Auditoria feita com `cargo metadata --format-version 1` e
`cargo tree -e normal`, além de inspeção de assets, fontes e manifests em
2026-10-31. O catálogo de referências externas não faz parte do binário.
