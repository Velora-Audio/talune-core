# ADR 0004 — Licença proprietária

Status: aceito em 2026-10-25. Revisado em 2026-10-27.

## Contexto

O produto será distribuído como código fechado. O repositório usava Apache-2.0,
que permite binário fechado, mas também permite reuso do código publicado por
terceiros.

## Decisão

1. Todos os repos do produto declaram `LicenseRef-Proprietary`.
2. `LICENSE` contém os termos proprietários; todos os direitos reservados.
3. Os repositórios ficam privados.
4. Nenhum código GPL, AGPL ou de licença incompatível entra no binário.
5. Dependências passam por checagem de licença antes de release.
6. Ferramentas de desenvolvimento não entram em release nem em pacote
   distribuído.

## Consequências

- Distribuição pública de binário exige EULA própria e revisão jurídica.
- O código Apache-2.0 já publicado em commits anteriores continua licenciado
  de forma irrevogável para quem o obteve; a mudança vale do commit atual em
  diante.
- O histórico deste repositório começa em 2026-10-27, sem commits anteriores.

## Pendências

- Adicionar `cargo-deny` com allowlist de licenças no CI.
- Definir EULA de distribuição.
