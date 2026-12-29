//! Go Live hover-preview calls of [`HubClient`] (the contract is in `vox_proto::stream_preview`).
//! Only made to a hub whose `Ready` said `stream_previews` (an older hub never sees them).
//!
//! End-to-end encryption here is per server (KumaCord, `server_meta['e2ee']`), so the hub only
//! tells a picture's two wire shapes apart: a clear JPEG in base64 (standard alphabet, padded)
//! and a sealed envelope `kc1.<base64url>` kept and handed back verbatim. The app seals the
//! picture to the channel media key (`crypto::seal_bytes`, AAD `stream_preview_aad(channel,
//! streamer)`) and sends [`PreviewPicture::Sealed`]; a viewer opens
//! [`StreamPreviewData::sealed_jpeg`] with the same key. The app's name and icon still go in
//! clear, and the hub itself cannot open a sealed picture.

use base64::Engine;
use vox_proto::{StreamApp, StreamPreview, StreamPreviewUpload, SEALED_PREFIX, STREAM_PREVIEW_MAX_ICON, STREAM_PREVIEW_MAX_JPEG};

use super::*;

/// The largest answer read (both pictures in base64 and the rest, with room to spare).
pub const MAX_STREAM_PREVIEW_ANSWER: usize = (STREAM_PREVIEW_MAX_JPEG + STREAM_PREVIEW_MAX_ICON) * 2;

/// The longest sealed envelope the hub keeps: `kc1.` + base64url(no pad) of version(1) +
/// nonce(12) + ciphertext ≤ [`STREAM_PREVIEW_MAX_JPEG`] + tag(16), with the rounding slack.
const SEALED_MAX_CHARS: usize = (1 + 12 + 16 + STREAM_PREVIEW_MAX_JPEG) * 4 / 3 + 4;

/// One picture to upload: a clear JPEG (a server without end-to-end encryption) or the sealed
/// envelope as [`crate::crypto::seal_bytes`] produced it (sent verbatim; an encrypted server).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewPicture<'a> {
    Clear(&'a [u8]),
    Sealed(&'a str),
}

/// A preview as the app uses it (pictures decoded from base64, still compressed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamPreviewData {
    pub user_id: UserId,
    pub channel_id: ChannelId,
    /// JPEG bytes in clear (a server without end-to-end encryption).
    pub jpeg: Option<Vec<u8>>,
    /// The picture's sealed envelope, verbatim (`kc1.<base64url>`; an end-to-end encrypted
    /// server): open it with the channel media key.
    pub sealed_jpeg: Option<String>,
    pub age_ms: u64,
    pub app: Option<StreamApp>,
    pub icon_hash: Option<String>,
    /// PNG bytes (absent when the caller said it has `icon_hash`).
    pub icon_png: Option<Vec<u8>>,
}

/// How the hub answered a hover lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamPreviewReply {
    Ready(StreamPreviewData),
    /// `404`: not live, nothing sent yet, or not a room I may see.
    NotFound,
    /// `429`: too many lookups just now.
    Busy,
    Failed(String),
}

/// How the hub answered an upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadReply {
    Stored,
    /// `429`: too soon after the previous one.
    TooSoon,
    /// `403`: the hub does not see me live (yet, or any more).
    NotLive,
    /// `404`: the hub has no such route after all.
    Unsupported,
    Refused(String),
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s.as_bytes()).ok()
}

/// A sealed envelope exactly as the hub keeps it, or `None` when malformed or past the caps
/// (`crate::hub::stream_preview` mirrors the hub's own `check_sealed`).
fn sealed_envelope(s: &str) -> Option<String> {
    let rest = s.strip_prefix(SEALED_PREFIX)?;
    if s.len() > SEALED_MAX_CHARS {
        return None;
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(rest.as_bytes()).ok()?;
    if raw.len() < 1 + 12 + 16 || raw.len() > 1 + 12 + STREAM_PREVIEW_MAX_JPEG + 16 || raw[0] != 1 {
        return None;
    }
    Some(s.to_owned())
}

/// Decode the wire answer: a `jpeg` starting with [`SEALED_PREFIX`] is the sealed envelope kept
/// verbatim; anything else is a clear JPEG in base64. Oversize or malformed parts are dropped,
/// never loaded.
fn decode(p: StreamPreview) -> StreamPreviewData {
    let (jpeg, sealed_jpeg) = match p.jpeg.as_deref() {
        None => (None, None),
        Some(s) if s.starts_with(SEALED_PREFIX) => (None, sealed_envelope(s)),
        Some(s) => (unb64(s).filter(|j| j.len() <= STREAM_PREVIEW_MAX_JPEG), None),
    };
    StreamPreviewData {
        user_id: p.user_id,
        channel_id: p.channel_id,
        jpeg,
        sealed_jpeg,
        age_ms: p.age_ms,
        app: p.app,
        icon_hash: p.icon_hash,
        icon_png: p.icon_png.as_deref().and_then(unb64).filter(|i| i.len() <= STREAM_PREVIEW_MAX_ICON),
    }
}

impl HubClient {
    /// `PUT /api/me/stream-preview`: a new picture and/or (with `app`) what is streamed and its
    /// icon.
    pub async fn upload_stream_preview(&self, jpeg: Option<PreviewPicture<'_>>, app: Option<(&StreamApp, Option<&[u8]>)>) -> UploadReply {
        let jpeg = jpeg.map(|p| match p {
            PreviewPicture::Clear(raw) => b64(raw),
            PreviewPicture::Sealed(envelope) => envelope.to_owned(),
        });
        let body = StreamPreviewUpload { jpeg, app: app.map(|(a, _)| a.clone()), icon_png: app.and_then(|(_, i)| i).map(b64) };
        let req = match self.url("api/me/stream-preview").and_then(|u| self.auth(self.http.put(u))) {
            Ok(r) => r,
            Err(e) => return UploadReply::Refused(format!("{e:#}")),
        };
        match req.json(&body).send().await {
            Err(e) => UploadReply::Refused(format!("stream preview upload: {e}")),
            Ok(resp) => match resp.status().as_u16() {
                s if (200..300).contains(&s) => UploadReply::Stored,
                429 => UploadReply::TooSoon,
                403 => UploadReply::NotLive,
                404 | 405 => UploadReply::Unsupported,
                s => UploadReply::Refused(format!("stream preview upload: HTTP {s}: {}", resp.text().await.unwrap_or_default())),
            },
        }
    }

    /// `DELETE /api/me/stream-preview`: drop my picture now (hover previews turned off mid-live).
    pub async fn delete_stream_preview(&self) -> Result<()> {
        let req = self.auth(self.http.delete(self.url("api/me/stream-preview")?))?;
        let resp = req.send().await.context("stream preview delete")?;
        if !resp.status().is_success() {
            bail!("stream preview delete: HTTP {}", resp.status());
        }
        Ok(())
    }

    /// `GET /api/users/{id}/stream-preview[?icon=]`: `have_icon` = the icon hash already cached.
    pub async fn stream_preview(&self, user: UserId, have_icon: Option<&str>) -> StreamPreviewReply {
        let url = match self.url(&format!("api/users/{user}/stream-preview")) {
            Ok(mut u) => {
                if let Some(h) = have_icon {
                    u.query_pairs_mut().append_pair("icon", h);
                }
                u
            }
            Err(e) => return StreamPreviewReply::Failed(format!("{e:#}")),
        };
        let req = match self.auth(self.http.get(url)) {
            Ok(r) => r,
            Err(e) => return StreamPreviewReply::Failed(format!("{e:#}")),
        };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return StreamPreviewReply::Failed(format!("stream preview request: {e}")),
        };
        match resp.status().as_u16() {
            404 | 403 => StreamPreviewReply::NotFound,
            429 => StreamPreviewReply::Busy,
            s if (200..300).contains(&s) => {
                if resp.content_length().is_some_and(|n| n > MAX_STREAM_PREVIEW_ANSWER as u64) {
                    return StreamPreviewReply::Failed("stream preview too large".into());
                }
                let bytes = match resp.bytes().await {
                    Ok(b) if b.len() <= MAX_STREAM_PREVIEW_ANSWER => b,
                    Ok(_) => return StreamPreviewReply::Failed("stream preview too large".into()),
                    Err(e) => return StreamPreviewReply::Failed(format!("stream preview body: {e}")),
                };
                match serde_json::from_slice::<StreamPreview>(&bytes) {
                    Ok(p) => StreamPreviewReply::Ready(decode(p)),
                    Err(e) => StreamPreviewReply::Failed(format!("stream preview: invalid response body: {e}")),
                }
            }
            s => StreamPreviewReply::Failed(format!("stream preview: HTTP {s}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sealed envelope of `body_len` bytes of ciphertext (one version byte, a 12-byte nonce,
    /// the 16-byte tag), base64url without padding.
    fn sealed(body_len: usize) -> String {
        let mut raw = vec![1u8];
        raw.extend_from_slice(&[7u8; 12]);
        raw.extend(std::iter::repeat_n(9u8, body_len));
        raw.extend_from_slice(&[4u8; 16]);
        format!("{SEALED_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&raw))
    }

    /// One request, one canned answer; returns the client and the raw request text.
    async fn exchange(status: &'static str, ctype: &'static str, body: Vec<u8>) -> (HubClient, tokio::sync::oneshot::Receiver<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = l.accept().await else { return };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut want = None;
            loop {
                let n = sock.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if want.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        want = Some(pos + 4 + len);
                    }
                }
                if want.is_some_and(|w| buf.len() >= w) {
                    break;
                }
            }
            let mut reply = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
            reply.extend_from_slice(&body);
            let _ = sock.write_all(&reply).await;
            let _ = sock.shutdown().await;
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
        let c = HubClient::new(&format!("http://{addr}")).unwrap();
        c.set_token(Some("t".into()));
        (c, rx)
    }

    fn body_of(raw: &str) -> serde_json::Value {
        let body = raw.split_once("\r\n\r\n").expect("request body").1;
        serde_json::from_str(body).expect("json body")
    }

    #[tokio::test]
    async fn the_wire_keeps_a_sealed_envelope_verbatim_and_base64_codes_a_clear_one() {
        let app = StreamApp { name: "Counter-Strike 2".into(), is_game: true, screen: false };
        let (c, rx) = exchange("200 OK", "application/json", br#"{"ok":true}"#.to_vec()).await;
        let env = sealed(40);
        let reply = c.upload_stream_preview(Some(PreviewPicture::Sealed(&env)), Some((&app, Some(&[0x89, b'P', b'N', b'G'])))).await;
        assert_eq!(reply, UploadReply::Stored);
        let raw = rx.await.unwrap();
        assert!(raw.starts_with("PUT /api/me/stream-preview HTTP/1.1\r\n"), "{}", &raw[..60.min(raw.len())]);
        let body = body_of(&raw);
        assert_eq!(body["jpeg"], serde_json::json!(env));
        assert_eq!(body["app"]["name"], serde_json::json!("Counter-Strike 2"));
        assert_eq!(body["app"]["is_game"], serde_json::json!(true));
        assert_eq!(body["icon_png"], serde_json::json!(b64(&[0x89, b'P', b'N', b'G'])));

        let (c, rx) = exchange("200 OK", "application/json", br#"{"ok":true}"#.to_vec()).await;
        assert_eq!(c.upload_stream_preview(Some(PreviewPicture::Clear(&[1, 2, 3])), None).await, UploadReply::Stored);
        let body = body_of(&rx.await.unwrap());
        assert_eq!(body["jpeg"], serde_json::json!("AQID"), "a clear JPEG goes in base64 (standard, padded)");
        assert!(body.get("app").is_none() && body.get("icon_png").is_none());
    }

    #[tokio::test]
    async fn upload_statuses_map_to_replies_and_a_refusal_keeps_the_hub_text() {
        assert_eq!(exchange("429 Too Many Requests", "text/plain", vec![]).await.0.upload_stream_preview(None, None).await, UploadReply::TooSoon);
        assert_eq!(exchange("403 Forbidden", "text/plain", vec![]).await.0.upload_stream_preview(None, None).await, UploadReply::NotLive);
        assert_eq!(exchange("404 Not Found", "text/plain", vec![]).await.0.upload_stream_preview(None, None).await, UploadReply::Unsupported);
        assert_eq!(exchange("405 Method Not Allowed", "text/plain", vec![]).await.0.upload_stream_preview(None, None).await, UploadReply::Unsupported);
        let (c, _rx) = exchange("400 Bad Request", "application/json", br#"{"error":"picture is not a JPEG"}"#.to_vec()).await;
        match c.upload_stream_preview(None, None).await {
            UploadReply::Refused(why) => assert!(why.contains("picture is not a JPEG"), "{why}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        // A delete that fails names the HTTP status.
        let (c, _rx) = exchange("500 Internal Server Error", "text/plain", vec![]).await;
        let err = c.delete_stream_preview().await.unwrap_err().to_string();
        assert!(err.contains("500"), "{err}");
    }

    #[tokio::test]
    async fn a_hover_answer_carries_either_shape_and_filters_oversize_parts() {
        let (c, rx) = exchange(
            "200 OK",
            "application/json",
            serde_json::to_vec(&serde_json::json!({
                "user_id": 7, "channel_id": 12, "age_ms": 1500, "jpeg": sealed(30), "app": {"name": "Jogo", "is_game": true},
                "icon_hash": "abc", "icon_png": b64(&[9, 8, 7])
            }))
            .unwrap(),
        )
        .await;
        let reply = c.stream_preview(UserId(7), Some("old")).await;
        let raw = rx.await.unwrap();
        assert!(raw.starts_with("GET /api/users/7/stream-preview?icon=old HTTP/1.1\r\n"), "{}", &raw[..70.min(raw.len())]);
        match reply {
            StreamPreviewReply::Ready(p) => {
                assert_eq!((p.user_id, p.channel_id, p.age_ms), (UserId(7), ChannelId(12), 1500));
                assert_eq!(p.sealed_jpeg.as_deref(), Some(sealed(30).as_str()));
                assert!(p.jpeg.is_none(), "a sealed answer is never decoded here");
                assert_eq!(p.app.as_ref().map(|a| a.name.as_str()), Some("Jogo"));
                assert_eq!(p.icon_hash.as_deref(), Some("abc"));
                assert_eq!(p.icon_png.as_deref(), Some(&[9u8, 8, 7][..]));
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // Clear JPEG, no icon asked again, and a malformed sealed envelope is dropped.
        let mut p = decode(serde_json::from_value(serde_json::json!({"user_id": 1, "channel_id": 2, "jpeg": b64(&[1, 2, 3])})).unwrap());
        assert_eq!(p.jpeg.as_deref(), Some(&[1u8, 2, 3][..]));
        assert!(p.sealed_jpeg.is_none());
        p = decode(serde_json::from_value(serde_json::json!({"user_id": 1, "channel_id": 2, "jpeg": format!("{SEALED_PREFIX}nao-base64!")})).unwrap());
        assert!(p.jpeg.is_none() && p.sealed_jpeg.is_none());
        p = decode(serde_json::from_value(serde_json::json!({"user_id": 1, "channel_id": 2, "jpeg": format!("{SEALED_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([2u8; 40]))})).unwrap());
        assert!(p.sealed_jpeg.is_none(), "a version other than 1 is dropped");
        // Past the caps: dropped, never loaded.
        let big = vec![0u8; STREAM_PREVIEW_MAX_JPEG + 1];
        p = decode(serde_json::from_value(serde_json::json!({"user_id": 1, "channel_id": 2, "jpeg": b64(&big)})).unwrap());
        assert!(p.jpeg.is_none());
        p = decode(serde_json::from_value(serde_json::json!({"user_id": 1, "channel_id": 2, "jpeg": sealed(STREAM_PREVIEW_MAX_JPEG + 1)})).unwrap());
        assert!(p.sealed_jpeg.is_none());
        p = decode(serde_json::from_value(serde_json::json!({"user_id": 1, "channel_id": 2, "jpeg": sealed(STREAM_PREVIEW_MAX_JPEG)})).unwrap());
        assert!(p.sealed_jpeg.is_some(), "the largest envelope the hub keeps is accepted");
        let big_icon = vec![7u8; STREAM_PREVIEW_MAX_ICON + 1];
        p = decode(serde_json::from_value(serde_json::json!({"user_id": 1, "channel_id": 2, "icon_png": b64(&big_icon)})).unwrap());
        assert!(p.icon_png.is_none());
    }

    #[tokio::test]
    async fn hover_lookup_statuses_map_to_replies() {
        assert_eq!(exchange("404 Not Found", "text/plain", vec![]).await.0.stream_preview(UserId(1), None).await, StreamPreviewReply::NotFound);
        assert_eq!(exchange("403 Forbidden", "text/plain", vec![]).await.0.stream_preview(UserId(1), None).await, StreamPreviewReply::NotFound);
        assert_eq!(exchange("429 Too Many Requests", "text/plain", vec![]).await.0.stream_preview(UserId(1), None).await, StreamPreviewReply::Busy);
        assert!(matches!(exchange("500 Internal Server Error", "text/plain", vec![]).await.0.stream_preview(UserId(1), None).await, StreamPreviewReply::Failed(_)));
        assert!(matches!(exchange("200 OK", "application/json", b"nope".to_vec()).await.0.stream_preview(UserId(1), None).await, StreamPreviewReply::Failed(_)));
    }
}
