use crate::{BtsManifest, PlaybackError, PlaybackInfo};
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
        drm_data: None,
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
        drm_data: None,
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
        drm_data: None,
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

fn info_with_drm(license_url: Option<&str>, drm_data: Option<serde_json::Value>) -> PlaybackInfo {
    PlaybackInfo {
        track_id: Some(1),
        audio_quality: Some("LOSSLESS".into()),
        audio_mode: None,
        manifest_mime_type: Some("application/vnd.tidal.bts".into()),
        manifest: None,
        license_url: license_url.map(str::to_string),
        drm_data,
        streaming_session_id: None,
        asset_presentation: None,
    }
}

#[test]
fn rejects_license_url_and_drm_data() {
    assert!(!info_with_drm(None, None).drm_protected());
    assert!(!info_with_drm(Some("  "), None).drm_protected());
    assert!(matches!(info_with_drm(None, None).ensure_clear(), Ok(())));
    let licensed = info_with_drm(Some("https://example.invalid/license"), None);
    assert!(licensed.drm_protected());
    assert!(matches!(
        licensed.ensure_clear(),
        Err(PlaybackError::DrmUnavailable)
    ));
    let data = info_with_drm(None, Some(serde_json::json!({"drmSystem": "WIDEVINE"})));
    assert!(data.drm_protected());
    assert!(matches!(
        data.ensure_clear(),
        Err(PlaybackError::DrmUnavailable)
    ));
}

fn bts_with(
    encryption_key: Option<&str>,
    encryption_type: Option<&str>,
    key_id: Option<&str>,
) -> BtsManifest {
    BtsManifest {
        mime_type: Some("audio/flac".into()),
        codecs: Some("flac".into()),
        encryption_key: encryption_key.map(str::to_string),
        encryption_type: encryption_type.map(str::to_string),
        key_id: key_id.map(str::to_string),
        urls: vec!["https://example.invalid/track.flac".into()],
    }
}

#[test]
fn clear_bts_is_allowed() {
    for manifest in [
        bts_with(None, None, None),
        bts_with(Some(""), Some("NONE"), Some("")),
        bts_with(None, Some("none"), None),
    ] {
        assert!(!manifest.encrypted());
        assert!(manifest.ensure_clear().is_ok());
    }
}

#[test]
fn encrypted_bts_is_refused_without_a_legacy_path() {
    for manifest in [
        bts_with(Some("key"), None, None),
        bts_with(None, Some("OLD_AES"), None),
        bts_with(None, None, Some("token")),
        bts_with(None, Some("AES"), Some("token")),
    ] {
        assert!(manifest.encrypted());
        assert!(matches!(
            manifest.ensure_clear(),
            Err(PlaybackError::Encrypted)
        ));
    }
}
