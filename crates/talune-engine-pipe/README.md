# talune-engine-pipe

Transporte do engine Talune. O crate fala o protocolo do named pipe, mantém a
sessão e supervisiona o processo do sidecar.

## Papel

| Área | Onde |
| --- | --- |
| Framing JSON Lines | `src/wire.rs` |
| Cliente do pipe | `src/pipe.rs` (Windows) |
| Handshake, sessão, snapshot, `seq`, `Resync`, `Subscribe` | `src/session.rs`, `src/client.rs` |
| Supervisão do processo | `src/supervisor.rs` |
| Encerramento best-effort do sidecar | `src/exit.rs` |
| Servidor falso para teste | `src/fake.rs` |

O servidor do pipe **não** vive aqui. `talune-audio` cria o pipe, aplica a DACL e
serve as mensagens. Este crate só fala o protocolo, do lado cliente.

O contrato das mensagens de sessão está em
[`docs/specs/2026-11-04-engine-pipe-session-protocol.md`](../../docs/specs/2026-11-04-engine-pipe-session-protocol.md).

## Fronteira

O crate não depende de `talune-api` nem de `talune-player`. A prova é o
manifesto:

```toml
[dependencies]
serde_json.workspace = true
talune-protocol.workspace = true
thiserror.workspace = true
tokio.workspace = true
```

O único crate do workspace na lista é `talune-protocol`. Catálogo, auth, fila e
decode ficam no chamador.

O crate também não carrega UI, janela, device de áudio nem regra de negócio.
Ele entrega `ClientEvent::Event` e `ClientEvent::Response` crus; a tradução para
o domínio acontece no app.

## Alvos

O crate compila nos cinco alvos. O backend de named pipe é condicional:

| Alvo | Pipe | Cliente de sessão | Supervisor |
| --- | --- | --- | --- |
| Windows 11 | sim | sim | sim |
| macOS 13+ | não | sim, sobre `Connector` | sim, inerte |
| iOS 16.4+ | não | sim, sobre `Connector` | sim, inerte |
| Android | não | sim, sobre `Connector` | sim, inerte |
| Android TV | não | sim, sobre `Connector` | sim, inerte |

Em alvo sem named pipe, o app injeta outro `Connector` (por exemplo, o
`FakeConnector` em teste ou uma ponte FFI). O código de sessão, framing e
supervisão continua portátil.

## Uso

```rust
use talune_engine_pipe::{Client, Connector, PipeConnector, channel};

let (handle, commands) = channel();
let sink = Box::new(|event| {
    let _ = event;
});
tokio::spawn(Client::new(PipeConnector::new()).run(commands, sink));

handle.request("status", serde_json::json!({}));
```

O `ClientEvent::Snapshot` chega depois de `ClientEvent::Online` em modo
`Session`. Em modo `Legacy`, o chamador pede `status` e `queue.get` como no
protocolo v1.12.

## Feature `fake`

`fake` liga o `FakeConnector`, um servidor em memória sobre
`tokio::io::duplex`. Ele responde `Hello`, `session.open`, `session.subscribe`,
`session.resync`, `session.close`, `session.shutdown` e os métodos do
`FakeDaemon` do `talune-protocol`.

```toml
[dev-dependencies]
talune-engine-pipe = { path = "../talune-engine-pipe", features = ["fake"] }
```

## Dívida conhecida: SID duplicado

O cliente precisa descobrir `\\.\pipe\talune-<SID>` sem depender de
`talune-audio`, e `talune-audio` não pode depender do core. A duplicação é
deliberada e mínima, em `src/pipe.rs`:

- `PIPE_PREFIX`;
- `current_user_sid` (abre o token do processo, lê `TokenUser` e converte o SID);
- `pipe_name_for_sid` (sanitiza e monta o nome);
- `user_pipe_name`.

Equivalente ao `talune-windows/ipc/src/lib.rs` na fonte. Se o formato do nome
mudar, os dois lados mudam juntos.

## Testes

```powershell
cargo test -p talune-engine-pipe
cargo clippy -p talune-engine-pipe --all-targets -- -D warnings
```

Os testes cobrem framing partido, frame grande, lixo no stream, snapshot na
conexão, lacuna em `seq`, `Resync`, `Subscribe`, encerramento anunciado contra
queda, servidor legado e morte do processo supervisionado.

`FakeDaemon` vem do `talune-protocol`; o `FakeConnector` deste crate é o par
servidor do cliente, com controles para desconectar, anunciar encerramento,
sumir com um evento e avançar o `seq`.
