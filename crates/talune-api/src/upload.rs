//! Upload próprio (TIDAL Upload): lançar singles e faixas pela conta via
//! OpenAPI (artists/albums/tracks/trackSourceFiles). Portado do crate
//! `tidal` do TIDALGPUI (`upload.rs` + `dto/upload.rs`). O arquivo é
//! anunciado por MD5 e enviado ao link assinado, sem token.

use crate::v1::{WritePayload, WriteTarget};
use anyhow::{anyhow, Result};
use reqwest::Method;
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_UPLOAD_BYTES: u64 = 5 * 1024 * 1024 * 1024;
const PAGE_CAP: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadFile {
    pub path: PathBuf,
    pub size: u64,
    pub md5_hex: String,
    pub content_type: &'static str,
}

#[derive(Clone, PartialEq, Eq)]
pub struct UploadLink {
    pub href: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
}

impl std::fmt::Debug for UploadLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadLink")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadArtist {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadRelease {
    pub id: String,
    pub title: String,
    pub artist_name: String,
    pub cover: Option<String>,
    pub public: bool,
    pub tracks: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadReleasePage {
    pub items: Vec<UploadRelease>,
    pub next: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileState {
    #[default]
    Preparing,
    Scanning,
    Ready,
    Flagged,
    Failed,
}

impl FileState {
    pub fn received(self) -> bool {
        matches!(self, Self::Scanning | Self::Ready | Self::Flagged)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadTrack {
    pub id: String,
    pub title: String,
    pub file: FileState,
}

pub fn upload_content_type(path: &Path) -> Result<&'static str> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| anyhow!("formato de arquivo não aceito"))?;
    Ok(match extension.as_str() {
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "aif" | "aiff" => "audio/aiff",
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" | "aac" => "audio/mp4",
        "ogg" => "audio/ogg",
        _ => return Err(anyhow!("formato de arquivo não aceito")),
    })
}

pub fn check_upload_file(path: &Path, size: u64) -> Result<&'static str> {
    let content_type = upload_content_type(path)?;
    if size == 0 {
        return Err(anyhow!("o arquivo está vazio"));
    }
    if size > MAX_UPLOAD_BYTES {
        return Err(anyhow!("o arquivo passa de 5 GB"));
    }
    Ok(content_type)
}

/// Confere o arquivo (tipo, tamanho) e calcula o MD5 do conteúdo inteiro.
pub fn inspect_upload_file(path: &Path) -> Result<UploadFile> {
    let metadata =
        std::fs::metadata(path).map_err(|_| anyhow!("não foi possível ler o arquivo"))?;
    if !metadata.is_file() {
        return Err(anyhow!("não foi possível ler o arquivo"));
    }
    let content_type = check_upload_file(path, metadata.len())?;
    let mut source =
        std::fs::File::open(path).map_err(|_| anyhow!("não foi possível ler o arquivo"))?;
    // MD5 manual (RFC 1321), sem crate nova na árvore do talune-api.
    let mut size = 0u64;
    let mut md5 = md5::Context::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|_| anyhow!("não foi possível ler o arquivo"))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        md5.consume(&buffer[..read]);
    }
    if size != metadata.len() {
        return Err(anyhow!("o arquivo mudou durante a leitura"));
    }
    Ok(UploadFile {
        path: path.to_path_buf(),
        size,
        md5_hex: format!("{:x}", md5.compute()),
        content_type,
    })
}

pub(crate) fn file_state(source: Option<&Value>) -> FileState {
    let Some(source) = source else {
        return FileState::Preparing;
    };
    let status = &source["attributes"]["status"];
    let technical = status["technicalFileStatus"].as_str().unwrap_or("");
    let moderation = status["moderationFileStatus"].as_str().unwrap_or("");
    if matches!(technical, "ERROR" | "DELETED") {
        FileState::Failed
    } else if matches!(moderation, "FLAGGED" | "TAKEN_DOWN") {
        FileState::Flagged
    } else if technical != "OK" {
        FileState::Preparing
    } else if matches!(moderation, "NOT_MODERATED" | "SCANNING") {
        FileState::Scanning
    } else {
        FileState::Ready
    }
}

fn id_of(entry: &Value) -> Option<String> {
    match &entry["id"] {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

fn entries(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn included<'a>(document: &'a Value, kind: &str, id: &str) -> Option<&'a Value> {
    entries(&document["included"])
        .find(|entry| entry["type"].as_str() == Some(kind) && id_of(entry).as_deref() == Some(id))
}

fn next_cursor(document: &Value) -> Option<String> {
    document["links"]["meta"]["nextCursor"]
        .as_str()
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_string)
}

fn path_id(id: &str) -> Result<&str> {
    let plain = !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if plain {
        Ok(id)
    } else {
        Err(anyhow!("um id do upload ilegível"))
    }
}

impl crate::v1::V1Client {
    async fn openapi_get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let reply = self
            .write_request(WriteTarget::OpenApi, Method::GET, path, query, &[], None)
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(anyhow!("{} em {path}", reply.status));
        }
        Ok(reply.body)
    }

    async fn openapi_create(&self, path: &str, body: Value) -> Result<(String, Value)> {
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                Method::POST,
                path,
                &[],
                &[],
                Some(WritePayload::Json(body)),
            )
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(anyhow!("{} em criar {path}", reply.status));
        }
        let id = id_of(&reply.body["data"]).ok_or_else(|| anyhow!("o TIDAL respondeu sem id"))?;
        Ok((id, reply.body))
    }

    /// O artista da conta; `None` quando ela ainda não tem.
    pub async fn upload_artist(&self) -> Result<Option<UploadArtist>> {
        let document = self
            .openapi_get("artists", &[("filter[owners.id]", "me".to_string())])
            .await?;
        let Some(entry) = entries(&document["data"]).next() else {
            return Ok(None);
        };
        Ok(id_of(entry).map(|id| UploadArtist {
            id,
            name: entry["attributes"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        }))
    }

    /// Uma página dos lançamentos da conta (cursor da anterior).
    pub async fn upload_releases(&self, cursor: Option<&str>) -> Result<UploadReleasePage> {
        let user = self
            .session_user_id()
            .ok_or_else(|| anyhow!("sessão necessária"))?;
        let mut query = vec![
            ("filter[owners.id]".to_string(), user),
            ("include".to_string(), "artists,coverArt".to_string()),
            ("sort".to_string(), "-createdAt".to_string()),
        ];
        if let Some(cursor) = cursor {
            query.push(("page[cursor]".to_string(), cursor.to_string()));
        }
        let query_refs: Vec<(&str, String)> =
            query.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let document = self.openapi_get("albums", &query_refs).await?;
        let items = entries(&document["data"])
            .filter_map(|entry| {
                let attributes = &entry["attributes"];
                let artist_name = related(&document, entry, "artists")
                    .map(|artist| {
                        artist["attributes"]["name"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string()
                    })
                    .unwrap_or_default();
                let cover = related(&document, entry, "coverArt").and_then(|artwork| {
                    entries(&artwork["attributes"]["files"])
                        .filter_map(|file| {
                            let width = file["meta"]["width"].as_u64().unwrap_or(0);
                            Some((width.abs_diff(640), file["href"].as_str()?))
                        })
                        .min_by_key(|(distance, _)| *distance)
                        .map(|(_, href)| href.to_string())
                });
                Some(UploadRelease {
                    id: id_of(entry)?,
                    title: attributes["title"].as_str().unwrap_or_default().to_string(),
                    artist_name,
                    cover,
                    public: attributes["accessType"].as_str() == Some("PUBLIC"),
                    tracks: attributes["numberOfItems"].as_u64().unwrap_or(0) as u32,
                })
            })
            .collect();
        Ok(UploadReleasePage {
            items,
            next: next_cursor(&document),
        })
    }

    /// As faixas de um lançamento, com o estado dos arquivos.
    pub async fn upload_tracks(&self, release: &str) -> Result<Vec<UploadTrack>> {
        let path = format!("albums/{}/relationships/items", path_id(release)?);
        let mut tracks = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..PAGE_CAP {
            let mut query = vec![("include".to_string(), "items,items.sourceFile".to_string())];
            if let Some(cursor) = &cursor {
                query.push(("page[cursor]".to_string(), cursor.clone()));
            }
            let query_refs: Vec<(&str, String)> =
                query.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            let document = self.openapi_get(&path, &query_refs).await?;
            let page: Vec<UploadTrack> = entries(&document["data"])
                .filter(|entry| entry["type"].as_str() == Some("tracks"))
                .filter_map(|entry| {
                    let id = id_of(entry)?;
                    let track = included(&document, "tracks", &id);
                    let source = track
                        .and_then(|track| id_of(&track["relationships"]["sourceFile"]["data"]))
                        .and_then(|source| included(&document, "trackSourceFiles", &source));
                    Some(UploadTrack {
                        id,
                        title: track
                            .map(|track| {
                                track["attributes"]["title"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_string()
                            })
                            .unwrap_or_default(),
                        file: file_state(source),
                    })
                })
                .collect();
            let empty = page.is_empty();
            tracks.extend(page);
            match next_cursor(&document) {
                Some(next) if !empty && Some(&next) != cursor.as_ref() => cursor = Some(next),
                _ => break,
            }
        }
        Ok(tracks)
    }

    /// Um single novo sob o artista da conta; devolve o id.
    pub async fn upload_create_release(&self, title: &str, artist: &str) -> Result<String> {
        let body = json!({"data": {
            "type": "albums",
            "attributes": {"albumType": "SINGLE", "title": title},
            "relationships": {"artists": {"data": [{"id": artist, "type": "artists"}]}},
        }});
        Ok(self.openapi_create("albums", body).await?.0)
    }

    /// Uma faixa nova (só por link) no lançamento; devolve o id.
    pub async fn upload_create_track(
        &self,
        title: &str,
        release: &str,
        artist: &str,
    ) -> Result<String> {
        let body = json!({"data": {
            "type": "tracks",
            "attributes": {"accessType": "UNLISTED", "title": title},
            "relationships": {
                "albums": {"data": [{"id": release, "type": "albums"}]},
                "artists": {"data": [{"id": artist, "type": "artists"}]},
            },
        }});
        Ok(self.openapi_create("tracks", body).await?.0)
    }

    /// Anuncia o arquivo da faixa; devolve para onde mandá-lo.
    pub async fn upload_create_source(&self, track: &str, file: &UploadFile) -> Result<UploadLink> {
        let body = json!({"data": {
            "type": "trackSourceFiles",
            "attributes": {"md5Hash": file.md5_hex, "size": file.size},
            "relationships": {"track": {"data": {"id": track, "type": "tracks"}}},
        }});
        let (_, document) = self.openapi_create("trackSourceFiles", body).await?;
        let attributes = &document["data"]["attributes"];
        let link = &attributes["uploadLink"];
        let href = link["href"]
            .as_str()
            .filter(|href| !href.is_empty())
            .ok_or_else(|| anyhow!("o TIDAL não mandou o link de upload"))?
            .to_string();
        let headers = link["meta"]["headers"]
            .as_object()
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        Ok(UploadLink {
            href,
            method: link["meta"]["method"].as_str().unwrap_or("PUT").to_string(),
            headers,
        })
    }

    /// Manda os bytes do arquivo ao link assinado (sem token). O arquivo
    /// inteiro vai em memória: teto de 5 GB, uso típico é faixa única.
    pub async fn upload_put_file(&self, link: &UploadLink, file: &UploadFile) -> Result<()> {
        let bytes =
            std::fs::read(&file.path).map_err(|_| anyhow!("não foi possível ler o arquivo"))?;
        if bytes.len() as u64 != file.size {
            return Err(anyhow!("o arquivo mudou durante o envio"));
        }
        self.put_signed(
            &link.href,
            &link.method,
            &link.headers,
            file.content_type,
            &bytes,
        )
        .await
    }

    /// Apaga uma faixa enviada (a que já sumiu conta como apagada).
    pub async fn upload_delete_track(&self, track: &str) -> Result<()> {
        self.upload_delete(&format!("tracks/{}", path_id(track)?))
            .await
    }

    /// Apaga um lançamento enviado.
    pub async fn upload_delete_release(&self, release: &str) -> Result<()> {
        self.upload_delete(&format!("albums/{}", path_id(release)?))
            .await
    }

    async fn upload_delete(&self, path: &str) -> Result<()> {
        let reply = self
            .write_request(WriteTarget::OpenApi, Method::DELETE, path, &[], &[], None)
            .await?;
        if (200..300).contains(&reply.status) || reply.status == 404 {
            Ok(())
        } else {
            Err(anyhow!("{} em apagar upload", reply.status))
        }
    }
}

fn related<'a>(document: &'a Value, entry: &Value, relation: &str) -> Option<&'a Value> {
    let data = entry["relationships"][relation]["data"].as_array()?;
    let first = data.first()?;
    let id = id_of(first)?;
    let kind = first["type"].as_str()?;
    included(document, kind, &id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_da_crate_confere() {
        assert_eq!(
            format!("{:x}", md5::compute(b"abc")),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            format!("{:x}", md5::compute(b"")),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
    }

    #[test]
    fn content_type_por_extensao() {
        assert_eq!(
            upload_content_type(Path::new("a.flac")).unwrap(),
            "audio/flac"
        );
        assert!(upload_content_type(Path::new("a.txt")).is_err());
    }

    #[test]
    fn file_state_por_status() {
        let ready = serde_json::json!({"attributes": {"status": {"technicalFileStatus": "OK", "moderationFileStatus": "APPROVED"}}});
        assert_eq!(file_state(Some(&ready)), FileState::Ready);
        assert_eq!(file_state(None), FileState::Preparing);
    }
}
