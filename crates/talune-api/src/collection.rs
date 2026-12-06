//! Pastas de playlists e "Save for Later", portados do crate `tidal` do
//! TIDALGPUI (`collection.rs` folders + `save_later.rs`): pastas via v2
//! `my-collection/playlists/folders`, save-later via OpenAPI
//! `userCollectionSaveForLaters/me/relationships/items`.

use crate::v1::{WritePayload, WriteTarget};
use anyhow::{anyhow, Result};
use reqwest::Method;
use serde_json::{json, Value};

const ROOT_FOLDER: &str = "root";
const FOLDERS_PAGE_LIMIT: u32 = 50;
const FOLDER_READS_CAP: u32 = 200;
const SAVE_LATER_PATH: &str = "userCollectionSaveForLaters/me/relationships/items";

/// Uma pasta de playlists da coleção (achatada, com a pasta-mãe).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistFolder {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub playlist_ids: Vec<String>,
}

/// O que pode ficar guardado para depois.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SaveKind {
    Album,
    Track,
    Artist,
    Playlist,
    Video,
}

impl SaveKind {
    pub fn api_type(self) -> &'static str {
        match self {
            Self::Album => "albums",
            Self::Track => "tracks",
            Self::Artist => "artists",
            Self::Playlist => "playlists",
            Self::Video => "videos",
        }
    }

    pub fn from_api_type(raw: &str) -> Option<Self> {
        Some(match raw {
            "albums" => Self::Album,
            "tracks" => Self::Track,
            "artists" => Self::Artist,
            "playlists" => Self::Playlist,
            "videos" => Self::Video,
            _ => return None,
        })
    }
}

/// Uma página do Save for Later: itens na ordem do TIDAL + próximo cursor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveLaterPage {
    pub items: Vec<(SaveKind, String)>,
    pub next: Option<String>,
}

fn id_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) if !id.trim().is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

impl crate::v1::V1Client {
    /// Todas as pastas da coleção, achatadas (raiz não é pasta).
    pub async fn playlist_folders(&self) -> Result<Vec<PlaylistFolder>> {
        let mut folders: Vec<PlaylistFolder> = Vec::new();
        let mut pending: Vec<String> = vec![ROOT_FOLDER.to_string()];
        let mut reads = 0;
        while let Some(folder_id) = pending.pop() {
            reads += 1;
            if reads > FOLDER_READS_CAP {
                break;
            }
            let mut cursor: Option<String> = None;
            loop {
                let mut query = vec![
                    ("folderId".to_string(), folder_id.clone()),
                    ("limit".to_string(), FOLDERS_PAGE_LIMIT.to_string()),
                    ("order".to_string(), "DATE".to_string()),
                    ("orderDirection".to_string(), "DESC".to_string()),
                ];
                if let Some(cursor) = &cursor {
                    query.push(("cursor".to_string(), cursor.clone()));
                }
                let query_refs: Vec<(&str, String)> =
                    query.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                let reply = self
                    .write_request(
                        WriteTarget::V2,
                        Method::GET,
                        "my-collection/playlists/folders",
                        &query_refs,
                        &[],
                        None,
                    )
                    .await?;
                if !(200..300).contains(&reply.status) {
                    return Err(anyhow!("{} em folders", reply.status));
                }
                let items = reply.body["items"].as_array().cloned().unwrap_or_default();
                // Playlists desta pasta (exceto na raiz, onde ficam soltas).
                if let Some(folder) = folders.iter_mut().find(|f| f.id == folder_id) {
                    for item in &items {
                        if item["itemType"]
                            .as_str()
                            .is_some_and(|k| k.eq_ignore_ascii_case("playlist"))
                        {
                            let data = item.get("data").unwrap_or(item);
                            if let Some(id) =
                                id_text(data.get("uuid")).or_else(|| id_text(data.get("id")))
                            {
                                if !folder.playlist_ids.contains(&id) {
                                    folder.playlist_ids.push(id);
                                }
                            }
                        }
                    }
                }
                for item in &items {
                    if !item["itemType"]
                        .as_str()
                        .is_some_and(|k| k.eq_ignore_ascii_case("folder"))
                    {
                        continue;
                    }
                    let data = item.get("data").unwrap_or(item);
                    let id = id_text(data.get("id"))
                        .or_else(|| id_text(item.get("id")))
                        .or_else(|| {
                            item.get("trn")
                                .or(data.get("trn"))
                                .and_then(Value::as_str)
                                .and_then(|trn| trn.rsplit(':').next())
                                .map(str::to_string)
                        });
                    let Some(id) = id.filter(|id| !id.is_empty()) else {
                        continue;
                    };
                    if folders.iter().any(|f| f.id == id) || pending.contains(&id) {
                        continue;
                    }
                    let name = data["name"]
                        .as_str()
                        .or(item["name"].as_str())
                        .unwrap_or_default()
                        .to_string();
                    let parent = (folder_id != ROOT_FOLDER).then(|| folder_id.clone());
                    pending.push(id.clone());
                    folders.push(PlaylistFolder {
                        id,
                        name,
                        parent,
                        playlist_ids: Vec::new(),
                    });
                }
                let next = reply.body["cursor"].as_str().map(str::to_string);
                match next {
                    Some(next) if Some(&next) != cursor.as_ref() => cursor = Some(next),
                    _ => break,
                }
            }
        }
        Ok(folders)
    }

    /// Cria uma pasta (na raiz quando `parent` é None).
    pub async fn folder_create(&self, name: &str, parent: Option<&str>) -> Result<()> {
        let reply = self
            .write_request(
                WriteTarget::V2,
                Method::PUT,
                "my-collection/playlists/folders/create-folder",
                &[
                    ("name", name.to_string()),
                    ("folderId", parent.unwrap_or(ROOT_FOLDER).to_string()),
                ],
                &[],
                None,
            )
            .await?;
        if (200..300).contains(&reply.status) {
            Ok(())
        } else {
            Err(anyhow!("{} em create-folder", reply.status))
        }
    }

    /// Move playlists para uma pasta (ou para a raiz quando None).
    pub async fn folder_move(&self, playlist_ids: &[String], folder: Option<&str>) -> Result<()> {
        let trns = playlist_ids
            .iter()
            .map(|id| format!("trn:playlist:{id}"))
            .collect::<Vec<_>>()
            .join(",");
        let reply = self
            .write_request(
                WriteTarget::V2,
                Method::PUT,
                "my-collection/playlists/folders/move",
                &[
                    ("folderId", folder.unwrap_or(ROOT_FOLDER).to_string()),
                    ("trns", trns),
                ],
                &[],
                None,
            )
            .await?;
        if (200..300).contains(&reply.status) {
            Ok(())
        } else {
            Err(anyhow!("{} em folders/move", reply.status))
        }
    }

    /// Apaga uma pasta; as playlists dela vão para a raiz antes.
    pub async fn folder_delete(&self, id: &str, playlist_ids: &[String]) -> Result<()> {
        if !playlist_ids.is_empty() {
            self.folder_move(playlist_ids, None).await?;
        }
        let reply = self
            .write_request(
                WriteTarget::V2,
                Method::DELETE,
                "my-collection/playlists/folders",
                &[("folderId", id.to_string())],
                &[],
                None,
            )
            .await?;
        if reply.status == 409 {
            return Err(anyhow!("pasta não vazia (subpasta dentro)"));
        }
        if (200..300).contains(&reply.status) {
            Ok(())
        } else {
            Err(anyhow!("{} em apagar pasta", reply.status))
        }
    }

    /// Uma página do Save for Later (cursor da anterior, quando houver).
    pub async fn save_later_page(&self, cursor: Option<&str>) -> Result<SaveLaterPage> {
        let mut query = vec![("include".to_string(), "items".to_string())];
        if let Some(cursor) = cursor {
            query.push(("page[cursor]".to_string(), cursor.to_string()));
        }
        let query_refs: Vec<(&str, String)> =
            query.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                Method::GET,
                SAVE_LATER_PATH,
                &query_refs,
                &[],
                None,
            )
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(anyhow!("{} em save-later", reply.status));
        }
        Ok(parse_save_later(&reply.body))
    }

    /// Guarda ou tira um item do Save for Later (tirar o que já saiu = feito).
    pub async fn save_later_set(&self, kind: SaveKind, id: &str, saved: bool) -> Result<()> {
        let body = json!({ "data": [{ "id": id, "type": kind.api_type() }] });
        let method = if saved { Method::POST } else { Method::DELETE };
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                method,
                SAVE_LATER_PATH,
                &[],
                &[],
                Some(WritePayload::Json(body)),
            )
            .await?;
        if (200..300).contains(&reply.status) || (!saved && reply.status == 404) {
            Ok(())
        } else {
            Err(anyhow!("{} em save-later set", reply.status))
        }
    }
}

fn parse_save_later(document: &Value) -> SaveLaterPage {
    let items = document["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let kind = SaveKind::from_api_type(entry["type"].as_str()?)?;
            Some((kind, id_text(entry.get("id"))?))
        })
        .collect();
    let next = document["links"]["next"]
        .as_str()
        .and_then(|link| {
            // O cursor vai na query do link (`page[cursor]=...`).
            link.split("page[cursor]=")
                .nth(1)
                .map(|rest| rest.split('&').next().unwrap_or(rest).to_string())
        })
        .or_else(|| document["meta"]["nextCursor"].as_str().map(str::to_string));
    SaveLaterPage { items, next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_kind_roundtrip() {
        for kind in [
            SaveKind::Album,
            SaveKind::Track,
            SaveKind::Artist,
            SaveKind::Playlist,
            SaveKind::Video,
        ] {
            assert_eq!(SaveKind::from_api_type(kind.api_type()), Some(kind));
        }
        assert_eq!(SaveKind::from_api_type("mixes"), None);
    }

    #[test]
    fn parse_save_later_reads_items_and_cursor() {
        let page = parse_save_later(&json!({
            "data": [
                { "id": "123", "type": "tracks" },
                { "id": 456, "type": "albums" },
                { "id": "x", "type": "mixes" }
            ],
            "links": { "next": "/items?page[cursor]=abc&x=1" }
        }));
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0], (SaveKind::Track, "123".to_string()));
        assert_eq!(page.next.as_deref(), Some("abc"));
    }
}
