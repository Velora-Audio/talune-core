# Documentação do Talune Core

Índice dos documentos vivos deste repositório.

## Comece aqui

- [Rota](route.md): estado real, migração e próximo passo.
- [Arquitetura](specs/architecture.md): multi-repo, fronteiras e contrato.

## Estado

- [Sistema](system.md): o que o produto tem e faz hoje.
- [Status](status.md): pronto, bloqueios e pendências.
- [Roadmap](roadmap.md): fases e critérios de saída.

## Specs

- [Produto](specs/product.md): visão, personas e escopo.
- [Autenticação](specs/auth.md): OAuth PKCE, sessão e tokens.
- [Playback](specs/playback.md): v1, BTS/DASH em claro, recusa de DRM e fila.
- [Decoding](specs/decoding.md): FLAC/AAC para PCM, limites e verificação.
- [Motor de áudio](specs/audio-engine.md): abstração, WASAPI, dispositivos.
- [CLI](specs/cli.md): comandos, flags e exemplos.
- [Shuffle](specs/smart-shuffle.md): escopos, filtros e abas.
- [Biblioteca](specs/library.md): SQLite, sync, filtros e downloads.
- [Busca](specs/search.md): ranking, topResult e autocomplete.
- [Player](specs/player.md): player compartilhado, traits de saída, comandos e eventos.
- [FFI](specs/ffi.md): superada; histórico da ponte planejada (ADR 0004 da raiz).
- [Segurança](specs/security.md): ameaças, segredos e privacidade.
- [Testes](specs/testing.md): cobertura e matriz manual.
- [Buffer progressivo](specs/2026-10-31-progressive-buffer.md): alvo não implementado, critérios e testes.
- [Licenças](specs/2026-10-31-license-audit.md): auditoria, exceção MPL-2.0 e plano de saída.
- [TIDAL auth](specs/tidal/auth.md).
- [TIDAL playback v1](specs/tidal/playback-v1.md).
- [TIDAL playback v2](specs/tidal/playback-v2.md).

## Agentes

- [AGENTS.md](../AGENTS.md): regras e invariantes.
- [Skills](skills.md): packs instalados e quando invocar.

## Decisões

- [ADR 0001](adr/0001-playback-providers.md): provedores de playback.
- [ADR 0002](adr/0002-unofficial-session.md): sessão desktop e modo legado.
- [ADR 0003](adr/0003-ui-ipc.md): superado por ADR 0005.
- [ADR 0004](adr/0004-proprietary-license.md): licença proprietária.
- [ADR 0005](adr/0005-multi-repo.md): multi-repo e contrato versionado;
  superado pelo ADR 0002 da raiz.
- [ADR 0006](adr/0006-symphonia-0-6.md): Symphonia 0.6 e features mínimas.
- [ADR 0007](adr/0007-shared-player.md): player compartilhado no core.
- [ADR 0008](adr/0008-credential-candidates.md): credenciais de app e rotação.
- [ADR 0010](adr/0010-auth-market-standard.md): padrão de auth do mercado.
- [ADR 0011](adr/0011-community-auth-policy.md): política de auth da comunidade.
- [ADR 0012](adr/0012-community-playback-drm-policy.md): política de DRM.
- [ADR 0013](adr/0013-he-aac-aac-trim-and-resumable-fetch.md): HE-AAC, trim
  de AAC e download retomável.
- [ADR 0014](adr/0014-license-exceptions-and-exit.md): exceção MPL-2.0 e
  plano de saída.
- [ADR 0015](adr/0015-login-manager-in-core.md): `LoginManager` no core.
- [ADR 0016](adr/0016-transport-per-platform.md): transporte por plataforma;
  emendado pelo ADR 0004 da raiz.
- [ADR 0017](adr/0017-playback-source-quality-volume.md): origem, qualidade e
  volume no core.
- [ADR 0018](adr/0018-track-manifests-format-selection.md): seleção de formato
  por `trackManifests`.

## Processo

- [CONSTRAINTS.md](../CONSTRAINTS.md): barra de qualidade.
