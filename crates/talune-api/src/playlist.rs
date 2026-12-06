//! Edição de playlists com ETag, portada do crate `tidal` do TIDALGPUI
//! (`playlist_edit.rs`): toda mutação de itens lê um ETag fresco e o manda
//! em `If-None-Match`; um 412 repete a edição UMA vez com ETag novo.
//! A remoção é posicional (do índice mais alto para o mais baixo, em
//! chunks de 50); a capa passa pela preparação limitada e pelo upload
//! assinado do OpenAPI.

use crate::v1::{WritePayload, WriteReply, WriteTarget};
use anyhow::{anyhow, Result};
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Cursor;

const ITEMS_LIMIT: u32 = 100;
const REMOVE_CHUNK: usize = 50;
const MAX_PAYLOAD: usize = 256_000;
const MAX_FILE: usize = 20 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_ALLOC: u64 = 128 * 1024 * 1024;
const COVER_MAX_SIDE: u32 = 640;

/// A versão atual de uma playlist: ETag + número de itens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistEtag {
    pub etag: String,
    pub length: u32,
}

struct EditCall {
    method: Method,
    path: String,
    query: Vec<(String, String)>,
    form: Vec<(String, String)>,
}

fn ensure_ok(reply: &WriteReply, what: &str) -> Result<()> {
    if (200..300).contains(&reply.status) {
        return Ok(());
    }
    Err(anyhow!("{} em {}: {}", reply.status, what, reply.raw))
}

impl crate::v1::V1Client {
    /// ETag fresco + total de itens (`playlists/{id}/items?limit=1`), com
    /// fallback para `playlists/{id}` quando o v1 quebra (playlist com vídeo).
    pub async fn playlist_etag(&self, id: &str) -> Result<PlaylistEtag> {
        let reply = self
            .write_request(
                WriteTarget::V1,
                Method::GET,
                &format!("playlists/{id}/items"),
                &[
                    ("limit", "1".to_string()),
                    ("offset", "0".to_string()),
                    ("order", "INDEX".to_string()),
                    ("orderDirection", "ASC".to_string()),
                ],
                &[],
                None,
            )
            .await?;
        if (200..300).contains(&reply.status) {
            let etag = reply
                .etag
                .ok_or_else(|| anyhow!("o TIDAL não mandou o ETag da playlist"))?;
            let length = reply.body["totalNumberOfItems"].as_u64().unwrap_or(0) as u32;
            return Ok(PlaylistEtag { etag, length });
        }
        if reply.status >= 500 {
            let fallback = self
                .write_request(
                    WriteTarget::V1,
                    Method::GET,
                    &format!("playlists/{id}"),
                    &[],
                    &[],
                    None,
                )
                .await?;
            ensure_ok(&fallback, "playlists/{id}")?;
            let etag = fallback
                .etag
                .ok_or_else(|| anyhow!("o TIDAL não mandou o ETag da playlist"))?;
            let tracks = fallback.body["numberOfTracks"].as_u64().unwrap_or(0);
            let videos = fallback.body["numberOfVideos"].as_u64().unwrap_or(0);
            return Ok(PlaylistEtag {
                etag,
                length: (tracks + videos) as u32,
            });
        }
        Err(anyhow!("{} em playlists/{id}/items", reply.status))
    }

    async fn playlist_edit(
        &self,
        id: &str,
        make: impl Fn(&PlaylistEtag) -> EditCall,
    ) -> Result<()> {
        let version = self.playlist_etag(id).await?;
        let call = make(&version);
        match self.send_edit(&version, &call).await {
            Err(error) if error.to_string().starts_with("412") => {
                let version = self.playlist_etag(id).await?;
                let call = make(&version);
                self.send_edit(&version, &call).await
            }
            other => other,
        }
    }

    async fn send_edit(&self, version: &PlaylistEtag, call: &EditCall) -> Result<()> {
        let query: Vec<(&str, String)> = call
            .query
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        let payload = if call.form.is_empty() {
            None
        } else {
            Some(WritePayload::Form(call.form.clone()))
        };
        let reply = self
            .write_request(
                WriteTarget::V1,
                call.method.clone(),
                &call.path,
                &query,
                &[("If-None-Match", version.etag.clone())],
                payload,
            )
            .await?;
        if reply.status == 412 {
            return Err(anyhow!("412"));
        }
        ensure_ok(&reply, &call.path)
    }

    /// Adiciona faixas no fim (ou em `to_index`); devolve a nova versão.
    pub async fn playlist_add_tracks(
        &self,
        id: &str,
        track_ids: &[i64],
        to_index: Option<u32>,
    ) -> Result<PlaylistEtag> {
        if track_ids.is_empty() {
            return self.playlist_etag(id).await;
        }
        let joined = track_ids
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let path = format!("playlists/{id}/items");
        self.playlist_edit(id, |version| EditCall {
            method: Method::POST,
            path: path.clone(),
            query: Vec::new(),
            form: vec![
                ("trackIds".to_string(), joined.clone()),
                (
                    "toIndex".to_string(),
                    to_index.unwrap_or(version.length).to_string(),
                ),
                ("onArtifactNotFound".to_string(), "SKIP".to_string()),
                ("onDupes".to_string(), "ADD".to_string()),
            ],
        })
        .await?;
        self.playlist_etag(id).await
    }

    /// Posições atuais de cada ocorrência das faixas pedidas (vídeo ocupa
    /// a posição e fica como slot vazio).
    pub async fn playlist_positions_of(&self, id: &str, track_ids: &[i64]) -> Result<Vec<u32>> {
        let wanted: std::collections::HashSet<i64> = track_ids.iter().copied().collect();
        let mut positions = Vec::new();
        let mut offset = 0u32;
        loop {
            let reply = self
                .write_request(
                    WriteTarget::V1,
                    Method::GET,
                    &format!("playlists/{id}/items"),
                    &[
                        ("offset", offset.to_string()),
                        ("limit", ITEMS_LIMIT.to_string()),
                        ("order", "INDEX".to_string()),
                        ("orderDirection", "ASC".to_string()),
                    ],
                    &[],
                    None,
                )
                .await?;
            ensure_ok(&reply, "playlists items")?;
            let items = reply.body["items"].as_array().cloned().unwrap_or_default();
            let base = reply.body["offset"].as_u64().unwrap_or(offset as u64) as u32;
            for (slot, entry) in items.iter().enumerate() {
                let kind = entry["type"].as_str().unwrap_or("track");
                if kind.eq_ignore_ascii_case("track") {
                    if let Some(track_id) = entry["item"]["id"].as_i64() {
                        if wanted.contains(&track_id) {
                            positions.push(base + slot as u32);
                        }
                    }
                }
            }
            let total = reply.body["totalNumberOfItems"].as_u64().unwrap_or(0);
            let next = base.saturating_add(ITEMS_LIMIT);
            if items.is_empty() || u64::from(next) >= total {
                break;
            }
            offset = next;
        }
        Ok(positions)
    }

    /// Remove as faixas pedidas (todas as ocorrências), por posição.
    pub async fn playlist_remove_tracks(
        &self,
        id: &str,
        track_ids: &[i64],
    ) -> Result<PlaylistEtag> {
        let mut positions = self.playlist_positions_of(id, track_ids).await?;
        positions.sort_unstable_by(|a, b| b.cmp(a));
        positions.dedup();
        for chunk in positions.chunks(REMOVE_CHUNK) {
            let list = chunk
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let path = format!("playlists/{id}/items/{list}");
            let query = vec![
                ("order".to_string(), "INDEX".to_string()),
                ("orderDirection".to_string(), "ASC".to_string()),
            ];
            self.playlist_edit(id, |_version| EditCall {
                method: Method::DELETE,
                path: path.clone(),
                query: query.clone(),
                form: Vec::new(),
            })
            .await?;
        }
        self.playlist_etag(id).await
    }

    /// Reordena para a ordem exata de `track_ids`, por movimentos
    /// posicionais (um item por vez, do alvo mais cedo para o mais tarde).
    pub async fn playlist_reorder(&self, id: &str, track_ids: &[i64]) -> Result<PlaylistEtag> {
        // Ordem atual completa (ids por posição; vídeo vira None).
        let mut current: Vec<Option<i64>> = Vec::new();
        let mut offset = 0u32;
        loop {
            let reply = self
                .write_request(
                    WriteTarget::V1,
                    Method::GET,
                    &format!("playlists/{id}/items"),
                    &[
                        ("offset", offset.to_string()),
                        ("limit", ITEMS_LIMIT.to_string()),
                        ("order", "INDEX".to_string()),
                        ("orderDirection", "ASC".to_string()),
                    ],
                    &[],
                    None,
                )
                .await?;
            ensure_ok(&reply, "playlists items")?;
            let items = reply.body["items"].as_array().cloned().unwrap_or_default();
            for entry in &items {
                let kind = entry["type"].as_str().unwrap_or("track");
                current.push(if kind.eq_ignore_ascii_case("track") {
                    entry["item"]["id"].as_i64()
                } else {
                    None
                });
            }
            let total = reply.body["totalNumberOfItems"].as_u64().unwrap_or(0);
            let next = offset.saturating_add(ITEMS_LIMIT);
            if items.is_empty() || u64::from(next) >= total {
                break;
            }
            offset = next;
        }
        for (target_index, wanted) in track_ids.iter().copied().enumerate() {
            if current.get(target_index).copied().flatten() == Some(wanted) {
                continue;
            }
            let Some(found) = current
                .iter()
                .skip(target_index + 1)
                .position(|item| *item == Some(wanted))
                .map(|pos| pos + target_index + 1)
            else {
                return Err(anyhow!("faixa {wanted} não está na playlist"));
            };
            let path = format!("playlists/{id}/items/{found}");
            self.playlist_edit(id, |_version| EditCall {
                method: Method::POST,
                path: path.clone(),
                query: Vec::new(),
                form: vec![("toIndex".to_string(), target_index.to_string())],
            })
            .await?;
            let moved = current.remove(found);
            current.insert(target_index, moved);
        }
        self.playlist_etag(id).await
    }

    /// Cria uma playlist (OpenAPI JSON:API); devolve id + ETag da versão nova.
    pub async fn playlist_create(
        &self,
        name: &str,
        description: Option<&str>,
        public: bool,
    ) -> Result<(String, String)> {
        let mut attributes = json!({ "name": name, "accessType": access_type(public) });
        if let Some(description) = description.filter(|text| !text.is_empty()) {
            attributes["description"] = description.into();
        }
        let body = json!({ "data": { "type": "playlists", "attributes": attributes } });
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                Method::POST,
                "playlists",
                &[],
                &[],
                Some(WritePayload::Json(body)),
            )
            .await?;
        ensure_ok(&reply, "criar playlist")?;
        let id = reply.body["data"]["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| anyhow!("o TIDAL não mandou o id da playlist"))?
            .to_string();
        let version = self.playlist_etag(&id).await?;
        Ok((id, version.etag))
    }

    /// Edita nome/descrição/visibilidade (PATCH OpenAPI). Campo None fica.
    pub async fn playlist_update(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
        public: Option<bool>,
    ) -> Result<()> {
        let mut attributes = serde_json::Map::new();
        if let Some(name) = name {
            attributes.insert("name".into(), name.into());
        }
        if let Some(description) = description {
            attributes.insert("description".into(), description.into());
        }
        if let Some(public) = public {
            attributes.insert("accessType".into(), access_type(public).into());
        }
        if attributes.is_empty() {
            return Ok(());
        }
        let body = json!({ "data": { "id": id, "type": "playlists", "attributes": attributes } });
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                Method::PATCH,
                &format!("playlists/{id}"),
                &[],
                &[],
                Some(WritePayload::Json(body)),
            )
            .await?;
        ensure_ok(&reply, "editar playlist")
    }

    /// Apaga a playlist própria, com ETag fresco e um retry em 412.
    pub async fn playlist_delete(&self, id: &str) -> Result<()> {
        let path = format!("playlists/{id}");
        self.playlist_edit(id, |_version| EditCall {
            method: Method::DELETE,
            path: path.clone(),
            query: Vec::new(),
            form: Vec::new(),
        })
        .await
    }

    /// Capa custom: prepara a imagem, anuncia o artwork, sobe os bytes ao
    /// link assinado e ata o artwork à playlist.
    pub async fn playlist_set_cover(&self, id: &str, image: &[u8]) -> Result<()> {
        let cover = prepare_cover(image)?;
        let md5_hex = format!("{:x}", md5::compute(&cover.jpeg));
        // Anuncia o artwork (POST artworks) e lê id + link assinado.
        let body = json!({
            "data": {
                "type": "artworks",
                "attributes": {
                    "mediaType": "IMAGE",
                    "sourceFile": { "md5Hash": md5_hex, "size": cover.jpeg.len() }
                }
            }
        });
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                Method::POST,
                "artworks",
                &[],
                &[],
                Some(WritePayload::Json(body)),
            )
            .await?;
        ensure_ok(&reply, "anunciar artwork")?;
        let artwork = parse_artwork(&reply.body)?;
        self.put_signed(
            &artwork.href,
            &artwork.method,
            &artwork.headers,
            "image/jpeg",
            &cover.jpeg,
        )
        .await?;
        let body = json!({ "data": [{ "id": artwork.id, "type": "artworks" }] });
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                Method::PATCH,
                &format!("playlists/{id}/relationships/coverArt"),
                &[],
                &[],
                Some(WritePayload::Json(body)),
            )
            .await?;
        ensure_ok(&reply, "atar capa à playlist")
    }
}

fn access_type(public: bool) -> &'static str {
    if public {
        "PUBLIC"
    } else {
        "UNLISTED"
    }
}

/// O artwork anunciado: id + link assinado de upload.
struct ArtworkLink {
    id: String,
    href: String,
    method: String,
    headers: Vec<(String, String)>,
}

/// Lê id + link assinado (`uploadLink`) da resposta de `POST artworks`.
fn parse_artwork(body: &Value) -> Result<ArtworkLink> {
    let data = body["data"]
        .as_array()
        .and_then(|items| items.first())
        .unwrap_or(&body["data"]);
    let artwork_id = data["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| anyhow!("o TIDAL não mandou o id do artwork"))?
        .to_string();
    let link = &data["attributes"]["sourceFile"]["uploadLink"];
    let href = link["href"]
        .as_str()
        .filter(|href| !href.is_empty())
        .ok_or_else(|| anyhow!("o TIDAL não mandou o link de upload da capa"))?
        .to_string();
    let method = link["meta"]["method"].as_str().unwrap_or("PUT").to_string();
    let mut headers = Vec::new();
    if let Some(map) = link["meta"]["headers"].as_object() {
        for (name, value) in map {
            if let Some(value) = value.as_str() {
                headers.push((name.clone(), value.to_string()));
            }
        }
    }
    Ok(ArtworkLink {
        id: artwork_id,
        href,
        method,
        headers,
    })
}

/// A capa preparada: JPEG re-encodeado (≤640 px, alpha no branco).
#[derive(Clone, Debug)]
pub struct PreparedCover {
    pub jpeg: Vec<u8>,
    pub encoded: String,
    pub uri: String,
}

/// Prepara a capa: valida (≤20 MB, JPEG/PNG, ≤8192 px/lado, ≤128 MB de
/// decode, EXIF aplicado) e tenta 640/480/320 × q90–60 até o base64 caber
/// em 256 KB. Portado do TIDALGPUI.
pub fn prepare_cover(bytes: &[u8]) -> Result<PreparedCover> {
    let image = bounded_decode(bytes)?;
    let mut pixels = image.thumbnail(COVER_MAX_SIDE, COVER_MAX_SIDE).into_rgba8();
    for pixel in pixels.pixels_mut() {
        let alpha = u32::from(pixel[3]);
        for channel in &mut pixel.0[..3] {
            *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        }
        pixel[3] = 255;
    }
    let original = image::DynamicImage::ImageRgba8(pixels);
    for size in [640u32, 480, 320] {
        let rgb = original.thumbnail(size, size).into_rgb8();
        for quality in [90u8, 80, 70, 60] {
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&rgb)
                .map_err(|_| anyhow!("a capa não pôde ser re-encodeada"))?;
            let encoded = base64::engine::general_purpose::STANDARD.encode(&jpeg);
            if encoded.len() <= MAX_PAYLOAD {
                let uri = format!("bytes://playlist-cover-{:x}.jpg", Sha256::digest(&jpeg));
                return Ok(PreparedCover { jpeg, encoded, uri });
            }
        }
    }
    Err(anyhow!(
        "a imagem é detalhada demais para o limite de upload do TIDAL"
    ))
}

fn bounded_decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    use image::{ImageDecoder, ImageFormat, ImageReader};
    if bytes.len() > MAX_FILE {
        return Err(anyhow!("a imagem passa de 20 MB"));
    }
    let format =
        image::guess_format(bytes).map_err(|_| anyhow!("escolha uma imagem JPEG ou PNG"))?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        return Err(anyhow!("escolha uma imagem JPEG ou PNG"));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits.clone());
    let mut decoder = reader
        .into_decoder()
        .map_err(|_| anyhow!("imagem inválida ou maior que 8192 px por lado"))?;
    limits
        .reserve(decoder.total_bytes())
        .and_then(|()| decoder.set_limits(limits))
        .map_err(|_| anyhow!("a imagem precisa de muita memória"))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| anyhow!("imagem inválida; tente outro JPEG ou PNG"))?;
    image.apply_orientation(orientation);
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_cover_rejects_non_image() {
        assert!(prepare_cover(b"isto nao e imagem").is_err());
    }

    struct Scripted {
        base: String,
        seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    fn scripted(replies: Vec<(u16, &'static str, &'static str)>) -> Scripted {
        // (status, etag, body)
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = seen.clone();
        std::thread::spawn(move || {
            for (status, etag, body) in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    match std::io::Read::read(&mut stream, &mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            raw.extend_from_slice(&buf[..n]);
                            let text = String::from_utf8_lossy(&raw);
                            if let Some(pos) = text.find("\r\n\r\n") {
                                let len: usize = text[..pos]
                                    .lines()
                                    .find_map(|l| {
                                        l.to_ascii_lowercase()
                                            .strip_prefix("content-length:")
                                            .map(|v| v.trim().to_string())
                                    })
                                    .and_then(|v| v.parse().ok())
                                    .unwrap_or(0);
                                if text.len() >= pos + 4 + len {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                recorder
                    .lock()
                    .expect("lock")
                    .push(String::from_utf8_lossy(&raw).to_string());
                let etag_line = if etag.is_empty() {
                    String::new()
                } else {
                    format!("ETag: {etag}\r\n")
                };
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{etag_line}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
            }
        });
        Scripted { base, seen }
    }

    fn client(scripted: &Scripted) -> crate::v1::V1Client {
        crate::v1::V1Client::with_base_url(
            "token".to_string(),
            "BR",
            format!("{}/v1", scripted.base),
        )
        .expect("base")
        .with_openapi_base_url(format!("{}/v2", scripted.base))
        .expect("openapi")
    }

    #[tokio::test]
    async fn playlist_add_retries_once_on_412() {
        let server = scripted(vec![
            (
                200,
                "e1",
                r#"{"limit":1,"offset":0,"totalNumberOfItems":2,"items":[]}"#,
            ),
            (412, "", r#"{"error":"precondition"}"#),
            (
                200,
                "e2",
                r#"{"limit":1,"offset":0,"totalNumberOfItems":2,"items":[]}"#,
            ),
            (200, "", "{}"),
            (
                200,
                "e3",
                r#"{"limit":1,"offset":0,"totalNumberOfItems":3,"items":[]}"#,
            ),
        ]);
        let version = client(&server)
            .playlist_add_tracks("pl-1", &[10, 20], None)
            .await
            .expect("add");
        assert_eq!(version.etag, "e3");
        assert_eq!(version.length, 3);
        let seen = server.seen.lock().expect("lock");
        let posts: Vec<_> = seen
            .iter()
            .filter(|r| r.starts_with("POST /v1/playlists/pl-1/items"))
            .collect();
        assert_eq!(posts.len(), 2, "412 deve repetir uma vez: {seen:?}");
        assert!(
            posts[0].to_ascii_lowercase().contains("if-none-match: e1"),
            "{}",
            posts[0]
        );
        assert!(
            posts[1].to_ascii_lowercase().contains("if-none-match: e2"),
            "{}",
            posts[1]
        );
    }

    #[tokio::test]
    async fn playlist_create_returns_id_and_etag() {
        let server = scripted(vec![
            (200, "", r#"{"data":{"id":"pl-9","type":"playlists"}}"#),
            (
                200,
                "e9",
                r#"{"limit":1,"offset":0,"totalNumberOfItems":0,"items":[]}"#,
            ),
        ]);
        let (id, etag) = client(&server)
            .playlist_create("Minha", Some("desc"), false)
            .await
            .expect("create");
        assert_eq!(id, "pl-9");
        assert_eq!(etag, "e9");
        let seen = server.seen.lock().expect("lock");
        assert!(seen[0].starts_with("POST /v2/playlists"), "{}", seen[0]);
        assert!(
            seen[0].contains("UNLISTED"),
            "privada vira UNLISTED: {}",
            seen[0]
        );
    }

    #[test]
    fn prepare_cover_downscales_png() {
        // PNG 800x800 sólido gerado na hora: deve virar JPEG <= 640px.
        let mut png = Vec::new();
        {
            let img = image::RgbaImage::from_pixel(800, 800, image::Rgba([30, 60, 90, 255]));
            let mut cursor = Cursor::new(&mut png);
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .expect("png");
        }
        let cover = prepare_cover(&png).expect("capa");
        assert!(cover.encoded.len() <= MAX_PAYLOAD);
        let decoded = image::load_from_memory(&cover.jpeg).expect("jpeg");
        assert!(decoded.width() <= 640 && decoded.height() <= 640);
    }
}
