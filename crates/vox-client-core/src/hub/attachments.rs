//! Chat-image calls of [`HubClient`] (the contract is in `vox_proto::attachment`).
//!
//! Failures carry the HTTP status as [`HttpStatusError`] (`400` refused, `413` too big, `429`
//! daily allowance, `507` server storage full), so the app can say what went wrong.

use std::time::Duration;

use anyhow::{Context, Result};
use vox_proto::{
    Attachment, AttachmentId, AttachmentLimits, ChannelId, Message as ChatMessage, SendMessageRequest, ATTACHMENT_MAX_ANIMATED_BYTES, ATTACHMENT_MAX_VIDEO_BYTES,
};

use super::*;

/// The biggest file the hub stores (an animation), with slack; anything bigger is not loaded.
pub const MAX_ATTACHMENT_DOWNLOAD_BYTES: usize = ATTACHMENT_MAX_ANIMATED_BYTES + 64 * 1024;
/// The biggest clip a download may carry, with slack for the AEAD tag.
pub const MAX_CLIP_DOWNLOAD_BYTES: usize = ATTACHMENT_MAX_VIDEO_BYTES + 64 * 1024;

/// How the hub answered `GET /api/attachments/limits`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachmentsReply {
    Ready(AttachmentLimits),
    /// `404`: a hub older than chat images. The app hides the 📎 button.
    Unsupported,
    Failed(String),
}

/// The metadata of a sealed upload (v1.9.1): what the hub needs to store opaque bytes and to hand
/// them back with the message. The hub never sees the picture or the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedUpload {
    /// The attachment's salt (base64url, 12 bytes), shared by image and thumbnail.
    pub nonce: String,
    /// Fingerprint of the hub key generation the file was sealed with.
    pub key_id: u64,
    /// What the sender says the picture measures (layout only).
    pub width: u32,
    pub height: u32,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub animated: bool,
    /// Length of a sealed clip in milliseconds; `0` for an image.
    pub dur: u64,
}

async fn checked(what: &str, resp: reqwest::Response) -> Result<reqwest::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ApiError>(&body).map(|e| e.error).unwrap_or(body);
    Err(anyhow::Error::new(HttpStatusError { status: status.as_u16(), message }).context(format!("{what} failed")))
}

impl HubClient {
    /// `GET /api/attachments/limits`
    pub async fn attachment_limits(&self) -> AttachmentsReply {
        let req = match self.url("api/attachments/limits").and_then(|u| self.auth(self.http.get(u))) {
            Ok(r) => r,
            Err(e) => return AttachmentsReply::Failed(format!("{e:#}")),
        };
        match req.send().await {
            Err(e) => AttachmentsReply::Failed(format!("attachment limits request: {e}")),
            Ok(resp) => match resp.status().as_u16() {
                404 | 405 => AttachmentsReply::Unsupported,
                s if (200..300).contains(&s) => match resp.json::<AttachmentLimits>().await {
                    Ok(l) => AttachmentsReply::Ready(l),
                    Err(e) => AttachmentsReply::Failed(format!("attachment limits: invalid response body: {e}")),
                },
                s => AttachmentsReply::Failed(format!("attachment limits: HTTP {s}")),
            },
        }
    }

    /// `POST /api/attachments?thumb_len=` (+ the sealed metadata): a compressed picture and its
    /// thumbnail. The answer is a pending attachment: put it on a message within the hour.
    pub async fn upload_attachment(&self, image: &[u8], thumb: Option<&[u8]>, sealed: Option<&SealedUpload>) -> Result<Attachment> {
        self.upload_file("api/attachments", image, thumb, sealed).await
    }

    /// `POST /api/attachments/clip?thumb_len=&dur=` (+ the sealed metadata): an MP4 already
    /// stripped of its metadata box, with the frame's thumbnail. Same pending-attachment rule.
    pub async fn upload_clip(&self, video: &[u8], thumb: Option<&[u8]>, sealed: Option<&SealedUpload>) -> Result<Attachment> {
        self.upload_file("api/attachments/clip", video, thumb, sealed).await
    }

    async fn upload_file(&self, route: &str, bytes: &[u8], thumb: Option<&[u8]>, sealed: Option<&SealedUpload>) -> Result<Attachment> {
        let n = thumb.map_or(0, <[u8]>::len);
        let mut body = Vec::with_capacity(bytes.len() + n);
        body.extend_from_slice(bytes);
        if let Some(t) = thumb {
            body.extend_from_slice(t);
        }
        let mut url = self.url(route)?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("thumb_len", &n.to_string());
            if let Some(s) = sealed {
                q.append_pair("sealed", "true");
                q.append_pair("nonce", &s.nonce);
                q.append_pair("key_id", &s.key_id.to_string());
                q.append_pair("w", &s.width.to_string());
                q.append_pair("h", &s.height.to_string());
                q.append_pair("thumb_w", &s.thumb_w.to_string());
                q.append_pair("thumb_h", &s.thumb_h.to_string());
                if s.dur > 0 {
                    q.append_pair("dur", &s.dur.to_string());
                }
                if s.animated {
                    q.append_pair("animated", "true");
                }
            }
        }
        let resp = self.auth(self.http.post(url))?.timeout(Duration::from_secs(180)).body(body).send().await.context("attachment upload request")?;
        checked("attachment upload", resp).await?.json::<Attachment>().await.context("attachment upload: invalid response body")
    }

    /// `POST /api/channels/{id}/messages`: a channel message with images (or plain text).
    pub async fn send_channel_message(&self, channel: ChannelId, content: &str, attachments: &[AttachmentId]) -> Result<ChatMessage> {
        let body = SendMessageRequest { content: content.to_string(), attachments: attachments.to_vec(), ..Default::default() };
        self.send_channel_request(channel, &body).await
    }

    /// `POST /api/channels/{id}/messages` with everything a message can carry (images, mentions,
    /// a reply).
    pub async fn send_channel_request(&self, channel: ChannelId, body: &SendMessageRequest) -> Result<ChatMessage> {
        let resp = self.auth(self.http.post(self.url(&format!("api/channels/{channel}/messages"))?))?.json(body).send().await.context("send message request")?;
        checked("send message", resp).await?.json::<ChatMessage>().await.context("send message: invalid response body")
    }

    /// `GET /api/attachments/{id}` (or its `/thumb`): the stored file.
    pub async fn attachment_file(&self, id: AttachmentId, thumb: bool) -> Result<Vec<u8>> {
        let path = if thumb { format!("api/attachments/{id}/thumb") } else { format!("api/attachments/{id}") };
        let resp = self.auth(self.http.get(self.url(&path)?))?.timeout(Duration::from_secs(120)).send().await.context("image download request")?;
        let resp = checked("image download", resp).await?;
        if resp.content_length().is_some_and(|n| n > MAX_ATTACHMENT_DOWNLOAD_BYTES as u64) {
            anyhow::bail!("image download: larger than any stored image can be");
        }
        let bytes = resp.bytes().await.context("image download body")?;
        anyhow::ensure!(bytes.len() <= MAX_ATTACHMENT_DOWNLOAD_BYTES, "image download: larger than any stored image can be");
        Ok(bytes.to_vec())
    }

    /// `GET /api/attachments/{id}` as a stream: a clip weighs up to 64 MiB, so the caller writes
    /// it as it arrives and shows progress instead of waiting for one big body.
    pub async fn attachment_stream(&self, id: AttachmentId) -> Result<reqwest::Response> {
        let resp = self.auth(self.http.get(self.url(&format!("api/attachments/{id}"))?))?.timeout(Duration::from_secs(300)).send().await.context("clip download request")?;
        let resp = checked("clip download", resp).await?;
        if resp.content_length().is_some_and(|n| n > MAX_CLIP_DOWNLOAD_BYTES as u64) {
            anyhow::bail!("clip download: larger than any stored clip can be");
        }
        Ok(resp)
    }
}
