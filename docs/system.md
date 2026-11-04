# Talune — o sistema

Status: núcleo portátil e áudio nativo; cliente Svelte 5 + Tauri 2 não
iniciado. Última atualização: 2026-11-04.

Este documento descreve o que o Talune tem e o que ele faz hoje.

## 1. O que é

Cliente TIDAL desktop-first, proprietário, escrito em Rust. Objetivo: substituir
o app oficial no uso diário, com biblioteca, busca, fila, letras, rádio, mixes e
áudio bit-perfect opt-in.

- Fonte única: TIDAL.
- Sem multi-provedor.
- Sem bypass de Widevine, PlayReady ou FairPlay.
- Sem Atmos no caminho legado.
- Windows, macOS, iOS, Android e TV.
- Um cliente Tauri nos cinco alvos: named pipe no Windows e core no processo,
  atrás do plugin nativo, no mobile.

## 2. Estado atual

| Área | Estado |
| --- | --- |
| Autenticação OAuth PKCE | feito |
| Sessão do desktop oficial (legado) | feito, experimental |
| Catálogo v1/v2 | feito |
| BTS + DASH em claro | feito; DRM/OLD_AES recusam |
| DASH/AAC | feito; streaming por segmento e buffered; AAC-LC/HE-AAC |
| FLAC + AAC + decode | feito, Symphonia/rusty_aac, incremental no streaming |
| WASAPI shared | feito |
| WASAPI exclusive | feito, opt-in |
| Bit-perfect com valid bits | feito |
| Gapless mesmo formato | feito |
| Prefetch de download e decode | feito |
| Biblioteca SQLite | feito |
| Busca multi-entidade | feito |
| Shuffle com seed | feito |
| Rádio, mixes, autoplay | feito |
| Letras sincronizadas | feito |
| Daemon `taluned-win` | Windows; root do cliente, planejado |
| UI | não existe |
| Cliente Tauri | não existe |
| macOS/CoreAudio | validado em 2026-10-29/30; exclusive pendente |
| Linux/ALSA/PipeWire | não existe |
| Capa animada | pesquisa; não implementada |

## 3. Componentes

```
crates/talune-api       OAuth, tokens, v1/v2, BTS, DRM refusal, sessão desktop
crates/talune-playback  download, decode, DASH, fila e cache
crates/talune-player    player compartilhado: fila, preload, gapless, recuperação
crates/talune-library   SQLite: favoritos, downloads, labels, histórico, fila
crates/talune-engine-pipe  transporte do engine: pipe, framing, sessão, supervisor
crates/talune-cli       binário talune e cliente do daemon
talune-audio/windows    sidecar WASAPI, servidor do named pipe e DPAPI
talune-audio/apple      CoreAudio
talune-client           shell Tauri, UI Svelte e composition root (planejado)
```

O motor não depende de UI. No Windows o cliente fala com o root por named pipe;
o root injeta o dispatch do core e o sidecar de `talune-audio`. No mobile o core
roda no processo do cliente, atrás do plugin nativo (Media3 e
`AVAudioSession`).

## 4. Fluxo de autenticação

1. OAuth PKCE público com browser do sistema, loopback/paste e `state`
   validado.
2. `Auth::new(config, store)` recebe o `SecretStore` da plataforma. Access
   token só em memória; refresh + metadados no cofre. `tokens.json` legado é
   migrado e removido.
3. Para playback completo no legado, `sync-token` lê a sessão do desktop
   oficial no IndexedDB.
4. O token legado é INTERNAL/PARTNER, expira em ~4 h e não tem refresh.
5. O core renova por `TokenSource`/refresh single-flight; o root do Windows
   ainda carrega o token uma vez (pendente).

## 5. Fluxo de catálogo

- v1: busca, track, album, playbackinfo, rádio, mixes, letras, favoritos.
- v2: search, track, user, trackManifests.
- Busca multi-entidade com normalização, classe lexical, topResult,
  autocomplete e correção por edição.
- Shuffle determinístico por seed e pivot, com escopos de faixa, álbum,
  artista, playlist e biblioteca.
- Rádio da faixa, mixes e autoplay usam o engine de fila.

## 6. Fluxo de áudio

```
playbackinfo
  -> BTS (FLAC) ou DASH (FLAC/AAC) em claro
  -> download
  -> decode Symphonia
  -> PCM inteiro intercalado
  -> WASAPI shared ou exclusive
```

### 6.1 Formatos

- BTS: FLAC 16/44.1 e 24/96 no caminho legado.
- DASH: AAC em fMP4 para LOW/HIGH.
- Decode: S16 ou S32, com store bits e valid bits separados.
- 24-bit usa store 32 e valid 24 (`24/32`).
- Float e S8 ainda não são suportados.

### 6.2 Saída

- Shared é o padrão; o Windows pode resamplear. O CLI marca
  `SHARED (NÃO BIT-PERFECT)`.
- Exclusive é opt-in (`--exclusive` ou `exclusive: true`).
- O exclusivo tenta event-driven e, se o DAC recusar, polling.
- Tenta múltiplos períodos de buffer; se não abrir, cai para shared com aviso.
- Bit-perfect = exclusivo + sample rate + canais + store bits + valid bits +
  subformato inteiro iguais aos da faixa.
- Se o dispositivo escolhido não existe, usa o padrão e avisa.
- Pausa em exclusivo libera o DAC; resume reabre e continua do frame ouvido.
- Drain espera o padding do dispositivo, com timeout; não usa sleep fixo.
- Troca de dispositivo e de modo exclusivo ao vivo, preservando posição.

### 6.3 Fila

- Fila em memória no engine.
- Prefetch de download e decode da próxima faixa.
- Gapless quando o formato é idêntico.
- Formato diferente reabre a saída.
- Repeat off/all/one, shuffle com seed, jump, append e autoplay.
- Histórico da sessão e fila persistida para `resume`.

## 7. Biblioteca e armazenamento

- SQLite por usuário.
- Favoritos TIDAL espelhados.
- Downloads com caminho, qualidade e data.
- Labels via `providers` do v2.
- Histórico com limite de 5.000.
- Fila persistida (`queue_state`).
- Cache de faixa em `%LOCALAPPDATA%\Talune\<id>-<qualidade>.<flac|m4a>`.
- Cache LRU por mtime, escrita atômica, orçamento padrão de 8 GiB
  (`TALUNE_AUDIO_CACHE_BYTES`) e invalidação em falha de decode.
- Comandos `talune cache stats|path|prune|clear`.

## 8. Daemon `taluned-win`

O binário é o composition root do `talune-client` (planejado). O servidor do
named pipe, o sidecar WASAPI e o DPAPI vivem em `talune-audio/windows`.
Transporte Windows: named pipe `\\.\pipe\talune`.

- JSON Lines, uma mensagem por linha.
- Limite de 8 MiB por frame.
- Servidor fala hello primeiro; cliente responde hello.
- Eventos automáticos depois do handshake.

Métodos já servidos pelo engine de referência; o dispatch do core passa a ser o
dono do mapeamento:

`status`, `search`, `suggest`, `lyrics`, `library.stats`, `play`, `pause`,
`resume`, `stop`, `seek`, `next`, `devices.list`, `device.select`,
`exclusive.set`, `cache.stats`, `cache.prune`, `cache.clear`, `ping`.

Eventos:

`playback.state`, `track.started`, `track.ended`, `position`, `queue.changed`,
`error`.

Ainda faltam: `track`, `radio`, `mix`, `library.sync`, `library.tracks/albums/
artists`, `queue.get/set`, `subscribe` explícito e transporte Unix.

## 9. CLI

O CLI é o cliente de referência e ferramenta de teste.

Exemplos:

```powershell
talune status
talune sync-token
talune search "bob dylan" --limit 3
talune devices
talune play 11343638 --quality HIGH --device "<id-ou-nome>" --exclusive
talune daemon status
```

O CLI envia comandos de playback para `taluned-win`; o root precisa estar
rodando. O player interativo agora pertence ao root do Windows, não ao core.

## 10. Validação atual

Medido no Windows, Realtek, no código hoje arquivado; o áudio migrou para
`talune-audio`.

| Teste | Resultado |
| --- | --- |
| Shared 16/44.1 | `SHARED (NÃO BIT-PERFECT)` |
| Exclusive 16/44.1 | `BIT-PERFECT` |
| Exclusive 24/96 | `24/32 BIT-PERFECT` |
| Pausa exclusiva | libera o DAC; segundo player abre em exclusivo |
| Troca device/exclusivo | ao vivo, preservando posição |
| Gapless mesmo formato | sem gap; próximo `next` abaixo de 1 s |
| Daemon hello/status/ping | ok |
| Daemon play/pause/resume/stop | ok |
| Daemon device.select/exclusive.set | ok |

Testes automatizados: 403 no workspace no Windows. Ainda não há teste de
contrato do daemon nem teste auditivo automatizado.

## 11. Limites conhecidos

- Sem UI.
- macOS validado em 2026-10-29/30; exclusive/DAC pendente.
- Linux não existe.
- Trim de AAC ainda não cobre o streaming DASH contínuo.
- Token legado expira e viola ToS; não distribuir.
- v2 oficial entrega preview de 30 s sem access tier.
- DASH baixa todos os segmentos; não há streaming por range.
- Decode é full-file em RAM.
- Sem volume de hardware.
- Sem release device automático além da pausa.
- Sem capa animada na UI.
- Sem letras palavra/sílaba.
- Sem realtime bus, alertas, media keys, tray ou single instance.
- Cache de áudio plaintext (LRU por tamanho, sem idade).
- `taluned-win` sem testes de contrato e sem refresh de token em runtime.

## 12. Critérios para o MVP

- Cliente Tauri funcional no Windows sobre o root, depois macOS, Android, iOS e
  Android TV.
- Biblioteca, busca, álbum, playlist, fila, player e letras na UI.
- Playback shared e exclusive com bit-perfect honesto.
- Troca de dispositivo sem reiniciar.
- Pausa liberando o DAC.
- Root estável com testes de contrato.
- Nenhum token na UI.
- Erros de dispositivo/formatos visíveis na UI.

## 13. Segurança e limites

- Nenhum token, JWT, URL assinada ou client secret no Git.
- UI nunca recebe access token.
- Áudio nunca atravessa o IPC.
- Nenhum código GPL no binário.
- O caminho legado é experimental e sujeito a ToS/ban.
- Não há bypass de DRM.
