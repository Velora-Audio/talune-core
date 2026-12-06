//! Dispatch dos métodos novos do wire 1.26 (playlist/favorites/folders)
//! e do save-later (fio antigo, fonte nova no core).

use base64::Engine;
use serde_json::{json, Value};
use talune_api::collection::SaveKind;
use talune_api::V1Client;
use talune_protocol::{
    error_codes, methods,
    payloads::{
        FavoritesChangeParams, FavoritesListParams, FolderCreateParams, FolderDeleteParams,
        FolderMoveParams, LibraryQueryResult, PlaylistCoverParams, PlaylistCreateParams,
        PlaylistDeleteParams, PlaylistTracksParams, PlaylistUpdateParams,
    },
    ProtocolError,
};

fn invalid(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::INVALID_REQUEST, message.to_string())
}

fn internal(error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, error.to_string())
}

fn parse<T: serde::de::DeserializeOwned>(params: &Value, what: &str) -> Result<T, ProtocolError> {
    serde_json::from_value(params.clone()).map_err(|_| invalid(what))
}

pub async fn playlist(
    client: &V1Client,
    method: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    match method {
        methods::PLAYLIST_CREATE => {
            let parsed: PlaylistCreateParams = parse(params, "playlist.create inválido")?;
            let (id, etag) = client
                .playlist_create(&parsed.name, parsed.description.as_deref(), false)
                .await
                .map_err(internal)?;
            Ok(json!({ "playlist_id": id, "etag": etag }))
        }
        methods::PLAYLIST_UPDATE => {
            let parsed: PlaylistUpdateParams = parse(params, "playlist.update inválido")?;
            client
                .playlist_update(
                    &parsed.playlist_id,
                    parsed.name.as_deref(),
                    parsed.description.as_deref(),
                    None,
                )
                .await
                .map_err(internal)?;
            Ok(json!({ "playlist_id": parsed.playlist_id, "etag": parsed.etag }))
        }
        methods::PLAYLIST_DELETE => {
            let parsed: PlaylistDeleteParams = parse(params, "playlist.delete inválido")?;
            client
                .playlist_delete(&parsed.playlist_id)
                .await
                .map_err(internal)?;
            Ok(json!({ "playlist_id": parsed.playlist_id, "deleted": true }))
        }
        methods::PLAYLIST_ADD | methods::PLAYLIST_REMOVE | methods::PLAYLIST_REORDER => {
            let parsed: PlaylistTracksParams = parse(params, "playlist tracks inválido")?;
            let version = match method {
                methods::PLAYLIST_ADD => {
                    client
                        .playlist_add_tracks(&parsed.playlist_id, &parsed.track_ids, None)
                        .await
                }
                methods::PLAYLIST_REMOVE => {
                    client
                        .playlist_remove_tracks(&parsed.playlist_id, &parsed.track_ids)
                        .await
                }
                _ => {
                    client
                        .playlist_reorder(&parsed.playlist_id, &parsed.track_ids)
                        .await
                }
            }
            .map_err(internal)?;
            Ok(json!({ "playlist_id": parsed.playlist_id, "etag": version.etag }))
        }
        methods::PLAYLIST_COVER => {
            let parsed: PlaylistCoverParams = parse(params, "playlist.cover inválido")?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(parsed.image_base64.as_bytes())
                .map_err(|_| invalid("image_base64 inválido"))?;
            client
                .playlist_set_cover(&parsed.playlist_id, &bytes)
                .await
                .map_err(internal)?;
            Ok(json!({ "playlist_id": parsed.playlist_id, "etag": parsed.etag }))
        }
        _ => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {method}"),
        )),
    }
}

pub async fn favorites(
    client: &V1Client,
    user: &str,
    method: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    match method {
        methods::FAVORITES_LIST => {
            let parsed: FavoritesListParams = parse(params, "favorites.list inválido")?;
            let limit = parsed.limit.unwrap_or(50);
            let offset = parsed.offset.unwrap_or(0);
            let raw = match parsed.kind.as_str() {
                "track" | "tracks" => client.favorite_tracks(user, limit, offset).await,
                "album" | "albums" => client.favorite_albums(user, limit, offset).await,
                "artist" | "artists" => client.favorite_artists(user, limit, offset).await,
                "playlist" | "playlists" => client.favorite_playlists(user, limit, offset).await,
                _ => return Err(invalid("kind de favorito desconhecido")),
            }
            .map_err(internal)?;
            let items = raw["items"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| favorite_item(&parsed.kind, item))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let total = raw["totalNumberOfItems"]
                .as_u64()
                .unwrap_or(items.len() as u64);
            let result = LibraryQueryResult { items, total };
            serde_json::to_value(result).map_err(|_| internal("favorites inválido"))
        }
        methods::FAVORITES_ADD | methods::FAVORITES_REMOVE => {
            let parsed: FavoritesChangeParams = parse(params, "favorites change inválido")?;
            let kind = singular_kind(&parsed.kind);
            let mut changed = 0u32;
            for id in &parsed.ids {
                let result = if method == methods::FAVORITES_ADD {
                    client.add_favorite(user, kind, id).await
                } else {
                    client.remove_favorite(user, kind, id).await
                };
                result
                    .map_err(|error| ProtocolError::new(error_codes::INTERNAL, error.message()))?;
                changed += 1;
            }
            Ok(json!({ "kind": parsed.kind, "changed": changed }))
        }
        _ => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {method}"),
        )),
    }
}

fn singular_kind(kind: &str) -> &str {
    match kind {
        "tracks" => "track",
        "albums" => "album",
        "artists" => "artist",
        "playlists" => "playlist",
        other => other,
    }
}

fn favorite_item(kind: &str, item: &Value) -> Option<talune_protocol::payloads::CatalogItem> {
    let id = match &item["id"] {
        Value::String(id) => id.clone(),
        Value::Number(id) => id.to_string(),
        _ => return None,
    };
    let title = item["title"]
        .as_str()
        .or_else(|| item["name"].as_str())
        .unwrap_or_default()
        .to_string();
    let mut catalog = talune_protocol::payloads::CatalogItem::new(singular_kind(kind), id, title);
    if let Some(artist) = item["artist"]["name"]
        .as_str()
        .or(item["artists"][0]["name"].as_str())
    {
        catalog.subtitle = Some(artist.to_string());
    }
    Some(catalog)
}

pub async fn folders(
    client: &V1Client,
    method: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    match method {
        methods::FOLDERS_LIST => {
            let folders = client.playlist_folders().await.map_err(internal)?;
            let folders: Vec<Value> = folders
                .into_iter()
                .map(|folder| {
                    json!({
                        "id": folder.id,
                        "name": folder.name,
                        "playlist_ids": folder.playlist_ids,
                    })
                })
                .collect();
            Ok(json!({ "folders": folders }))
        }
        methods::FOLDERS_CREATE => {
            let parsed: FolderCreateParams = parse(params, "folders.create inválido")?;
            client
                .folder_create(&parsed.name, None)
                .await
                .map_err(internal)?;
            Ok(json!({ "folder": { "id": "", "name": parsed.name, "playlist_ids": [] } }))
        }
        methods::FOLDERS_DELETE => {
            let parsed: FolderDeleteParams = parse(params, "folders.delete inválido")?;
            client
                .folder_delete(&parsed.folder_id, &[])
                .await
                .map_err(internal)?;
            Ok(json!({ "folder_id": parsed.folder_id, "deleted": true }))
        }
        methods::FOLDERS_MOVE => {
            let parsed: FolderMoveParams = parse(params, "folders.move inválido")?;
            client
                .folder_move(
                    std::slice::from_ref(&parsed.playlist_id),
                    parsed.folder_id.as_deref(),
                )
                .await
                .map_err(internal)?;
            Ok(json!({ "playlist_id": parsed.playlist_id, "folder_id": parsed.folder_id }))
        }
        _ => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {method}"),
        )),
    }
}

pub async fn account(client: &V1Client) -> Result<Value, ProtocolError> {
    let me = client.account_me().await.map_err(internal)?;
    let subscription = client.account_subscription().await.ok();
    Ok(json!({
        "user_id": me.id,
        "display_name": me.name,
        "email": me.email,
        "country": me.country_code,
        "subscription": subscription.map(|sub| json!({
            "tier": sub.kind,
            "expires_at": null,
            "valid_until": sub.valid_until,
            "status": sub.status,
            "highest_quality": sub.highest_quality,
        })),
    }))
}

pub async fn activity(
    client: &V1Client,
    method: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    match method {
        methods::ACTIVITY_TIMELINE => {
            let months = client.activity_timeline().await.map_err(internal)?;
            let entries: Vec<Value> = months
                .iter()
                .map(|month| {
                    json!({
                        "month": format!("{}-{:02}", month.year, month.month),
                        "kind": "month",
                        "ids": [],
                    })
                })
                .collect();
            Ok(json!({ "entries": entries, "total": entries.len() }))
        }
        methods::ACTIVITY_TOP_ARTISTS => {
            let period = params["period"]
                .as_str()
                .ok_or_else(|| invalid("period ausente (AAAA-MM)"))?;
            let (year, month) = period
                .split_once('-')
                .and_then(|(y, m)| Some((y.parse::<i32>().ok()?, m.parse::<u32>().ok()?)))
                .ok_or_else(|| invalid("period inválido (AAAA-MM)"))?;
            let report = client
                .activity_top_artists(talune_api::activity::ActivityMonth { year, month })
                .await
                .map_err(internal)?;
            let artists: Vec<Value> = report
                .artists
                .iter()
                .map(|artist| {
                    let mut item = talune_protocol::payloads::CatalogItem::new(
                        talune_protocol::item_types::ARTIST,
                        artist.id.to_string(),
                        artist.name.clone(),
                    );
                    item.image_id = artist.picture.clone().or(artist.cover.clone());
                    serde_json::to_value(item).unwrap_or(Value::Null)
                })
                .collect();
            Ok(json!({ "artists": artists, "period": period }))
        }
        _ => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {method}"),
        )),
    }
}

pub async fn uploads(
    client: &V1Client,
    method: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    match method {
        methods::UPLOADS_LIST => {
            let cursor = params["cursor"].as_str();
            let page = client.upload_releases(cursor).await.map_err(internal)?;
            let items: Vec<Value> = page
                .items
                .iter()
                .map(|release| {
                    json!({
                        "id": release.id,
                        "title": release.title,
                        "artist_name": release.artist_name,
                        "public": release.public,
                        "tracks": release.tracks,
                    })
                })
                .collect();
            Ok(json!({ "items": items, "next": page.next }))
        }
        methods::UPLOADS_CREATE_RELEASE => {
            let title = params["title"]
                .as_str()
                .ok_or_else(|| invalid("title ausente"))?;
            let artist = params["artist_id"]
                .as_str()
                .ok_or_else(|| invalid("artist_id ausente"))?;
            let id = client
                .upload_create_release(title, artist)
                .await
                .map_err(internal)?;
            Ok(json!({ "id": id }))
        }
        methods::UPLOADS_CREATE_TRACK => {
            let title = params["title"]
                .as_str()
                .ok_or_else(|| invalid("title ausente"))?;
            let release = params["release_id"]
                .as_str()
                .ok_or_else(|| invalid("release_id ausente"))?;
            let artist = params["artist_id"]
                .as_str()
                .ok_or_else(|| invalid("artist_id ausente"))?;
            let id = client
                .upload_create_track(title, release, artist)
                .await
                .map_err(internal)?;
            Ok(json!({ "id": id }))
        }
        methods::UPLOADS_DELETE_TRACK => {
            let id = params["id"].as_str().ok_or_else(|| invalid("id ausente"))?;
            client.upload_delete_track(id).await.map_err(internal)?;
            Ok(json!({ "id": id, "deleted": true }))
        }
        methods::UPLOADS_DELETE_RELEASE => {
            let id = params["id"].as_str().ok_or_else(|| invalid("id ausente"))?;
            client.upload_delete_release(id).await.map_err(internal)?;
            Ok(json!({ "id": id, "deleted": true }))
        }
        _ => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {method}"),
        )),
    }
}

pub async fn save_later(
    client: &V1Client,
    method: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    match method {
        methods::COLLECTION_SAVE_LATER => {
            let cursor = params["cursor"].as_str();
            let page = client.save_later_page(cursor).await.map_err(internal)?;
            let items: Vec<Value> = page
                .items
                .iter()
                .map(|(kind, id)| json!({ "kind": kind.api_type(), "id": id }))
                .collect();
            Ok(json!({ "items": items, "next": page.next }))
        }
        methods::COLLECTION_SAVE_LATER_ADD | methods::COLLECTION_SAVE_LATER_REMOVE => {
            let kind_raw = params["kind"]
                .as_str()
                .ok_or_else(|| invalid("kind ausente"))?;
            let kind = SaveKind::from_api_type(kind_raw)
                .ok_or_else(|| invalid("kind de save-later desconhecido"))?;
            let id = params["id"].as_str().ok_or_else(|| invalid("id ausente"))?;
            client
                .save_later_set(kind, id, method == methods::COLLECTION_SAVE_LATER_ADD)
                .await
                .map_err(internal)?;
            Ok(json!({}))
        }
        _ => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {method}"),
        )),
    }
}
