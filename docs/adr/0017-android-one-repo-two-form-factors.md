# ADR 0001 — Um repo para Android e Android TV

Status: aceito em 2026-10-27.

## Contexto

Android e Android TV usam Kotlin, Compose, Media3 e o mesmo core. Muda o layout,
o manifesto e a distribuição.

## Decisão

1. Um repositório.
2. Um `applicationId`.
3. Flavors `phone` e `tv`.
4. Módulos de feature compartilhados.
5. Um pipeline de bindings e versão.
6. Play Console distribui por form factor.

## Consequências

Positivas:

- Modelo, playback e design compartilhados.
- Um pipeline de FFI.
- Um lugar para o Media3.
- Build e versão únicos.

Negativas:

- Manifesto e recursos condicionais.
- Risco de UI de phone vazar para TV.
- CI precisa buildar os dois flavors.

## Alternativas descartadas

- Dois repos: duplicaria cliente e playback.
- Dois applicationIds: duas fichas na loja sem necessidade.
- UI web: contraria UI nativa.
