# Product spec — Talune Music App

Última atualização: 2026-10-25.

## 1. Problema

Ouvintes de TIDAL em desktop não têm um cliente com:

- áudio bit-perfect e seleção explícita de dispositivo;
- indicação honesta do formato efetivo de saída;
- controle claro de qualidade, fila e dispositivo;
- UX polida no desktop.

O app oficial prioriza conveniência, não controle de áudio. O UAPP prioriza
áudio, não UX. O Talune ocupa o espaço entre os dois.

## 2. Visão

Cliente TIDAL third-party, desktop-first, com áudio de qualidade audiófila e
interface no nível dos melhores players de streaming.

Princípios:

1. **Áudio honesto.** O app mostra exatamente o que está saindo: sample rate,
   bit depth, canais, dispositivo, se é bit-perfect ou não.
2. **UX silenciosa.** Pouca chrome, tipografia forte, capa e metadados no centro.
3. **Sem DRM quebrado.** Se o conteúdo exigir Widevine/FairPlay, o app não
   tenta contornar. Ele informa e recusa.
4. **Portável.** Core Rust; backend de áudio nativo por plataforma.
5. **Split-ready.** O monorepo pode virar multi-repo sem reescrita.

## 3. Estado atual (fase 2 parcial)

O que já roda hoje (Windows, CLI Rust):

- login OAuth PKCE com app de desenvolvedor (preview 30 s) e caminho legado
  experimental com sessão do desktop oficial (FLAC full);
- busca, faixa e playbackinfo v1; v2 search/track/manifest;
- download + descriptografia OLD_AES + decode FLAC + WASAPI exclusive;
- fila com prefetch da próxima faixa;
- seletor de dispositivo por friendly name.

O que ainda não existe: UI, macOS/Linux, gapless polido, scrobble,
persistência de fila. Detalhe em [status](../status.md).

## 4. Personas

### Audiophile desktop

Tem DAC externo, quer WASAPI exclusive, sample rate nativo, gapless e saber se
está em bit-perfect. Aceita perder Atmos para ter FLAC puro.

### Usuário TIDAL cotidiano

Quer buscar, ouvir playlists, favoritar e ver letras. Não quer configurar
áudio. Usa o modo padrão. (Persona atendida só depois da UI.)

### Usuário de TV

Navegação por controle remoto, letras grandes, scrobble automático, foco
visível. (Fora do horizonte atual.)

## 5. Escopo do MVP (Windows)

| Item | Estado |
| --- | --- |
| Login OAuth PKCE | implementado (CLI) |
| Sessão legado experimental (desktop oficial) | implementado (CLI) |
| Busca v1/v2 | implementado (CLI) |
| Playbackinfo + manifest BTS | implementado |
| FLAC + OLD_AES + decode | implementado |
| WASAPI exclusive | implementado |
| Seletor de dispositivo | implementado (CLI) |
| Fila com prefetch | implementado (CLI) |
| Indicador bit-perfect | parcial (ver [audio-engine](audio-engine.md)) |
| Gapless real | pendente |
| UI nativa (ADR 0003) | não iniciada |
| Last.fm | não iniciado |

Não inclui no MVP: Atmos, MQA, vídeo, download offline, letras sincronizadas,
Android/iOS/TV.

## 6. Modos de playback

| Modo | Fonte | DRM | Bit-perfect | Estado |
| --- | --- | --- | --- | --- |
| Legado experimental | API v1 + sessão do desktop oficial | OLD_AES (transporte) | sim | implementado |
| Developer app | API v2 oficial | nenhum (preview 30 s) | n/a | implementado, só preview |
| Official SDK | SDK TIDAL Android/iOS | Widevine/FairPlay | não | não aplicável ao desktop |

O modo legado é opt-in, experimental e viola os Termos de Serviço do TIDAL
(ADR 0002). O caminho oficial de full playback no desktop depende de access
tier que apps third-party não têm hoje.

## 7. Métricas de sucesso

- Login conclui em < 60 s.
- Faixa 44.1 kHz/16-bit sai em 44.1/16 no dispositivo exclusivo.
- Fila toca várias faixas sem reabrir o dispositivo quando o formato é igual.
- Nenhum segredo em log ou repositório.
- Crash-free sessions ≥ 99% no uso local (medir quando houver app gráfico).

## 8. Riscos

| Risco | Impacto | Mitigação |
| --- | --- | --- |
| v1 quebrar sem aviso | alto | modo legado isolado em `talune-api`; protocolo v2 mantido |
| ToS/ban | alto | uso pessoal, sem redistribuição, ADR 0002 |
| WASAPI recusar formato | médio | `is_supported_exclusive_with_quirks`; erro explícito |
| Token do desktop expirar (~4 h) | médio | `sync-token` relê o IndexedDB |
| Client secret vazar | alto | `.env` local, rotação, nunca no app |

## 9. Glossário

- **Bit-perfect**: bits do arquivo chegam ao DAC sem resample, mixagem ou DSP.
- **BTS**: manifest de playback do TIDAL (JSON em base64).
- **WASAPI exclusive**: modo de saída direta do Windows, sem mixagem.
- **OLD_AES**: criptografia de transporte legada do TIDAL, com chave derivada
  do `keyId`.
- **Access tier**: nível de acesso do app no TIDAL (`THIRD_PARTY`,
  `INTERNAL`, `PARTNER`).
- **Legacy v1**: API não documentada usada por clientes antigos.
