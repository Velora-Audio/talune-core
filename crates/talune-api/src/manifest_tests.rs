use crate::{BtsManifest, PlaybackInfo};
use base64::Engine;

#[test]
fn decodes_bts_manifest() {
    let manifest = serde_json::json!({
        "mimeType": "audio/flac",
        "codecs": "flac",
        "encryptionKey": null,
        "urls": ["https://example.invalid/track.flac"]
    });
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&manifest).unwrap());
    let info = PlaybackInfo {
        track_id: Some(1),
        audio_quality: Some("LOSSLESS".into()),
        audio_mode: Some("STEREO".into()),
        manifest_mime_type: Some("application/vnd.tidal.bts".into()),
        manifest: Some(encoded),
        license_url: None,
        streaming_session_id: None,
        asset_presentation: Some("FULL".into()),
    };
    let bts: BtsManifest = info.bts().unwrap();
    assert_eq!(bts.codecs.as_deref(), Some("flac"));
    assert!(!bts.encrypted());
    assert_eq!(bts.urls.len(), 1);
}

#[test]
fn detects_encryption_key() {
    let manifest = serde_json::json!({
        "mimeType": "audio/mp4",
        "codecs": "flac",
        "encryptionKey": "abc",
        "urls": []
    });
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&manifest).unwrap());
    let info = PlaybackInfo {
        track_id: Some(1),
        audio_quality: Some("LOSSLESS".into()),
        audio_mode: None,
        manifest_mime_type: Some("application/vnd.tidal.bts".into()),
        manifest: Some(encoded),
        license_url: None,
        streaming_session_id: None,
        asset_presentation: None,
    };
    assert!(info.bts().unwrap().encrypted());
}

#[test]
fn detects_dash_by_exact_mime() {
    let mut info = PlaybackInfo {
        track_id: Some(1),
        audio_quality: None,
        audio_mode: None,
        manifest_mime_type: Some("application/dash+xml".into()),
        manifest: None,
        license_url: None,
        streaming_session_id: None,
        asset_presentation: None,
    };
    assert!(info.is_dash());
    info.manifest_mime_type = Some("Application/DASH+XML; charset=utf-8".into());
    assert!(info.is_dash());
    info.manifest_mime_type = Some("application/vnd.tidal.bts".into());
    assert!(!info.is_dash());
    info.manifest_mime_type = Some("application/vnd.dash-like".into());
    assert!(!info.is_dash());
}
