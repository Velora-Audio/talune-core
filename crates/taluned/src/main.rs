#[cfg(windows)]
use anyhow::Context;
use anyhow::{anyhow, Result};
#[cfg(windows)]
use serde::Deserialize;
#[cfg(windows)]
use serde_json::{json, Value};
#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use talune_api::{token_user_id, Auth, Config, V1Client};
#[cfg(windows)]
use talune_library::Library;
#[cfg(windows)]
use talune_playback::player::{Event, Player, Snapshot};
#[cfg(windows)]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
#[cfg(windows)]
use tokio::sync::Mutex;

#[cfg(windows)]
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

#[cfg(windows)]
const PIPE_NAME: &str = r"\\.\pipe\talune";
#[cfg(windows)]
const MAX_FRAME: usize = 8 * 1024 * 1024;

#[cfg(windows)]
#[derive(Debug, Deserialize)]
struct Request {
    id: Option<u64>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[cfg(windows)]
struct Daemon {
    player: Arc<Player>,
    client: V1Client,
    user: String,
}

#[cfg(windows)]
#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let config = Config::from_env()?;
    let auth = Auth::new(config.clone());
    let tokens = auth.valid_tokens().await?;
    let user = token_user_id(&tokens.access_token).context("token sem uid")?;
    let client = V1Client::new(tokens.access_token, config.country);
    let player = Arc::new(Player::new(client.clone())?);
    let daemon = Arc::new(Daemon {
        player,
        client,
        user,
    });

    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(PIPE_NAME)
        .context("criar named pipe")?;
    println!("taluned ouvindo em {PIPE_NAME}");
    loop {
        server.connect().await.context("conectar pipe")?;
        let connected = server;
        server = ServerOptions::new().create(PIPE_NAME)?;
        let daemon = daemon.clone();
        tokio::spawn(async move {
            if let Err(error) = handle(connected, daemon).await {
                eprintln!("taluned: {error:#}");
            }
        });
    }
}

#[cfg(not(windows))]
#[tokio::main]
async fn main() -> Result<()> {
    Err(anyhow!(
        "taluned implementado apenas no Windows por enquanto"
    ))
}

#[cfg(windows)]
async fn handle(pipe: NamedPipeServer, daemon: Arc<Daemon>) -> Result<()> {
    let (read_half, write_half) = tokio::io::split(pipe);
    let writer = Arc::new(Mutex::new(BufWriter::new(write_half)));
    let mut reader = BufReader::new(read_half);

    send_line(
        &writer,
        &json!({
            "type": "hello",
            "protocol": {"major": 1, "minor": 0},
            "server": {
                "name": "taluned",
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id()
            },
            "capabilities": ["playback", "library", "catalog", "events"]
        }),
    )
    .await?;

    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 {
        return Ok(());
    }
    if line.len() > MAX_FRAME {
        return Err(anyhow!("frame maior que 8 MiB"));
    }
    let hello: Value = serde_json::from_str(line.trim()).context("hello inválido")?;
    if hello.get("type").and_then(Value::as_str) != Some("hello") {
        return Err(anyhow!("primeira mensagem não é hello"));
    }
    if hello
        .get("protocol")
        .and_then(|protocol| protocol.get("major"))
        .and_then(Value::as_u64)
        != Some(1)
    {
        return Err(anyhow!("major incompatível"));
    }

    let events = daemon.player.subscribe();
    let event_writer = writer.clone();
    tokio::spawn(async move {
        let mut events = events;
        while let Ok(event) = events.recv().await {
            if send_line(&event_writer, &event_json(&event)).await.is_err() {
                break;
            }
        }
    });

    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        if line.len() > MAX_FRAME {
            return Err(anyhow!("frame maior que 8 MiB"));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let request: Request = match serde_json::from_str(trimmed) {
            Ok(request) => request,
            Err(error) => {
                send_line(
                    &writer,
                    &json!({
                        "type": "response",
                        "id": Value::Null,
                        "error": {"code": "invalid_request", "message": error.to_string()}
                    }),
                )
                .await?;
                continue;
            }
        };
        let response = match dispatch(&daemon, &request.method, &request.params).await {
            Ok(result) => json!({
                "type": "response",
                "id": request.id,
                "result": result
            }),
            Err(error) => json!({
                "type": "response",
                "id": request.id,
                "error": {"code": "request_failed", "message": error.to_string()}
            }),
        };
        send_line(&writer, &response).await?;
    }
    Ok(())
}

#[cfg(windows)]
type Writer = Arc<Mutex<BufWriter<tokio::io::WriteHalf<NamedPipeServer>>>>;

#[cfg(windows)]
async fn send_line(writer: &Writer, value: &Value) -> Result<()> {
    let mut writer = writer.lock().await;
    writer
        .write_all(serde_json::to_string(value)?.as_bytes())
        .await?;
    writer.write_all(b"\n").await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(windows)]
async fn dispatch(daemon: &Daemon, method: &str, params: &Value) -> Result<Value> {
    match method {
        "status" => Ok(snapshot_json(&daemon.player.snapshot())),
        "play" => {
            let tracks: Vec<i64> = params
                .get("tracks")
                .and_then(Value::as_array)
                .map(|tracks| tracks.iter().filter_map(Value::as_i64).collect::<Vec<_>>())
                .unwrap_or_default();
            if tracks.is_empty() {
                return Err(anyhow!("tracks vazio"));
            }
            let quality = params
                .get("quality")
                .and_then(Value::as_str)
                .unwrap_or("LOSSLESS")
                .to_string();
            let device = params
                .get("device")
                .and_then(Value::as_str)
                .map(str::to_string);
            let autoplay = params
                .get("autoplay")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let exclusive = params
                .get("exclusive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            daemon
                .player
                .play(tracks, quality, device, autoplay, exclusive);
            Ok(json!({}))
        }
        "pause" => {
            daemon.player.pause();
            Ok(json!({}))
        }
        "resume" => {
            daemon.player.resume();
            Ok(json!({}))
        }
        "stop" => {
            daemon.player.stop();
            Ok(json!({}))
        }
        "next" => {
            daemon.player.next();
            Ok(json!({}))
        }
        "seek" => {
            let seconds = params
                .get("seconds")
                .and_then(Value::as_f64)
                .ok_or_else(|| anyhow!("seconds ausente"))?;
            daemon.player.seek(seconds);
            Ok(json!({}))
        }
        "search" => {
            let query = params
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("query ausente"))?;
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(5) as u32;
            let results = daemon.client.search_all(query, limit).await?;
            Ok(serde_json::to_value(results)?)
        }
        "suggest" => {
            let query = params
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("query ausente"))?;
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(5) as u32;
            let suggestions = daemon.client.autocomplete(query, limit).await?;
            Ok(serde_json::to_value(suggestions)?)
        }
        "lyrics" => {
            let id = params
                .get("track_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| anyhow!("track_id ausente"))?;
            Ok(daemon.client.lyrics(id).await?)
        }
        "devices.list" => Ok(json!(talune_playback::list_devices()?)),
        "device.select" => {
            let device = params
                .get("device")
                .and_then(Value::as_str)
                .map(str::to_string);
            daemon.player.set_device(device);
            Ok(json!({}))
        }
        "exclusive.set" => {
            let enabled = params
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| anyhow!("enabled ausente"))?;
            daemon.player.set_exclusive(enabled);
            Ok(json!({}))
        }
        "library.stats" => {
            let library = Library::open_for_user(&daemon.user)?;
            let stats = library.stats()?;
            Ok(json!({
                "tracks": stats.tracks,
                "albums": stats.albums,
                "artists": stats.artists,
                "playlists": stats.playlists,
                "downloads": stats.downloads,
                "history": stats.history
            }))
        }
        "cache.stats" => Ok(serde_json::to_value(talune_playback::cache::stats()?)?),
        "cache.prune" => {
            let (removed, freed) = talune_playback::cache::prune()?;
            Ok(json!({"removed": removed, "freed_bytes": freed}))
        }
        "cache.clear" => {
            let removed = talune_playback::cache::clear()?;
            Ok(json!({"removed": removed}))
        }
        "ping" => Ok(json!({"pong": true})),
        other => Err(anyhow!("método não encontrado: {other}")),
    }
}

#[cfg(windows)]
fn snapshot_json(snapshot: &Snapshot) -> Value {
    json!({
        "status": format!("{:?}", snapshot.status),
        "track_id": snapshot.track_id,
        "index": snapshot.index,
        "position_ms": snapshot.position_ms,
        "duration_ms": snapshot.duration_ms,
        "sample_rate": snapshot.sample_rate,
        "channels": snapshot.channels,
        "bits": snapshot.bits,
        "valid_bits": snapshot.valid_bits,
        "device": snapshot.device,
        "bit_perfect": snapshot.bit_perfect,
        "autoplay": snapshot.autoplay,
        "repeat": format!("{:?}", snapshot.repeat),
        "volume": snapshot.volume,
        "error": snapshot.error,
        "finished": snapshot.finished.iter().map(|track| json!({
            "track_id": track.track_id,
            "seconds": track.seconds,
            "completed": track.completed
        })).collect::<Vec<_>>()
    })
}

#[cfg(windows)]
fn event_json(event: &Event) -> Value {
    match event {
        Event::StateChanged(status) => json!({
            "type": "event",
            "method": "playback.state",
            "params": {"status": format!("{status:?}")}
        }),
        Event::TrackStarted {
            track_id,
            index,
            sample_rate,
            channels,
            bits,
            valid_bits,
            bit_perfect,
            device,
        } => json!({
            "type": "event",
            "method": "track.started",
            "params": {
                "track_id": track_id,
                "index": index,
                "sample_rate": sample_rate,
                "channels": channels,
                "bits": bits,
                "valid_bits": valid_bits,
                "bit_perfect": bit_perfect,
                "device": device
            }
        }),
        Event::TrackEnded {
            track_id,
            seconds,
            completed,
        } => json!({
            "type": "event",
            "method": "track.ended",
            "params": {
                "track_id": track_id,
                "seconds": seconds,
                "completed": completed
            }
        }),
        Event::Position {
            position_ms,
            duration_ms,
        } => json!({
            "type": "event",
            "method": "position",
            "params": {
                "position_ms": position_ms,
                "duration_ms": duration_ms
            }
        }),
        Event::QueueChanged { length, index } => json!({
            "type": "event",
            "method": "queue.changed",
            "params": {"length": length, "index": index}
        }),
        Event::Error(message) => json!({
            "type": "event",
            "method": "error",
            "params": {"message": message}
        }),
    }
}
