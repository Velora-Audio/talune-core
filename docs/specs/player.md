# Player controller

Implementado em `talune-windows/engine/src/player.rs` (Windows).

## 1. Modelo

```
CLI/daemon ── Player (handle) ── canal de comandos ── thread de áudio
                    │
                    └── Snapshot (Arc<Mutex>)
```

- `Player` não bloqueia a UI.
- Comandos são enviados por `mpsc`.
- A thread de áudio usa um runtime Tokio current-thread para `prepare`.
- `Snapshot` é publicado a cada chunk e a cada comando.

## 2. Comandos

| Comando | Efeito |
| --- | --- |
| `Play { tracks, quality, device, autoplay, exclusive }` | para a fila atual, decodifica e toca |
| `Pause` | para o stream; em exclusivo libera o DAC |
| `Resume` | `start_stream` ou reabre o exclusivo |
| `Seek(segundos)` | reposiciona e reabre a saída |
| `Next` | avança para a próxima faixa |
| `Jump(i)` | salta para o índice |
| `Append(ids)` | adiciona faixas ao fim |
| `SetRepeat(Off/All/One)` | repete fila ou faixa |
| `SetShuffle(seed)` | embaralha a cauda com seed |
| `SetVolume(0..1)` | volume de software; só em shared |
| `SetDevice(Option<String>)` | troca ID/nome ao vivo |
| `SetExclusive(bool)` | troca shared/exclusive ao vivo |
| `Stop` | para, drena e registra a faixa atual |
| `Shutdown` | encerra a thread |

## 3. Snapshot

Campos: `status` (`Stopped`, `Playing`, `Paused`), `track_id`, `index`,
`position_ms`, `duration_ms`, `sample_rate`, `channels`, `bits`, `device`,
`bit_perfect`, `autoplay`, `repeat`, `volume`, `error`, `finished`.

- `position_ms` = frames escritos − padding do buffer WASAPI.
- `finished` acumula `PlayedTrack { track_id, seconds, completed }`.
- O CLI consome `take_finished` ao sair e grava `play_history`.

## 3.1 Eventos

`Player::subscribe()` devolve um `broadcast::Receiver<Event>`:

| Evento | Quando |
| --- | --- |
| `StateChanged` | play/pause/stop |
| `TrackStarted` | faixa aberta, com formato e bit-perfect |
| `TrackEnded` | fim ou troca, com segundos e conclusão |
| `Position` | a cada ~1 s |
| `QueueChanged` | append, jump, shuffle |
| `Error` | falha |

## 4. Ritmo

- O loop espera evento do WASAPI (50 ms) antes de checar espaço.
- Escreve no máximo um buffer por iteração.
- Sem essa espera, o player escreve muito à frente e a posição dispara.

## 5. Limitações

- Windows apenas.
- Shared é o padrão; `--exclusive` é opt-in.
- Volume de software só em shared; exclusivo força 100%.
- `seek` reabre a saída.
- `Next` durante pausa volta para `Playing`.
- `Stop` durante pausa pode não registrar a faixa se `frame == 0`.
- Gapless só quando o formato não muda; formato diferente reabre a saída.
- Volume de hardware e release device explícito ainda não existem.

## 6. Cache e prefetch

- `prepare` reusa `%LOCALAPPDATA%\Talune\<track>-<quality>.<flac|m4a>` quando o
  arquivo existe e não está vazio.
- O controller prefetcha `prepare + decode` da próxima faixa em background.
- Se o formato é igual, o buffer final da faixa atual é preenchido com o início
  da próxima: gapless sem reabrir a saída.
- Se o formato muda, a saída é reaberta.
- Medido: segunda reprodução caiu de 4,5 s para 2,3 s; `next` caiu para menos
  de 1 s com decode prefetchado.

## 6. Teste manual

```powershell
.\target\release\talune.exe player 11343638 --quality HIGH --device "Alto-falantes (Realtek(R) Audio)"
# p → Paused, r → Playing, s 60 → ~60s, n → próxima, q → sai
```

Aceite: pausa mantém posição; resume continua; seek salta; bit-perfect
permanece verdadeiro no mesmo formato.

## 7. Próximo

1. Volume de hardware e release device explícito.
2. Streaming por range e decode incremental.
3. Testes de contrato do `taluned-win`.
