# ADR 0003 — UI desacoplada por IPC

Status: superado por [ADR 0005](0005-multi-repo.md) em 2026-10-27 e, na
parte de UI, pelo ADR 0001 da raiz em 2026-11-03. O IPC de controle permanece
entre o cliente Svelte 5 + Tauri 2 e o root do Windows.

## Contexto

A UI do desktop precisa ser nativa e substituível. WinUI 3 tem suporte oficial
em C#/C++; em Rust existem bindings comunitários, mas o Windows App SDK não é
exposto de forma estável pelo `windows-rs`. No macOS, SwiftUI não tem binding
para Rust; `objc2` cobre AppKit, não SwiftUI.

Amarrar o motor de áudio ao framework de UI obrigaria a reescrever o core a
cada troca de toolkit.

## Decisão

1. O motor vira um processo próprio, `taluned`, sem dependência de UI.
2. A UI fala com `taluned` por JSON-RPC sobre transporte local:
   named pipe `\\.\pipe\talune` no Windows; Unix socket em macOS e Linux.
3. Eventos do motor vão por stream separado, em JSON Lines.
4. `talune-cli` passa a ser cliente de referência do mesmo contrato.
5. Nenhuma UI recebe token ou URL assinada; autenticação e playbackinfo ficam
   no core.
6. Clientes iniciais: `windows-reactor` (WinUI 3 em Rust) no Windows e
   SwiftUI no macOS. Outros clientes nativos continuam possíveis, sem mudar o
   core.

## Contrato inicial

Métodos:

- `status`
- `search`
- `track`
- `play`, `pause`, `resume`, `seek`, `stop`
- `queue.add`, `queue.remove`, `queue.list`
- `devices.list`, `device.select`
- `settings.get`, `settings.set`

Eventos:

- `playback.state`
- `track.changed`
- `format.changed` (bit-perfect ou convertido)
- `queue.changed`
- `device.changed`
- `error`

Regras:

- versão no handshake; campo obrigatório em toda requisição;
- erros com código estável, sem stack trace;
- áudio nunca atravessa o IPC; só controle e metadados.

## Consequências

Positivas:

- UI trocável sem tocar no motor.
- Crash de UI não interrompe o áudio.
- Um contrato serve CLI, testes e futuras UIs.
- Bit-perfect permanece isolado do toolkit.

Negativas:

- Mais um processo para empacotar, assinar e supervisionar.
- Dois clientes nativos para manter.
- Latência de controle (irrelevante para play/pause, mensurável em seek).
- Necessário versionar o protocolo.

## Alternativas descartadas

- UI compartilhada cross-platform: mais rápida de escrever, mas não é nativa.
- WinUI 3 em C#: oficial, porém cria duas linguagens de UI e um processo
  gerenciado a mais.
- Motor como `cdylib` C ABI: acopla ciclo de vida e aumenta risco de ABI.
- UI compartilhada em Avalonia/Uno: não é nativo de fato.

## Risco do cliente Windows

`windows-reactor` 0.100 é novo, com API em pré-1.0. Se a API oscilar, o cliente
Windows pode cair para C#/WinUI 3 sem mudar o contrato IPC.

## Pendências

- Definir schema formal do JSON-RPC.
- Empacotamento MSIX e notarização macOS.
- CI de contrato com cliente fake.
