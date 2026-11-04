# Auditoria de licenças — 2026-10-31

Status: auditoria concluída. Há uma exceção MPL-2.0 aceita com plano de saída.

## 1. Escopo

Módulos de produto:

- `talune-protocol`
- `talune-core`
- `talune-windows`
- `talune-apple`
- `talune-android`
- `talune-design`

Fora do escopo: o acervo de pesquisa do workspace, que não entra no binário.

## 2. Método

- `cargo metadata --format-version 1` para o grafo resolvido.
- `cargo tree -e normal` para separar dependência de release de dev/test.
- Inspeção de `Cargo.toml`, `Cargo.lock`, `LICENSE`, `THIRD-PARTY.md`,
  `assets/` e arquivos de fonte.
- Classificação pela política de `THIRD-PARTY.md`.

## 3. Resultado por módulo

| Módulo | Dependências de release | Exceções |
| --- | --- | --- |
| `talune-protocol` | serde, thiserror e transitivas MIT/Apache | nenhuma |
| `talune-core` | FLAC/AAC, HTTP, SQLite, CLI | MPL-2.0 em `symphonia*` e `option-ext` |
| `talune-windows` | core + WASAPI + `windows` | herda MPL-2.0 do core |
| `talune-apple` | CoreAudio, `objc2`, `rtrb` | MPL-2.0 só em dev/test |
| `talune-android` | sem Gradle/Kotlin | nenhuma |
| `talune-design` | sem código; sem fontes/assets | nenhuma |

## 4. Exceções encontradas

### MPL-2.0

| Crate | Onde | Origem |
| --- | --- | --- |
| `symphonia` 0.6.1 | core; Windows release; Apple dev/test | decode FLAC/AAC/MP4 |
| `symphonia-bundle-flac` | idem | FLAC |
| `symphonia-codec-aac` | idem | AAC-LC |
| `symphonia-common` | idem | base |
| `symphonia-core` | idem | base |
| `symphonia-format-isomp4` | idem | MP4 |
| `symphonia-metadata` | idem | metadados |
| `option-ext` 0.2.0 | core; Windows; Apple dev/test | transitivo de `dirs` |

MPL-2.0 é weak copyleft. Os crates estão unmodified. O aviso e a origem ficam
em `THIRD-PARTY.md`.

### `r-efi`

`r-efi` 6.0.0 aparece no lock como
`MIT OR Apache-2.0 OR LGPL-2.1-or-later`. É target-only de UEFI e não entra no
grafo normal atual. Se UEFI entrar, a opção MIT/Apache deve ser escolhida.
LGPL não é aceitável no produto.

### Unicode-3.0

`icu_*`, `unicode-normalization` e `unicode-ident` usam Unicode-3.0. É
permissiva, mas não é MIT/Apache/BSD. O aviso deve acompanhar a distribuição.

## 5. O que não há

- Nenhum GPL, AGPL ou BUSL no grafo de produto.
- Nenhuma fonte TTF/OTF/WOFF.
- Nenhum asset de imagem em `talune-design`; a pasta `assets/` só tem README.
- Nenhum Gradle/Kotlin no Android ainda.
- Nenhum código de cliente de referência externo no binário.

## 6. Conclusão

A afirmação correta é:

> O Talune não usa GPL, AGPL ou BUSL. Usa MPL-2.0 de forma excepcional em
> `symphonia` e `option-ext`, com os crates unmodified e plano de saída.

A afirmação “apenas licenças permissivas” é falsa.

## 7. Gate futuro

Quando a política for automatizada:

- `cargo-deny` com allowlist de MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0 e
  exceção explícita para MPL-2.0;
- negar GPL, AGPL, BUSL, SSPL e licença desconhecida;
- inspecionar `Cargo.lock` e assets no CI;
- remover a exceção MPL quando o plano de saída concluir.

Ver [ADR 0014](../adr/0014-license-exceptions-and-exit.md).
