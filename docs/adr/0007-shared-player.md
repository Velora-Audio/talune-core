# ADR 0007 — Player compartilhado no core

Status: aceito em 2026-10-28.

## Contexto

O controller de reprodução vivia em cada engine de plataforma. No Windows, o
player usava runtime Tokio current-thread: o prefetch só avançava dentro de
`block_on`, e a busca de rede bloqueava a thread de áudio. Não havia gapless
real. Cada plataforma repetiria a mesma fila, o mesmo preload e a mesma
recuperação de device, com testes próprios.

## Decisão

1. O crate `talune-player` no core concentra fila, repeat, shuffle da cauda,
   autoplay por rádio, preload, gapless, pausa, seek, `max_seconds` e
   recuperação de device.
2. `talune-player` não depende de decoder, WASAPI ou CoreAudio. Depende de
   `talune-protocol` (path), `anyhow`, `rand` e `tokio`.
3. `Decoded` sai de `talune-playback` e passa a ser de `talune-player`;
   `talune-playback` reexporta.
4. Cada plataforma implementa `Output` (formato, modo, escrita, flush,
   frames tocados, pausa, retomada, drenagem) e `OutputFactory` (abertura e
   lista de devices).
5. `Output::write` aceita o que cabe e devolve os frames aceitos; pode devolver
   0 (back-pressure). `flush` envia o áudio retido quando não há mais áudio
   chegando.
6. `OutputError` tem as variantes `Disconnected`, `Busy`, `NotFound`,
   `FormatUnsupported` e `Other`. Cada uma mapeia para um código do protocolo.
7. `Resolver` é o trait assíncrono de carga (`load`) e de rádio (`radio`,
   opcional). A implementação TIDAL é `talune_playback::resolver::TidalResolver`.
8. Cargas rodam em um runtime Tokio multi-thread recebido por `Player::new`. A
   thread do player nunca espera rede. Resultados voltam por canal com número
   de geração; resultado de geração antiga é descartado.
9. O preload da faixa seguinte começa quando a faixa atual começa. É cancelado
   (task abortada) em mudança de fila, repeat ou shuffle, e em play ou jump.
10. Gapless: faixa seguinte de mesmo formato é escrita na mesma saída, sem
    drain e sem padding de zeros. A fronteira é detectada por `played_frames()`
    (áudio ouvido). `track.ended` e `track.started` saem quando a fronteira é
    ouvida. Formato diferente espera o áudio ser ouvido e reabre a saída.
11. Queda de device (`Disconnected`): emite `device.lost` e tenta reabrir até
    5 vezes com 500 ms de espera, a partir da posição ouvida. Duas primeiras
    tentativas no mesmo device; as demais no padrão. Sucesso emite
    `device.recovered`. Falha pausa na posição e emite `error` com
    `device_disconnected`.
12. Modo exclusivo recusado (`Busy` ou `FormatUnsupported`) abre saída
    compartilhada e emite `output.fallback`. O mesmo vale quando a saída da
    plataforma informa fallback próprio.
13. Eventos e status usam os payloads de `talune_protocol::payloads`.
14. A pausa em saída compartilhada pausa a saída. Em exclusivo, fecha a saída
    (libera o device) e reabre na mesma posição ao retomar.

## Consequências

Positivas:

- Uma implementação de fila, preload e gapless, testada com saída e resolver
  falsos: 8 testes de integração e 3 unitários. O core inteiro tem 39 testes.
- Plataforma escreve só a saída de áudio: WASAPI e CoreAudio implementam
  `Output` e `OutputFactory`.
- Rede e decode ficam fora da thread de áudio.
- Eventos e status saem do contrato `talune-protocol`, sem tipo paralelo.

Negativas:

- O core ganha dependência de `talune-protocol` por path. O CI faz checkout do
  repositório do protocolo e precisa do segredo `TALUNE_REPOS_TOKEN` com leitura
  nele.
- Engines precisam implementar as traits antes de usar o player compartilhado.
- Mudança no trait de saída afeta as duas plataformas de áudio.

## Alternativas descartadas

- Player em cada engine: duplica fila, preload e gapless, e mantém o bloqueio
  de rede no Windows.
