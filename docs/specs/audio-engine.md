# Audio engine spec

Última atualização: 2026-11-04. Código: `crates/talune-playback/src/lib.rs`,
`crates/talune-player` e áudio nativo em `talune-audio/windows/sidecar` e
`talune-audio/apple/apple-audio`.

## 1. Objetivo

Saída de áudio honesta: formato da faixa chega ao dispositivo sem resample,
DSP ou mixagem, com dispositivo selecionável e indicação verificável de
bit-perfect.

## 2. Abstração

O motor é síncrono e tem três peças:

| Peça | Responsabilidade | Estado |
| --- | --- | --- |
| `prepare` | playbackinfo + download + decifrar + cache FLAC | Windows/macOS/Linux |
| `decode` | Symphonia 0.6.1 → PCM LE empacotado (S16/S32), ver [decoding](decoding.md) | todas as plataformas |
| `StreamSource` | DASH FLAC por segmento: fetch em série + decode em thread + ring PCM 3 s | core; `Streaming` é o padrão no engine de referência desde 2026-11-01 |
| `Output` (Windows) | WASAPI shared/exclusive + fallback | `talune-audio/windows/sidecar` |
| `Output` (macOS) | CoreAudio com hog mode | `talune-audio/apple/apple-audio`, shared validado |
| `talune-player` | fila, preload, gapless, recuperação sobre traits de saída | core, sem device |

O core não exporta `play_queue` nem `list_devices`; esses símbolos pertencem ao
root do cliente e ao áudio nativo.

## 3. Pipeline atual

Modo `Buffered` (ainda o default do `TidalResolver`):

```
playbackinfo → BTS/DASH → download completo → cache FLAC/M4A
  → decode Symphonia (full, em memória) → PCM LE
  → Output WASAPI/CoreAudio
```

Modo `Streaming` (padrão no engine de referência):

```
playbackinfo → manifest DASH FLAC
  → GET init + segmento 0 → probe → primeiro som
  → fetch em série + decode em thread → ring PCM 3 s → player puxa PCM
  → write-through do init + segmentos em .part
```

Falha de abertura no `Streaming` (manifesto BTS/não-DASH, transporte ou
decode) cai para o pipeline `Buffered` na mesma qualidade e notifica
`StreamFallback`. DRM, criptografia, credencial, tier, rate limit e
cancelamento não fazem fallback.

Modelo de escrita: por faixa inteira, com chunks por `get_available_space_in_frames`,
sincronizado por evento de buffer (`wait_for_event`, timeout 1000 ms).

## 4. Windows — WASAPI exclusive

Implementado em `Output::open`:

1. `initialize_mta` (COM MTA).
2. Enumera via `DeviceEnumerator`; dispositivo default render ou por nome.
3. `WaveFormat` com bits/channels/sample rate do decode (`SampleType::Int`).
4. `is_supported_exclusive_with_quirks` negocia o formato; erro se recusado.
5. Período: `3 * min_period / 2`, alinhado (`calculate_aligned_period_near`,
   alinhamento 128).
6. `StreamMode::EventsExclusive`; handles de evento para cada passagem de buffer.
7. `start_stream` lazy: o stream inicia no primeiro write.

Ciclo por chunk: espera evento → lê espaço disponível → `write_to_device`.

Fim de faixa/troca de formato: `drain` = sleep 400 ms + `stop_stream`.

## 5. Seleção de dispositivo

- `talune devices` lista friendly names com índice.
- `--device <nome>` casa por friendly name exato
  (`get_device_with_name`); nome errado → erro `dispositivo não encontrado`.
- Sem `--device`: dispositivo default de render do Windows.

## 6. Fila e gapless

Comportamento atual:

- Faixa `i+1` é aberta em background pelo `talune-player` nos últimos 30 s
  (`maybe_preload`); no modo `Buffered` baixa e decodifica, no modo
  `Streaming` abre `init` + primeiro segmento.
- Formato igual → mesmo `Output`, escrita contínua, sem reabrir dispositivo.
- Formato diferente → drain por padding + reabertura no novo formato.

Pendências de gapless (não implementado):

- Streaming BTS por HTTP range (cancelado: tudo medido é DASH; ver Task 21).
- Crossfade opcional (fora do MVP).

## 7. Bit-perfect

Definição: o PCM decodificado é escrito sem conversão e o dispositivo
exclusive aceitou exatamente `sample_rate`, `channels`, store bits, valid bits
e subformato inteiro da faixa.

Indicador atual: linha `device: ... · BIT-PERFECT` ou `FORMAT CONVERTED`,
impressa quando o `Output` abre.

O `Output` guarda o formato **negociado** por
`is_supported_exclusive_with_quirks` (sample rate, canais e bits). O indicador
compara esse formato com o formato decodificado da faixa.

Verificação manual: placa de som do Windows (formato exclusivo), DAC display
ou captura com loopback virtual.

## 8. Cache

- Caminho: `dirs::cache_dir()/Talune/<id>-<qualidade>.<flac|m4a>` =
  `%LOCALAPPDATA%\Talune\...` no Windows.
- Conteúdo: FLAC decifrado ou M4A DASH (plaintext).
- Escrita atômica: arquivo `.part` e rename; cache corrompido é removido quando
  o decode falha.
- LRU por mtime: hit de cache atualiza o mtime; write, prune e clear usam a
  mesma lista.
- Orçamento padrão: **8 GiB**, configurável em `TALUNE_AUDIO_CACHE_BYTES`
  (`4G`, `8G`, `512M` etc.).
- `cache.stats`, `cache.prune` e `cache.clear` no CLI e no `taluned-win`.
- Não há expiração por idade; a política é tamanho + recência.
- Risco conhecido: plaintext em disco; o cache é local e não é sincronizado.

## 9. macOS - CoreAudio (validado 2026-10-29/30)

- Backend em `talune-audio/apple/apple-audio/src/coreaudio.rs` com
  `coreaudio-rs` 0.14.
- Hog mode via `toggle_hog_mode`; sample rate físico via
  `set_device_sample_rate` e `set_device_physical_stream_format`.
- Callback interleaved i16/i32 com fila compartilhada e `Condvar`.
- A porta de áudio de `talune-audio` (`interface/`) define `Output`,
  `OutputFactory`, `DeviceInfo` e `PcmFormat`; o root do cliente faz a ponte com
  `talune-player`.
- Validado ponta a ponta em 2026-10-29: sessão do desktop, BTS FLAC em claro,
  decode e saída CoreAudio (shared, 44.1 kHz/16).
- Streaming DASH validado em 2026-10-30 com `StreamMode::Streaming`: 16/44,
  96/24 e 192/24, primeiro som em 0,2–1,2 s, seek de 30 s, fallback
  exclusive → shared.
- Pendente: exclusive/DAC/bit-perfect no macOS.
- Critério de aceite: mesma linha `BIT-PERFECT` e faixa 44.1/16 saindo em
  44.1/16 com hog mode.

## 10. Tratamento de erros

| Erro | Origem | Ação atual |
| --- | --- | --- |
| `formato exclusivo` | WASAPI recusa o formato | tenta polling e, se falhar, cai para shared com aviso |
| `dispositivo não encontrado` | ID/nome inválido | usa o default com aviso |
| `faixa FLAC não encontrada` | decode sem stream | propagar |
| `write/start/initialize` falhas | COM/WASAPI | propagar com contexto |
| Evento timeout 1000 ms | dispositivo travado | erro explícito, sem truncar em silêncio |

## 11. Desempenho

- Decode é full-file e CPU-bound; build **release obrigatório** para uso real
  (build debug não acompanha o buffer do dispositivo).
- Cada faixa fica inteira em RAM (PCM ~10 MB/min estéreo 16-bit); aceitável
  para faixas, inviável para playlists longas sem streaming.

## 12. Controller (Windows)

O controller do root do Windows (referência no engine arquivado) roda o áudio
numa thread própria e expõe comandos:

| Comando | Comportamento |
| --- | --- |
| `play` | enfileira faixas e inicia |
| `pause` | para o stream; em exclusivo libera o DAC e reabre no resume |
| `resume` | reinicia o stream ou reabre a saída exclusiva |
| `seek` | reposiciona e reabre a saída |
| `next` | avança para a próxima faixa |
| `stop` | para, drena por padding e grava a faixa atual |
| `set_device` | troca ID/nome ao vivo, preservando posição |
| `set_exclusive` | troca shared/exclusive ao vivo, preservando posição |
| `set_volume` | volume de software em shared; exclusivo ou volume forçado trava em 100% |

`Snapshot` publica status, faixa, índice, posição, duração, formato,
dispositivo, bit-perfect, volume, erro e faixas concluídas. Posição desconta o
padding do buffer WASAPI.

Limitações atuais:

- Windows apenas.
- Volume de hardware não existe; em exclusivo o volume é 100%.
- `seek` reabre a saída.
- Troca de faixa usa cache e prefetch de download; o decode ainda é síncrono.
- `next` não preserva pausa.

## 13. Modos de saída

- **Shared é o padrão.** O Windows mistura e pode resamplear. O CLI imprime
  `SHARED (NÃO BIT-PERFECT)`.
- **Exclusive é opt-in** (`--exclusive` no CLI; `exclusive: true` em
  `PlayOptions`). Só abre quando o dispositivo aceita o formato exato.
- Seleção por ID estável ou friendly name; sem seleção usa o default, e um
  seletor inválido cai no default com aviso.
- Abertura tenta até 6 vezes, com 80 ms entre tentativas.
- Exclusivo tenta event-driven e polling, com mais de um período de buffer.
- Se o exclusivo falhar, cai para shared e informa, em vez de quebrar.
- Bit-perfect = exclusivo + sample rate + canais + store bits + valid bits +
  subformato inteiro iguais aos da faixa.
- 24-bit usa store 32 e valid 24 (`24/32 bit`). 16-bit usa `16/16`.
- Pausa em exclusivo libera o DAC; o resume reabre e continua do frame ouvido.
- Troca de dispositivo e de modo exclusivo é ao vivo.
- Volume de software só existe em shared. Em exclusivo o volume é forçado a
  100%; com "forçar volume" ligado a saída também fica em 100% no shared e o
  controle passa ao volume do sistema/dispositivo. Volume de hardware é
  responsabilidade do DAC/sistema.

Medido: Realtek 16/44.1 fecha bit-perfect em exclusivo; 24/96 fecha em 24/32
quando o formato é anunciado com valid bits corretos; shared sempre marca
não-bit-perfect.

## 14. Critérios de aceite

- `talune play <id> --quality LOSSLESS` toca em 44.1/16 com `BIT-PERFECT`
  quando o dispositivo suporta.
- `talune queue <id1> <id2>` não reabre o dispositivo entre faixas do mesmo
  formato.
- `talune devices` lista o DAC conectado; `--device "nome"` seleciona.
- Remover o DAC no meio da reprodução gera erro, não crash.
- Indicador reflete o formato negociado (após a correção da seção 7).
- Release build: fila de álbum contínuo toca sem gap audível entre faixas do
  mesmo formato.
