use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use talune_api::{Auth, Config, V1Client, V2Client};
use url::Url;

#[derive(Parser)]
#[command(name = "talune", version, about = "Talune Music App CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Login,
    Logout,
    Status,
    SyncToken,
    ImportToken {
        #[arg(long, default_value_t = 3600)]
        expires_in: u64,
    },
    Search {
        query: String,
        #[arg(short, long, default_value_t = 5)]
        limit: u32,
    },
    Suggest {
        query: String,
        #[arg(short, long, default_value_t = 5)]
        limit: u32,
    },
    Shuffle {
        #[arg(value_parser = ["tracks", "albums", "artists", "playlists", "album", "artist", "playlist"])]
        scope: String,
        id: Option<String>,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
        #[arg(long)]
        seed: Option<u32>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        downloaded: bool,
        #[arg(long)]
        label: Option<String>,
        #[arg(long = "filter-quality")]
        filter_quality: Option<String>,
        #[arg(long)]
        library: bool,
        #[arg(long)]
        catalog: bool,
        #[arg(long)]
        seconds: Option<u64>,
        #[arg(long)]
        device: Option<String>,
    },
    Library {
        #[command(subcommand)]
        action: LibraryAction,
    },
    Track {
        id: i64,
    },
    Lyrics {
        id: i64,
    },
    Mixes,
    Mix {
        id: String,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
        #[arg(long)]
        seconds: Option<u64>,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    Radio {
        id: i64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
        #[arg(long)]
        seconds: Option<u64>,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    Playback {
        id: i64,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
    },
    Probe {
        id: i64,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
    },
    V2Search {
        query: String,
    },
    V2Track {
        id: i64,
    },
    V2User {
        id: i64,
    },
    V2Manifest {
        id: i64,
    },
    V2Probe {
        id: i64,
    },
    DecryptProbe {
        id: i64,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
    },
    Play {
        id: i64,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
        #[arg(long)]
        seconds: Option<u64>,
        #[arg(long, default_value_t = 0.0)]
        start: f64,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        exclusive: bool,
    },
    Resume {
        #[arg(short, long)]
        quality: Option<String>,
        #[arg(long)]
        seconds: Option<u64>,
        #[arg(long)]
        device: Option<String>,
    },
    Player {
        #[arg(required = true)]
        ids: Vec<i64>,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        autoplay: bool,
        #[arg(long)]
        events: bool,
        #[arg(long)]
        exclusive: bool,
    },
    Queue {
        #[arg(required = true)]
        ids: Vec<i64>,
        #[arg(short, long, default_value = "LOSSLESS")]
        quality: String,
        #[arg(long)]
        seconds: Option<u64>,
        #[arg(long, default_value_t = 0.0)]
        start: f64,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        shuffle: bool,
        #[arg(long)]
        seed: Option<u32>,
        #[arg(long)]
        dry_run: bool,
    },
    Devices,
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    Daemon {
        method: String,
        #[arg(long, conflicts_with = "params_file")]
        params: Option<String>,
        #[arg(long = "params-file")]
        params_file: Option<String>,
    },
}

#[derive(Subcommand)]
enum CacheAction {
    Stats,
    Path,
    Prune,
    Clear,
}

#[derive(Subcommand)]
enum LibraryAction {
    Sync,
    Stats,
    Labels,
    Index,
    Reset,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    dotenvy::dotenv().ok();
    let config = Config::from_env()?;
    let auth = Auth::new(config.clone());

    match cli.command {
        Command::Login => {
            let tokens = auth.login().await?;
            println!(
                "login ok · client={} · expira em {}s",
                tokens.client_id,
                tokens.expires_in()
            );
        }
        Command::Logout => {
            talune_api::store::clear_tokens()?;
            println!("tokens removidos");
        }
        Command::SyncToken => {
            let tokens = talune_api::desktop_session::find_desktop_token()?;
            talune_api::store::save_tokens(&tokens)?;
            println!(
                "token sincronizado · expira em {}s · scope={}",
                tokens.expires_in(),
                tokens.scope.as_deref().unwrap_or("")
            );
        }
        Command::ImportToken { expires_in } => {
            use std::io::Read;
            let mut token = String::new();
            std::io::stdin().read_to_string(&mut token)?;
            let token = token.trim().to_string();
            if token.len() < 20 {
                anyhow::bail!("token inválido");
            }
            let tokens = talune_api::StoredTokens {
                access_token: token,
                refresh_token: None,
                expires_at: talune_api::store::now_secs() + expires_in,
                token_type: "Bearer".to_string(),
                scope: None,
                client_id: config.client_id.clone(),
            };
            talune_api::store::save_tokens(&tokens)?;
            println!("token importado · {} chars", tokens.access_token.len());
        }
        Command::Status => {
            println!("client_id: {}", config.client_id);
            println!("client_secret: {}", config.masked_secret());
            println!("redirect_uri: {}", config.redirect_uri);
            println!("country: {}", config.country);
            println!(
                "scopes: {}",
                if config.scopes.is_empty() {
                    "(vazio)"
                } else {
                    &config.scopes
                }
            );
            match talune_api::store::load_tokens()? {
                Some(tokens) => {
                    println!(
                        "tokens: {} · expira em {}s · refresh={}",
                        if tokens.access_token.is_empty() {
                            "vazio"
                        } else {
                            "presente"
                        },
                        tokens.expires_in(),
                        tokens.refresh_token.is_some()
                    );
                }
                None => println!("tokens: nenhum"),
            }
        }
        Command::Search { query, limit } => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let json = client.search_all(&query, limit).await?;
            print_search(&json);
            if json.top.is_none() {
                let suggestions = client.autocomplete(&query, 3).await?;
                let hint = suggestions
                    .first()
                    .map(|suggestion| suggestion.title.clone())
                    .or_else(|| json.correction(&query));
                if let Some(hint) = hint {
                    println!("did you mean: {hint}");
                }
            }
        }
        Command::Suggest { query, limit } => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let suggestions = client.autocomplete(&query, limit).await?;
            if suggestions.is_empty() {
                println!("nenhuma sugestão");
            }
            for suggestion in suggestions {
                print_suggestion(&suggestion);
            }
        }
        Command::Shuffle {
            scope,
            id,
            quality,
            seed,
            dry_run,
            downloaded,
            label,
            filter_quality,
            library: library_only,
            catalog,
            seconds,
            device,
        } => {
            if library_only && catalog {
                return Err(anyhow!("use --library ou --catalog, não os dois"));
            }
            let tokens = auth.valid_tokens().await?;
            let token = tokens.access_token.clone();
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let user = talune_api::token_user_id(&token).context("token sem uid")?;
            let seed = seed.unwrap_or_else(random_seed);
            let filter = talune_library::Filter {
                downloaded,
                quality: filter_quality,
                label,
            };
            let library = talune_library::Library::open_for_user(&user)?;
            let (tracks, picked) = match scope.as_str() {
                "tracks" => (library.track_ids(&filter)?, None),
                "albums" => {
                    let albums = library.albums(&filter)?;
                    let (album_id, title) = pick(&albums, seed)?;
                    (
                        album_track_ids(&client, album_id).await?,
                        Some(format!("album {album_id} — {title}")),
                    )
                }
                "artists" => {
                    let artists = if catalog {
                        library.artists(&filter)?
                    } else {
                        library.artists_with_tracks()?
                    };
                    let (artist_id, name) = pick(&artists, seed)?;
                    let tracks = if catalog {
                        artist_track_ids(&client, artist_id).await?
                    } else {
                        library.artist_track_ids(artist_id, &filter)?
                    };
                    let mode = if catalog { "catálogo" } else { "biblioteca" };
                    (
                        tracks,
                        Some(format!("artist {artist_id} — {name} ({mode})")),
                    )
                }
                "album" => {
                    let album_id = id
                        .as_deref()
                        .ok_or_else(|| anyhow!("id do álbum é obrigatório"))?
                        .parse()?;
                    (album_track_ids(&client, album_id).await?, None)
                }
                "artist" => {
                    let artist_id = id
                        .as_deref()
                        .ok_or_else(|| anyhow!("id do artista é obrigatório"))?
                        .parse()?;
                    let tracks = if library_only {
                        library.artist_track_ids(artist_id, &filter)?
                    } else {
                        artist_track_ids(&client, artist_id).await?
                    };
                    (tracks, None)
                }
                "playlists" => {
                    if filter.downloaded || filter.quality.is_some() || filter.label.is_some() {
                        return Err(anyhow!(
                            "filtros de download/qualidade/selo ainda não valem para playlists"
                        ));
                    }
                    let playlists = library.playlists()?;
                    let (uuid, title) = pick(&playlists, seed)?;
                    (
                        playlist_track_ids(&client, &uuid).await?,
                        Some(format!("playlist {uuid} — {title}")),
                    )
                }
                "playlist" => {
                    let uuid = id
                        .as_deref()
                        .ok_or_else(|| anyhow!("uuid da playlist é obrigatório"))?;
                    (playlist_track_ids(&client, uuid).await?, None)
                }
                _ => unreachable!(),
            };
            if tracks.is_empty() {
                return Err(anyhow!("nenhuma faixa com os filtros atuais"));
            }
            let mut queue = talune_playback::queue::Queue::new(tracks)?;
            queue.shuffle(seed);
            let order = queue.ordered();
            if let Some(picked) = picked {
                println!("picked: {picked}");
            }
            println!("shuffle: seed={seed}");
            if dry_run {
                let ids = order
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("queue: {ids}");
                return Ok(());
            }
            library.save_queue(&talune_library::QueueState {
                tracks: order.clone(),
                index: 0,
                seed: Some(seed),
                shuffle: true,
                scope: format!("shuffle:{scope}"),
                quality: quality.clone(),
                device: device.clone(),
            })?;
            let report = talune_playback::play_queue(
                &client,
                &order,
                &quality,
                talune_playback::PlayOptions {
                    device,
                    start_seconds: 0.0,
                    max_seconds: seconds,
                    exclusive: false,
                },
            )
            .await?;
            record_report(&library, &report, "shuffle");
        }
        Command::Library { action } => {
            let tokens = auth.valid_tokens().await?;
            let token = tokens.access_token.clone();
            let user = talune_api::token_user_id(&token).context("token sem uid")?;
            let mut library = talune_library::Library::open_for_user(&user)?;
            match action {
                LibraryAction::Sync => {
                    let client = V1Client::new(tokens.access_token, config.country.clone());
                    let stats = library.sync_favorites(&client, &user).await?;
                    println!(
                        "favoritos: {} faixas, {} álbuns, {} artistas, {} playlists",
                        stats.tracks, stats.albums, stats.artists, stats.playlists
                    );
                }
                LibraryAction::Stats => {
                    let stats = library.stats()?;
                    println!(
                        "biblioteca: {} faixas, {} álbuns, {} artistas, {} playlists",
                        stats.tracks, stats.albums, stats.artists, stats.playlists
                    );
                    println!(
                        "downloads: {} · labels pendentes: {} · histórico: {}",
                        stats.downloads, stats.labels_pending, stats.history
                    );
                }
                LibraryAction::Labels => {
                    let client = V2Client::new(tokens.access_token, config.country.clone());
                    let updated = library.enrich_labels(&client, 100).await?;
                    println!("labels atualizados: {updated}");
                }
                LibraryAction::Index => {
                    let dir = dirs::cache_dir()
                        .ok_or_else(|| anyhow!("cache dir indisponível"))?
                        .join("Talune");
                    let count = library.index_downloads(&dir)?;
                    println!("downloads indexados: {count}");
                }
                LibraryAction::Reset => {
                    library.reset()?;
                    println!("biblioteca apagada");
                }
            }
        }
        Command::Mixes => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let mixes = client.mixes().await?;
            if mixes.is_empty() {
                println!("nenhum mix");
            }
            for mix in mixes {
                match mix.subtitle {
                    Some(subtitle) if !subtitle.is_empty() => {
                        println!("{}  {} — {}", mix.id, mix.title, subtitle)
                    }
                    _ => println!("{}  {}", mix.id, mix.title),
                }
            }
        }
        Command::Mix {
            id,
            quality,
            seconds,
            device,
            dry_run,
        } => {
            let tokens = auth.valid_tokens().await?;
            let user = talune_api::token_user_id(&tokens.access_token).context("token sem uid")?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let tracks = client.mix_tracks(&id).await?;
            if tracks.is_empty() {
                return Err(anyhow!("mix sem faixas"));
            }
            if dry_run {
                let ids = tracks
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("mix {id}: {ids}");
                return Ok(());
            }
            let library = talune_library::Library::open_for_user(&user)?;
            library.save_queue(&talune_library::QueueState {
                tracks: tracks.clone(),
                index: 0,
                seed: None,
                shuffle: false,
                scope: "mix".to_string(),
                quality: quality.clone(),
                device: device.clone(),
            })?;
            let report = talune_playback::play_queue(
                &client,
                &tracks,
                &quality,
                talune_playback::PlayOptions {
                    device,
                    start_seconds: 0.0,
                    max_seconds: seconds,
                    exclusive: false,
                },
            )
            .await?;
            record_report(&library, &report, "mix");
        }
        Command::Radio {
            id,
            limit,
            quality,
            seconds,
            device,
            dry_run,
        } => {
            let tokens = auth.valid_tokens().await?;
            let user = talune_api::token_user_id(&tokens.access_token).context("token sem uid")?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let tracks = client.track_radio(id, limit).await?;
            if tracks.is_empty() {
                return Err(anyhow!("rádio sem faixas"));
            }
            if dry_run {
                let ids = tracks
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("radio {id}: {ids}");
                return Ok(());
            }
            let library = talune_library::Library::open_for_user(&user)?;
            library.save_queue(&talune_library::QueueState {
                tracks: tracks.clone(),
                index: 0,
                seed: None,
                shuffle: false,
                scope: "radio".to_string(),
                quality: quality.clone(),
                device: device.clone(),
            })?;
            let report = talune_playback::play_queue(
                &client,
                &tracks,
                &quality,
                talune_playback::PlayOptions {
                    device,
                    start_seconds: 0.0,
                    max_seconds: seconds,
                    exclusive: false,
                },
            )
            .await?;
            record_report(&library, &report, "radio");
        }
        Command::Track { id } => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let json = client.track(id).await?;
            print_track(&json);
        }
        Command::Lyrics { id } => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let json = client.lyrics(id).await?;
            let provider = json
                .get("lyricsProvider")
                .and_then(|value| value.as_str())
                .unwrap_or("?");
            let subtitles = json
                .get("subtitles")
                .and_then(|value| value.as_str())
                .filter(|value| !value.trim().is_empty());
            let text = json.get("lyrics").and_then(|value| value.as_str());
            println!("provider: {provider}");
            println!("timed: {}", subtitles.is_some());
            match subtitles.or(text) {
                Some(body) => println!("{body}"),
                None => println!("sem letra"),
            }
        }
        Command::Playback { id, quality } => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let info = client.playback_info(id, &quality).await?;
            print_playback(&info)?;
        }
        Command::Probe { id, quality } => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let info = client.playback_info(id, &quality).await?;
            print_playback(&info)?;
            let bts = info.bts()?;
            let first = bts.urls.first().context("manifest sem URL")?;
            probe(first).await?;
        }
        Command::V2Search { query } => {
            let tokens = auth.valid_tokens().await?;
            let client = V2Client::new(tokens.access_token, config.country.clone());
            let json = client.search(&query).await?;
            print_v2_search(&json);
        }
        Command::V2Track { id } => {
            let tokens = auth.valid_tokens().await?;
            let client = V2Client::new(tokens.access_token, config.country.clone());
            let json = client.track(id).await?;
            println!("{}", serde_json::to_string_pretty(&json)?);
        }
        Command::V2User { id } => {
            let tokens = auth.valid_tokens().await?;
            let client = V2Client::new(tokens.access_token, config.country.clone());
            let json = client.user(id).await?;
            println!("{}", serde_json::to_string_pretty(&json)?);
        }
        Command::V2Manifest { id } => {
            let tokens = auth.valid_tokens().await?;
            let client = V2Client::new(tokens.access_token, config.country.clone());
            let manifest = client.manifest(id).await?;
            print_v2_manifest(&manifest)?;
        }
        Command::V2Probe { id } => {
            let tokens = auth.valid_tokens().await?;
            let client = V2Client::new(tokens.access_token, config.country.clone());
            let manifest = client.manifest(id).await?;
            print_v2_manifest(&manifest)?;
            if let Some(uri) = manifest.data.attributes.uri.as_deref() {
                probe(uri).await?;
            }
        }
        Command::Play {
            id,
            quality,
            seconds,
            start,
            device,
            exclusive,
        } => {
            let tokens = auth.valid_tokens().await?;
            let user = talune_api::token_user_id(&tokens.access_token).context("token sem uid")?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let library = talune_library::Library::open_for_user(&user)?;
            library.save_queue(&talune_library::QueueState {
                tracks: vec![id],
                index: 0,
                seed: None,
                shuffle: false,
                scope: "play".to_string(),
                quality: quality.clone(),
                device: device.clone(),
            })?;
            let report = talune_playback::play_queue(
                &client,
                &[id],
                &quality,
                talune_playback::PlayOptions {
                    device,
                    start_seconds: start,
                    max_seconds: seconds,
                    exclusive,
                },
            )
            .await?;
            record_report(&library, &report, "play");
        }
        Command::Resume {
            quality,
            seconds,
            device,
        } => {
            let tokens = auth.valid_tokens().await?;
            let user = talune_api::token_user_id(&tokens.access_token).context("token sem uid")?;
            let library = talune_library::Library::open_for_user(&user)?;
            let state = library
                .load_queue()?
                .ok_or_else(|| anyhow!("fila vazia; toque algo primeiro"))?;
            if state.tracks.is_empty() {
                return Err(anyhow!("fila vazia"));
            }
            let start = state.index.min(state.tracks.len() - 1);
            let tracks = state.tracks[start..].to_vec();
            let quality = quality.unwrap_or_else(|| {
                if state.quality.is_empty() {
                    "LOSSLESS".to_string()
                } else {
                    state.quality.clone()
                }
            });
            let device = device.or(state.device.clone());
            let client = V1Client::new(tokens.access_token, config.country.clone());
            println!("resume: {} faixas a partir do índice {start}", tracks.len());
            let report = talune_playback::play_queue(
                &client,
                &tracks,
                &quality,
                talune_playback::PlayOptions {
                    device,
                    start_seconds: 0.0,
                    max_seconds: seconds,
                    exclusive: false,
                },
            )
            .await?;
            record_report(&library, &report, "resume");
        }
        Command::Player {
            ids,
            quality,
            device,
            autoplay,
            events,
            exclusive,
        } => {
            #[cfg(windows)]
            {
                let tokens = auth.valid_tokens().await?;
                let user =
                    talune_api::token_user_id(&tokens.access_token).context("token sem uid")?;
                let client = V1Client::new(tokens.access_token, config.country.clone());
                let library = talune_library::Library::open_for_user(&user)?;
                let player = talune_playback::player::Player::new(client)?;
                player.play(ids, quality.clone(), device, autoplay, exclusive);
                if events {
                    let mut receiver = player.subscribe();
                    std::thread::spawn(move || {
                        while let Ok(event) = receiver.blocking_recv() {
                            println!("event: {event:?}");
                        }
                    });
                }
                let mut repeat = talune_playback::player::Repeat::Off;
                println!("comandos: p pause · r resume · s <seg> seek · n next · j <i> jump · t repeat · h shuffle · v <0-100> volume · q sair");
                let stdin = std::io::stdin();
                loop {
                    let mut line = String::new();
                    if stdin.read_line(&mut line)? == 0 {
                        break;
                    }
                    let command = line.trim();
                    match command {
                        "p" => player.pause(),
                        "r" => player.resume(),
                        "n" => player.next(),
                        "t" => {
                            repeat = match repeat {
                                talune_playback::player::Repeat::Off => {
                                    talune_playback::player::Repeat::All
                                }
                                talune_playback::player::Repeat::All => {
                                    talune_playback::player::Repeat::One
                                }
                                talune_playback::player::Repeat::One => {
                                    talune_playback::player::Repeat::Off
                                }
                            };
                            player.set_repeat(repeat);
                            println!("repeat: {repeat:?}");
                        }
                        "h" => {
                            let seed = random_seed();
                            player.set_shuffle(seed);
                            println!("shuffle: seed={seed}");
                        }
                        "q" => break,
                        "" => {}
                        other => {
                            if let Some(value) = other.strip_prefix("s ") {
                                if let Ok(seconds) = value.trim().parse() {
                                    player.seek(seconds);
                                }
                            } else if let Some(value) = other.strip_prefix("j ") {
                                if let Ok(index) = value.trim().parse() {
                                    player.jump(index);
                                }
                            } else if let Some(value) = other.strip_prefix("v ") {
                                if let Ok(percent) = value.trim().parse::<f32>() {
                                    player.set_volume(percent / 100.0);
                                }
                            }
                        }
                    }
                    let delay = if command.starts_with("s ") { 700 } else { 250 };
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    let snapshot = player.snapshot();
                    println!(
                        "status={:?} faixa={:?} {:.1}s/{:.1}s {} Hz/{} ch/{}/{} bit{} repeat={:?} vol={:.0}%{}",
                        snapshot.status,
                        snapshot.track_id,
                        snapshot.position_ms as f64 / 1000.0,
                        snapshot.duration_ms as f64 / 1000.0,
                        snapshot.sample_rate,
                        snapshot.channels,
                        snapshot.valid_bits,
                        snapshot.bits,
                        if snapshot.bit_perfect {
                            " BIT-PERFECT"
                        } else {
                            ""
                        },
                        snapshot.repeat,
                        snapshot.volume * 100.0,
                        if snapshot.autoplay { " AUTOPLAY" } else { "" }
                    );
                    if let Some(error) = snapshot.error {
                        eprintln!("erro: {error}");
                        break;
                    }
                }
                player.stop();
                std::thread::sleep(std::time::Duration::from_millis(300));
                let report = talune_playback::PlayReport {
                    tracks: player.take_finished(),
                };
                record_report(&library, &report, "player");
            }
            #[cfg(not(windows))]
            {
                let _ = (ids, quality, device, autoplay, events, exclusive);
                return Err(anyhow!(
                    "controller de player implementado apenas no Windows"
                ));
            }
        }
        Command::Queue {
            ids,
            quality,
            seconds,
            start,
            device,
            shuffle,
            seed,
            dry_run,
        } => {
            let mut queue = talune_playback::queue::Queue::new(ids)?;
            let mut applied_seed = None;
            if shuffle {
                let seed = seed.unwrap_or_else(|| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|elapsed| elapsed.as_nanos() as u32)
                        .unwrap_or(0)
                });
                queue.shuffle(seed);
                applied_seed = Some(seed);
                println!("shuffle: seed={seed}");
            }
            let tracks = queue.ordered();
            if dry_run {
                let order = tracks
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("queue: {order}");
                return Ok(());
            }
            let tokens = auth.valid_tokens().await?;
            let user = talune_api::token_user_id(&tokens.access_token).context("token sem uid")?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let library = talune_library::Library::open_for_user(&user)?;
            library.save_queue(&talune_library::QueueState {
                tracks: tracks.clone(),
                index: 0,
                seed: applied_seed,
                shuffle,
                scope: "queue".to_string(),
                quality: quality.clone(),
                device: device.clone(),
            })?;
            let report = talune_playback::play_queue(
                &client,
                &tracks,
                &quality,
                talune_playback::PlayOptions {
                    device,
                    start_seconds: start,
                    max_seconds: seconds,
                    exclusive: false,
                },
            )
            .await?;
            record_report(&library, &report, "queue");
        }
        Command::Devices => {
            for (index, device) in talune_playback::list_devices()?.iter().enumerate() {
                let marker = if device.is_default { "*" } else { " " };
                println!("{marker} {index}: {} ({})", device.name, device.id);
            }
        }
        Command::Cache { action } => match action {
            CacheAction::Stats => {
                let stats = talune_playback::cache::stats()?;
                println!(
                    "cache: {} arquivos · {} / {} · mais antigo={} · mais novo={}",
                    stats.files,
                    format_bytes(stats.bytes),
                    format_bytes(stats.max_bytes),
                    format_secs(stats.oldest),
                    format_secs(stats.newest)
                );
            }
            CacheAction::Path => println!("{}", talune_playback::cache::dir()?.display()),
            CacheAction::Prune => {
                let (removed, freed) = talune_playback::cache::prune()?;
                println!(
                    "cache: {removed} arquivos removidos · {} liberados",
                    format_bytes(freed)
                );
            }
            CacheAction::Clear => {
                println!(
                    "cache: {} arquivos removidos",
                    talune_playback::cache::clear()?
                );
            }
        },
        Command::Daemon {
            method,
            params,
            params_file,
        } => {
            let params = match (params, params_file) {
                (Some(text), _) => serde_json::from_str(&text).context("params JSON inválido")?,
                (None, Some(path)) => {
                    let text = std::fs::read_to_string(&path)
                        .with_context(|| format!("ler params de {path}"))?;
                    serde_json::from_str(text.trim_start_matches('\u{feff}'))
                        .context("params JSON inválido")?
                }
                (None, None) => serde_json::json!({}),
            };
            let response = daemon_request(&method, params).await?;
            println!("{}", serde_json::to_string_pretty(&response)?);
        }
        Command::DecryptProbe { id, quality } => {
            let tokens = auth.valid_tokens().await?;
            let client = V1Client::new(tokens.access_token, config.country.clone());
            let info = client.playback_info(id, &quality).await?;
            print_playback(&info)?;
            let bts = info.bts()?;
            let token = bts.security_token().context("manifest sem keyId")?;
            let key = talune_api::decryption::derive_old_aes_key(token)?;
            let url = bts.urls.first().context("manifest sem URL")?;
            let response = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .connect_timeout(std::time::Duration::from_secs(10))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
                .get(url)
                .header("Range", "bytes=0-4095")
                .send()
                .await?;
            let bytes = response.bytes().await?;
            let plain = talune_api::decryption::decrypt_with_key(&key, &bytes);
            if plain.len() < 4 {
                anyhow::bail!("resposta curta: {} bytes", plain.len());
            }
            println!(
                "encrypted={} decrypted_magic={:02x?}",
                bts.encrypted(),
                &plain[..4]
            );
            if &plain[..4] == b"fLaC" {
                println!("decrypt ok: FLAC");
            }
        }
    }

    Ok(())
}

#[cfg(windows)]
async fn daemon_request(method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
    use anyhow::bail;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::windows::named_pipe::ClientOptions;

    let pipe = ClientOptions::new()
        .open(r"\\.\pipe\talune")
        .context("taluned não está rodando")?;
    let (read_half, mut write_half) = tokio::io::split(pipe);
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 {
        bail!("taluned fechou sem hello");
    }
    let hello: serde_json::Value =
        serde_json::from_str(line.trim()).context("hello do servidor inválido")?;
    let major = hello
        .get("protocol")
        .and_then(|protocol| protocol.get("major"))
        .and_then(|major| major.as_u64());
    if major != Some(1) {
        bail!("protocolo incompatível: {major:?}");
    }

    let client_hello = serde_json::json!({
        "type": "hello",
        "protocol": {"major": 1, "minor": 0},
        "client": {"name": "talune-cli", "version": env!("CARGO_PKG_VERSION")}
    });
    write_half
        .write_all(serde_json::to_string(&client_hello)?.as_bytes())
        .await?;
    write_half.write_all(b"\n").await?;
    let request = serde_json::json!({
        "type": "request",
        "id": 1,
        "method": method,
        "params": params
    });
    write_half
        .write_all(serde_json::to_string(&request)?.as_bytes())
        .await?;
    write_half.write_all(b"\n").await?;
    write_half.flush().await?;

    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            bail!("taluned fechou antes da resposta");
        }
        let value: serde_json::Value =
            serde_json::from_str(line.trim()).context("mensagem inválida")?;
        if value.get("type").and_then(|kind| kind.as_str()) == Some("response")
            && value.get("id").and_then(|id| id.as_u64()) == Some(1)
        {
            if let Some(error) = value.get("error") {
                let message = error
                    .get("message")
                    .and_then(|message| message.as_str())
                    .unwrap_or("erro no daemon");
                bail!("{message}");
            }
            return Ok(value
                .get("result")
                .cloned()
                .unwrap_or(serde_json::Value::Null));
        }
    }
}

#[cfg(not(windows))]
async fn daemon_request(_method: &str, _params: serde_json::Value) -> Result<serde_json::Value> {
    Err(anyhow!("taluned disponível apenas no Windows"))
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn format_secs(value: Option<u64>) -> String {
    value
        .map(|value| format!("{value}s"))
        .unwrap_or_else(|| "—".to_string())
}

fn record_report(
    library: &talune_library::Library,
    report: &talune_playback::PlayReport,
    source: &str,
) {
    for track in &report.tracks {
        if let Err(error) = library.record_play(track.track_id, track.completed, source) {
            eprintln!("histórico: {error}");
        }
    }
}

fn random_seed() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u32)
        .unwrap_or(0)
}

fn pick<T: Clone>(items: &[T], seed: u32) -> Result<T> {
    if items.is_empty() {
        return Err(anyhow!("nenhum item na biblioteca"));
    }
    let mut rng = StdRng::seed_from_u64(seed as u64);
    Ok(items[rng.gen_range(0..items.len())].clone())
}

fn page_items(page: &serde_json::Value) -> (Vec<serde_json::Value>, u64) {
    let items = page
        .get("items")
        .and_then(|items| items.as_array())
        .cloned()
        .unwrap_or_default();
    let total = page
        .get("totalNumberOfItems")
        .and_then(|total| total.as_u64())
        .unwrap_or(0);
    (items, total)
}

async fn album_track_ids(client: &V1Client, album_id: i64) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = client.album_tracks(album_id, 100, offset).await?;
        let (items, total) = page_items(&page);
        for item in &items {
            if let Some(id) = item.get("id").and_then(|id| id.as_i64()) {
                ids.push(id);
            }
        }
        offset += items.len() as u32;
        if items.is_empty() || ids.len() as u64 >= total {
            break;
        }
    }
    Ok(ids)
}

async fn artist_track_ids(client: &V1Client, artist_id: i64) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = client.artist_top_tracks(artist_id, 100, offset).await?;
        let (items, total) = page_items(&page);
        for item in &items {
            if let Some(id) = item.get("id").and_then(|id| id.as_i64()) {
                ids.push(id);
            }
        }
        offset += items.len() as u32;
        if items.is_empty() || ids.len() as u64 >= total {
            break;
        }
    }
    Ok(ids)
}

async fn playlist_track_ids(client: &V1Client, uuid: &str) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = client.playlist_tracks(uuid, 100, offset).await?;
        let (items, total) = page_items(&page);
        for item in &items {
            if let Some(id) = item.get("id").and_then(|id| id.as_i64()) {
                ids.push(id);
            }
        }
        offset += items.len() as u32;
        if items.is_empty() || ids.len() as u64 >= total {
            break;
        }
    }
    Ok(ids)
}

fn print_search(results: &talune_api::SearchResults) {
    if let Some(top) = &results.top {
        println!("top: {} {} — {}", top.kind.label(), top.id, top.title);
    }
    print_section("tracks", &results.tracks, results.total_tracks);
    print_section("albums", &results.albums, results.total_albums);
    print_section("artists", &results.artists, results.total_artists);
    print_section("playlists", &results.playlists, results.total_playlists);
    if results.tracks.is_empty()
        && results.albums.is_empty()
        && results.artists.is_empty()
        && results.playlists.is_empty()
    {
        println!("nenhum resultado");
    }
}

fn print_suggestion(suggestion: &talune_api::Suggestion) {
    if suggestion.subtitle.is_empty() {
        println!(
            "  {:<8} {:>12}  {}",
            suggestion.kind.label(),
            suggestion.id,
            suggestion.title
        );
    } else {
        println!(
            "  {:<8} {:>12}  {} — {}",
            suggestion.kind.label(),
            suggestion.id,
            suggestion.title,
            suggestion.subtitle
        );
    }
}

fn print_section(name: &str, entries: &[talune_api::SearchEntry], total: u64) {
    if entries.is_empty() {
        return;
    }
    println!(
        "{name} ({}/{})",
        entries.len(),
        total.max(entries.len() as u64)
    );
    for entry in entries {
        if entry.subtitle.is_empty() {
            println!("  {:>12}  {}", entry.id, entry.title);
        } else {
            println!("  {:>12}  {} — {}", entry.id, entry.title, entry.subtitle);
        }
    }
}

fn print_track(json: &serde_json::Value) {
    let id = json.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let title = json.get("title").and_then(|v| v.as_str()).unwrap_or("?");
    let artist = json
        .get("artist")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let album = json
        .get("album")
        .and_then(|v| v.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let duration = json.get("duration").and_then(|v| v.as_i64()).unwrap_or(0);
    let modes = json
        .get("audioModes")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    println!("{id} · {title} — {artist}");
    println!("album: {album}");
    println!("duration: {duration}s");
    println!("audio modes: {modes}");
}

fn print_playback(info: &talune_api::PlaybackInfo) -> Result<()> {
    println!("track_id: {:?}", info.track_id);
    println!("audio_quality: {:?}", info.audio_quality);
    println!("audio_mode: {:?}", info.audio_mode);
    println!("asset_presentation: {:?}", info.asset_presentation);
    println!("manifest_mime: {:?}", info.manifest_mime_type);
    println!(
        "license_url: {}",
        info.license_url.as_deref().unwrap_or("(vazio)")
    );
    println!(
        "streaming_session_id: {}",
        info.streaming_session_id.as_deref().unwrap_or("(vazio)")
    );

    if info.is_dash() {
        let xml = String::from_utf8(info.manifest_bytes()?)?;
        let dash = talune_playback::dash::DashManifest::parse(&xml)?;
        println!("dash.codecs: {:?}", dash.codecs);
        println!("dash.sample_rate: {:?}", dash.sample_rate);
        println!("dash.segments: {}", dash.segment_count);
        return Ok(());
    }

    match info.bts() {
        Ok(bts) => {
            println!("bts.mime_type: {:?}", bts.mime_type);
            println!("bts.codecs: {:?}", bts.codecs);
            println!("bts.encrypted: {}", bts.encrypted());
            println!("bts.urls: {}", bts.urls.len());
            if let Some(url) = bts.urls.first() {
                let parsed = Url::parse(url)?;
                println!(
                    "primeira URL: {}://{}{}",
                    parsed.scheme(),
                    parsed.host_str().unwrap_or("?"),
                    parsed.path()
                );
            }
        }
        Err(error) => println!("manifest não é BTS: {error}"),
    }
    Ok(())
}

fn print_v2_search(json: &serde_json::Value) {
    if let Some(data) = json.get("data").and_then(|v| v.as_array()) {
        println!("searchResults: {}", data.len());
        for item in data {
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            println!("result id={id}");
            if let Some(rels) = item.get("relationships") {
                for key in ["tracks", "albums", "artists"] {
                    if let Some(list) = rels
                        .get(key)
                        .and_then(|v| v.get("data"))
                        .and_then(|v| v.as_array())
                    {
                        println!("  {key}: {}", list.len());
                        for rel in list.iter().take(5) {
                            println!(
                                "    {} {}",
                                rel.get("type").and_then(|v| v.as_str()).unwrap_or("?"),
                                rel.get("id").and_then(|v| v.as_str()).unwrap_or("?")
                            );
                        }
                    }
                }
            }
        }
    } else {
        println!("{}", serde_json::to_string_pretty(json).unwrap_or_default());
    }
    if let Some(included) = json.get("included").and_then(|v| v.as_array()) {
        println!("included: {}", included.len());
        for item in included.iter().take(10) {
            println!(
                "  {} {} {}",
                item.get("type").and_then(|v| v.as_str()).unwrap_or("?"),
                item.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                item.get("attributes")
                    .and_then(|v| v.get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
        }
    }
}

fn print_v2_manifest(manifest: &talune_api::v2::ManifestDocument) -> Result<()> {
    let attrs = &manifest.data.attributes;
    println!("manifest id: {}", manifest.data.id);
    println!("presentation: {:?}", attrs.track_presentation);
    println!("preview_reason: {:?}", attrs.preview_reason);
    println!("formats: {:?}", attrs.formats);
    println!("hash: {:?}", attrs.hash);
    match attrs.uri.as_deref() {
        Some(uri) => {
            let parsed = Url::parse(uri)?;
            println!(
                "uri: {}://{}{}",
                parsed.scheme(),
                parsed.host_str().unwrap_or("?"),
                parsed.path()
            );
        }
        None => println!("uri: (vazio)"),
    }
    match attrs.drm_data.as_ref() {
        Some(drm) => {
            println!("drm_system: {:?}", drm.drm_system);
            println!("drm_license: {:?}", drm.license_url);
            println!("drm_init_data: {}", drm.init_data.len());
        }
        None => println!("drm: ausente"),
    }
    Ok(())
}

async fn probe(url: &str) -> Result<()> {
    let client = reqwest::Client::new();
    let response = client
        .get(url)
        .header("Range", "bytes=0-4095")
        .send()
        .await
        .context("GET áudio")?;
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("?")
        .to_string();
    let content_range = response
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("?")
        .to_string();
    let bytes = response.bytes().await.context("ler bytes")?;
    println!(
        "probe: {status} · {content_type} · {content_range} · {} bytes",
        bytes.len()
    );
    if bytes.len() >= 4 {
        println!("magic: {:02x?}", &bytes[..4]);
    }
    Ok(())
}
