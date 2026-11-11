# Player compartilhado

Implementado em `crates/talune-player`. Cada plataforma implementa só a saída
de áudio (ver [ADR 0007](../adr/0007-shared-player.md)).

## 1. Modelo

```
cliente/root ── Player (handle) ── canal de comandos ── thread do player
                    │                                   │
                    │                                   ├── Output (plataforma)
                    │                                   └── Resolver ── runtime Tokio
                    └── snapshot, fila e finished (Mutex)
```

- `Player::new(factory, resolver, handle)` recebe o `OutputFactory`, o
  `Resolver` e o `Handle` de um runtime Tokio multi-thread.
- Comandos chegam por canal. A thread do player não espera rede.
- Cargas rodam no runtime. O resultado volta por canal com número de geração.
- Eventos saem por `subscribe()` (`broadcast`) e usam os payloads de
  `talune_protocol::payloads`.

## 2. Traits de saída

`Output` (uma saída aberta):

- `format`, `mode`, `bit_perfect`, `device_id`, `device_name`, `fallback`;
- `write(pcm)`: aceita o que cabe e devolve os frames aceitos; pode devolver 0;
- `flush()`: envia o áudio retido quando não há mais áudio chegando;
- `played_frames()`: frames ouvidos; base da detecção de fronteira;
- `pause`, `resume`, `drain`.

`OutputFactory`:

- `open(format, device, mode)` abre a saída. Erro genérico tenta de novo
  até 3 vezes com 80 ms de espera;
- `devices()` lista os devices.

`OutputError` e código do protocolo:

| Variante | Código |
| --- | --- |
| `Disconnected` | `device_disconnected` |
| `Busy` | `device_busy` |
| `NotFound` | `device_not_found` |
| `FormatUnsupported` | `format_unsupported` |
| `Other` | `playback_failed` |

`Resolver`:

- `load(track_id, quality)` devolve `Decoded` (assíncrono, caminho buffered);
- `open(track_id, quality)` devolve `Box<dyn Source>`; o default embrulha
  `load` em `DecodedSource` e `TidalResolver` pode devolver `StreamSource`
  (DASH segmentado);
- `open_buffered(track_id, quality)` devolve a source pelo caminho completo;
  o default chama `open`, e o `TidalResolver` força `Buffered`. O player usa
  esse método uma vez quando a source falha no meio da faixa;
- `radio(seed)` devolve ids de faixas para autoplay (opcional; padrão vazio).

`Source` é pull-based: `format`, `total_frames`, `pull(out, max_frames)`,
`seek(frame)` e `buffered_frames`. `Pull` devolve `Frames(n)`, `Pending`,
`End` ou `Failed(SourceError)`.

Implementação TIDAL: `talune_playback::resolver::TidalResolver`, com
`prepare`, `decode_cached`, `track_radio` (limite 20), `with_mode`
(`Buffered`/`Streaming`), `with_ceiling` e `with_fallback_sink`. O sink recebe
`StreamFallback` (`unsupported|transport|decode`) quando a abertura do
`Streaming` cai para `Buffered`. O flag legado continua no resolver.

## 3. Comandos

| Método | Efeito |
| --- | --- |
| `play(PlayRequest)` | troca a fila e toca; `tracks`, `quality`, `device`, `autoplay`, `exclusive`, `start_seconds`, `max_seconds` |
| `pause`, `resume`, `stop` | transporte |
| `seek(segundos)` | reposiciona |
| `next`, `jump(índice)` | avança ou salta; cancela o preload |
| `append(ids)`, `set_queue(ids, índice)` | altera a fila |
| `set_repeat(Off/All/One)` | repete fila ou faixa |
| `set_shuffle(seed)` | embaralha a cauda com seed |
| `set_volume(0..1)` | volume de software; em exclusivo fica em 1.0 |
| `set_device(Option)` | troca device |
| `set_exclusive(bool)` | troca shared/exclusive |
| `snapshot()`, `queue()`, `devices()` | leitura |
| `take_finished()` | devolve e limpa as faixas encerradas |

### 3.1 Volume ao vivo

O ganho (volume e mudo) é aplicado nas amostras no momento em que o player as
escreve na saída. O que já foi escrito mantém o ganho antigo até ser ouvido.

- Em shared, o player só escreve enquanto o áudio escrito e ainda não ouvido
  (`enqueued - played_frames`) for menor que `SHARED_LEAD_MS` (150 ms). Cada
  `pull` pede no máximo o espaço que falta até esse limite. Uma mudança de volume
  é ouvida em no máximo esse avanço mais um ciclo do laço (5 ms).
- Antes, uma saída com anel fundo (CoreAudio guarda 2 s) deixava até 2 s de áudio
  com o ganho velho à frente do ouvido: arrastar o controle não mudava o som
  durante o gesto.
- Em exclusivo o limite não existe: o ganho é 1.0, o buffer cheio é o que
  mantém o bit-perfect e a saída segue enchendo o dispositivo.
- O limite não depende do tamanho do buffer da saída. Em WASAPI shared o buffer
  do dispositivo já é menor que 150 ms e o limite não age.
- A taxa de envio do cliente (`volume.set` coalescido a cada 75 ms durante o
  gesto, mais o valor pendente no soltar) não mudou. Latência do gesto até o
  som: no máximo 75 ms de janela do cliente, 150 ms de avanço e o ciclo do laço.
- Gap: mudo em exclusivo continua escrevendo à frente e só é ouvido quando o
  buffer do dispositivo esvazia.

## 4. Snapshot

`StatusSnapshot` (payload `status`): `status` (`Stopped`, `Playing`,
`Paused`), `track_id`, `index`, `position_ms`, `duration_ms`, formato
(`sample_rate`, `channels`, `bits`, `valid_bits`), `device`, `bit_perfect`,
`autoplay`, `repeat`, `volume`, `error`, `finished` e os opcionais
`device_id`, `mode` e `fallback_reason`.

- `finished` acumula `FinishedTrack { track_id, seconds, completed }`.
- O snapshot publicado acompanha o último evento emitido: cada evento publica o
  snapshot antes de sair.
- `max_seconds` conta áudio ouvido em toda a sessão de reprodução. Pausa não
  conta.

## 5. Eventos

| Evento | Quando |
| --- | --- |
| `playback.state` | play, pause, stop, fim |
| `track.started` | faixa ouvida começa; formato, `bit_perfect`, `device`, `device_id`, `mode` |
| `track.ended` | fronteira ouvida ou fim; `seconds` e `completed` |
| `position` | periódico (1 s) |
| `queue.changed` | fila alterada |
| `output.fallback` | exclusivo recusado; `requested_mode`, `mode`, `code`, `message` |
| `device.lost` | saída desconectada |
| `device.recovered` | saída reaberta; `device_id` e `mode` |
| `error` | falha; `message` e `code` opcional |

## 6. Fila

- Repeat: `Off`, `All`, `One`.
- Shuffle embaralha só a cauda, com seed determinístico.
- Autoplay ligado: ao acabar a fila, pede `radio(seed)` ao resolver, com o
  último id da fila como seed.

## 7. Preload e gapless

- O preload da faixa seguinte começa nos últimos 30 s da faixa atual.
- Mudança de fila, repeat ou shuffle, `play` e `jump` cancelam o preload
  (task abortada) e descartam carga com geração antiga.
- Mesmo formato: a faixa seguinte é escrita na mesma saída, sem drain e sem
  padding de zeros.
- Formato diferente: espera o áudio atual ser ouvido e reabre a saída.
- `track.ended` e `track.started` saem quando a fronteira é ouvida, não quando
  o áudio é escrito.

## 8. Pausa e exclusivo

- Saída compartilhada: `pause` pausa a saída; `resume` retoma.
- Saída exclusiva: `pause` fecha a saída e libera o device; `resume` reabre na
  posição pausada.

## 9. Recuperação de device

1. `Disconnected` emite `device.lost` e fecha a saída.
2. Tenta reabrir a partir da posição ouvida, até 5 vezes, com 500 ms entre
   tentativas.
3. Tentativas 1 e 2 usam o mesmo device; as demais usam o device padrão.
4. Sucesso: `device.recovered` e a reprodução segue da posição.
5. Falha: pausa na posição e emite `error` com `device_disconnected`.

## 10. Exclusivo recusado

- `Busy` ou `FormatUnsupported` na abertura exclusiva: abre shared e emite
  `output.fallback`.
- Saída da plataforma que informa fallback próprio segue o mesmo caminho.
- `fallback_reason` do snapshot guarda a mensagem.

## 11. Limitações

- O core não tem áudio de plataforma. Sem implementação de `Output`, o player
  não toca.
- Volume de software só em shared.
- Volume de hardware e release explícito de device não existem.
- DASH FLAC/AAC usa `StreamSource`; BTS legado continua baixando a faixa
  inteira.
- Falha de source reabre uma vez em `Buffered` a partir da posição ouvida; se
  a reabertura também falhar, a faixa encerra com `playback_failed`.

## 12. Testes

Testes de integração com saída e resolver falsos (`crates/talune-player/tests`):

- resolver lento não trava o player;
- gapless: bytes contíguos na mesma saída;
- formato diferente reabre a saída;
- queda de device recupera a partir da posição ouvida;
- preload obsoleto é cancelado;
- preload só dispara nos últimos 30 s;
- `max_seconds` conta áudio ouvido;
- `Pull::End`, `Pending` e seek da source;
- `Repeat::One` reabre a faixa.
- exclusivo recusado cai para shared;
- evento igual ao fixture do protocolo;
- saída shared com anel de 2 s mantém o avanço em até 150 ms, e o exclusivo
  segue enchendo o buffer;
- mudança e rajada de volume são ouvidas em até 600 ms no anel fundo, e a rajada
  termina no último valor.

Mais 3 testes unitários. O core inteiro passa com 39 testes.

## 13. Próximo

1. Adaptar a porta `Output` de `talune-audio` ao trait `talune-player` no root
   do cliente.
2. Remover o controller antigo do engine arquivado depois da migração.
3. Volume de hardware e release explícito de device.
4. Streaming por range e decode incremental.
