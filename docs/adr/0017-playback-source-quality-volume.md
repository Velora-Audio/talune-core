# ADR 0017 — Origem da fila, tier de qualidade e volume forçado moram no player compartilhado

Data: 2026-11-02.

## Contexto

O cliente Windows desenhava a linha de origem da fila ("tocando de: Álbum X /
Busca / Músicas") com estado local (`app/src/origin.rs`), derivava o tier de
qualidade do formato negociado (`app/src/quality.rs`) e não tinha toggle de
volume forçado. O port Apple já espelha a barra e o badge em Swift, o que
duplicaria as três regras por cliente. A regra do projeto: comportamento
compartilhado por dois ou mais clientes mora no core, nunca no app.

O contrato v1.10 não transportava origem, tier nem estado do toggle de volume.

## Decisão

1. A origem da fila é dado do contrato (v1.11): `QueueSource { kind, title,
   item_type?, item_id? }` enviado pelo cliente no `queue.set`/`play` que cria
   a fila, guardado pelo player compartilhado e devolvido em `queue.get`,
   `queue.shuffle`, `queue.unshuffle`, `playback.state` e `status`. O cliente
   só desenha: mapeia `kind` para ícone e `item_*` para rota.
2. O tier (`lossy`, `lossless`, `hi_res`) e o rótulo (`16-BIT 44.1KHZ`) são
   derivados no player (`talune-player/src/quality.rs`) a partir do formato
   negociado do segmento atual e da qualidade pedida, e publicados no
   snapshot `status` e no `track.started`. Uma implementação, quatro
   clientes.
3. O volume forçado é política do player: com `force: true` a saída fica
   travada em volume efetivo 1.0 em qualquer modo, o volume do TALUNE fica
   indisponível e o controle passa ao volume do sistema/dispositivo. Com
   `force: false` o player aplica o volume de software normalmente. Modo
   exclusivo sem `force` continua em 1.0 por bit-perfect: o travamento
   preserva a saída a pleno sinal, não abre mão dela. `volume.set` ganha
   `force` e o snapshot devolve `volume_forced`, que é o estado do toggle.
   Revisão de 2026-11-02: a primeira redação invertia a semântica ao dizer
   que `force: true` destravava o volume de software em exclusivo; a
   semântica do produto foi confirmada pelo usuário e corrigida antes de
   qualquer release.

## Alternativas rejeitadas

- Campo de origem só no Windows com protocolo por trás: quebra a paridade;
   cada cliente reinventaria a inferência.
- Tier derivado em cada UI: a regra de bits efetivos e taxa já estava
   duplicada entre o app Rust e o port Swift.
- Codec servido como input do tier: o código de qualidade pós-ladder não
   chega ao player hoje; fica registrado como decisão em aberto na spec em
   vez de alargar o `Resolver`/`Source` nesta fatia.

## Consequências

- O app Windows passa a ler origem e tier do contrato e mantém a inferência
  local apenas como fallback para engine v1.10.
- O sorteio por escopo (`queue.shuffle` escolhendo um álbum/artista/playlist)
  fica mais natural: o engine resolve o item sorteado e já devolve a origem
  correta. Migração registrada como próximo passo.
- Engines antigos (v1.10) ignoram os campos novos; clientes novos degradam
  para inferência local. Sem quebra de compatibilidade.
