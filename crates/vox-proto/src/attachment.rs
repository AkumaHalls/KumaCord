//! Image attachments ("Imagens no chat"), added after v0.6.0 with no protocol bump: new
//! endpoints, one new type and new optional fields; nothing existing changes meaning.
//!
//! The *sending app* does the heavy lifting (decode, EXIF orientation, resize, WebP / JPEG
//! re-encode without metadata, thumbnail), so the host's server only ever receives small files.
//! The *hub* never trusts it: it sniffs the format, strips every metadata block from the
//! container, decodes the whole file under dimension / allocation caps (every frame of an
//! animation), checks sizes and the per-person daily and total storage quotas, and stores each
//! distinct file once (content addressed).
//!
//! HTTP (all authenticated):
//! - `GET  /api/attachments/limits` -> [`AttachmentLimits`]. A hub that predates attachments
//!   answers `404`: the app then hides the 📎 button (and paste / drop of images).
//! - `POST /api/attachments?thumb_len=<n>` body = the image file followed by `n` bytes of its
//!   thumbnail (`n` = 0: none; the hub then makes one when it is needed) -> [`Attachment`]. The
//!   new attachment is *pending*: only its uploader can see it or put it on a message, for
//!   [`ATTACHMENT_PENDING_SECS`]; unused ones are deleted. Errors: `400` not a supported image /
//!   damaged / dimensions, `413` too big ([`ATTACHMENT_MAX_BYTES`], animated
//!   [`ATTACHMENT_MAX_ANIMATED_BYTES`]), `429` [`ERR_ATTACHMENT_DAILY`] (the per-person daily
//!   allowance) or too many pending, `507` [`ERR_ATTACHMENT_STORAGE_FULL`] (the server's total
//!   storage cap).
//!   v1.9.1: `?sealed=true&nonce=<b64>&key_id=<n>&w=&h=&thumb_w=&thumb_h=` uploads end-to-end
//!   ciphertext (see [`Attachment::sealed`]). The hub only checks the declared sizes and shape —
//!   it does not sniff, decode or thumbnail the bytes — and stores them opaquely.
//! - `GET  /api/attachments/{id}` and `GET /api/attachments/{id}/thumb`: the stored file (`ETag`
//!   = its hash, `Cache-Control: private, max-age=31536000, immutable`). Who may fetch: anybody
//!   logged in for a channel message's image; **only the two participants** for a DM's image
//!   (everybody else, Admins and the owner included, gets `404`, exactly like an id that does not
//!   exist); only the uploader while it is pending.
//! - `POST /api/channels/{id}/messages` [`SendMessageRequest`] -> [`crate::Message`]: a channel
//!   message with up to [`ATTACHMENT_MAX_PER_MESSAGE`] of my pending attachments (the caption may
//!   be empty then). The WebSocket `SendMessage` keeps working for plain text.
//! - DMs: [`crate::DmSendRequest::attachments`].
//!
//! Compatibility: a message with images carries them in `attachments` (absent from the JSON when
//! there are none, so every other message is byte-identical to before) **and** its `content`
//! ends with a short marker line (`[imagem]`, `[2 imagens]`, see [`attachment_marker`]): an
//! older app ignores the unknown field and shows the caption plus the marker. A new app strips the
//! marker again with [`strip_attachment_marker`] (`Message::caption`, `DmMessage::caption`).
//! Deleting a message deletes its images (a file shared by several messages stays until the last
//! one goes); moderators deleting a channel message remove its images too.
//!
//! **Clips** (v2, "Clipes") reuse all of this: an `attachment` whose `duration_ms` is not zero is
//! a video (`video/mp4` when the hub could check it, `application/octet-stream` when it is sealed
//! end to end). They have their own size / duration / storage / daily limits ([`
//! ATTACHMENT_MAX_VIDEO_BYTES`], [`ATTACHMENT_MAX_VIDEO_MS`]), are served with `Range` / `206`,
//! and get their own marker line (`[clipe]`, `[2 clipes]`) after the image marker, so an old app
//! shows the caption plus both markers. `Message::attachment_counts` splits the two.

use serde::{Deserialize, Serialize};
use crate::AttachmentId;

/// Images on one message.
pub const ATTACHMENT_MAX_PER_MESSAGE: usize = 4;
/// Biggest still image the hub accepts (after the app's compression; normally a few hundred KB).
pub const ATTACHMENT_MAX_BYTES: usize = 3 * 1024 * 1024;
/// Biggest animated image (GIF / animated WebP).
pub const ATTACHMENT_MAX_ANIMATED_BYTES: usize = 10 * 1024 * 1024;
/// Biggest thumbnail.
pub const ATTACHMENT_MAX_THUMB_BYTES: usize = 256 * 1024;
/// Longest side of a stored image ("Original" quality goes up to this).
pub const ATTACHMENT_MAX_SIDE: u32 = 4096;
/// Thumbnails fit in a square of this many pixels.
pub const ATTACHMENT_THUMB_BOX: u32 = 400;
/// A pending (uploaded, not yet sent) attachment lives this long.
pub const ATTACHMENT_PENDING_SECS: u64 = 3600;
/// At most this many pending attachments per person.
pub const ATTACHMENT_MAX_PENDING: usize = 16;
/// The request body limit of the upload (image + thumbnail + slack).
pub const ATTACHMENT_MAX_UPLOAD_BODY: usize = ATTACHMENT_MAX_ANIMATED_BYTES + ATTACHMENT_MAX_THUMB_BYTES + 4096;

/// Biggest clip the hub accepts (the app exports at 64 MiB).
pub const ATTACHMENT_MAX_VIDEO_BYTES: usize = 64 * 1024 * 1024;
/// Longest clip, in milliseconds (3 minutes).
pub const ATTACHMENT_MAX_VIDEO_MS: u64 = 180_000;
/// Tracks a clip may carry: video + microphone + voice + application audio.
pub const ATTACHMENT_MAX_VIDEO_TRACKS: usize = 4;
/// The request body limit of a clip upload (the clip + its thumbnail + slack).
pub const ATTACHMENT_MAX_VIDEO_UPLOAD_BODY: usize = ATTACHMENT_MAX_VIDEO_BYTES + ATTACHMENT_MAX_THUMB_BYTES + 4096;

/// `429` answer: the per-person daily clip allowance is used up.
pub const ERR_CLIP_DAILY: &str = "daily clip upload limit reached";
/// `507` answer: the server's clip storage is full.
pub const ERR_CLIP_STORAGE_FULL: &str = "server clip storage is full";

/// `429` answer: the per-person daily upload allowance is used up.
pub const ERR_ATTACHMENT_DAILY: &str = "daily upload limit reached";
/// `507` answer: the server's total image storage is full.
pub const ERR_ATTACHMENT_STORAGE_FULL: &str = "server image storage is full";

/// One image on a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: AttachmentId,
    /// `image/webp`, `image/jpeg`, `image/png` or `image/gif`.
    pub mime: String,
    pub width: u32,
    pub height: u32,
    /// Bytes of the stored file.
    pub size: u64,
    /// Size of `GET /api/attachments/{id}/thumb`, so the chat can reserve the space before it
    /// loads (the same as `width` / `height` when the image is its own thumbnail).
    #[serde(default)]
    pub thumb_w: u32,
    #[serde(default)]
    pub thumb_h: u32,
    /// GIF / animated WebP (the thumbnail is the first frame).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub animated: bool,
    /// Short hash of the stored file (a cache key; the same file always has the same one).
    #[serde(default)]
    pub hash: String,
    /// v1.9.1: the file is sealed end to end. The bytes the hub stores are ciphertext; `nonce` and
    /// `key_id` say how to open it with the hub key (`vox_client_core::crypto::open_attachment`).
    /// A hub older than this field never sends it, and its images are plain.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sealed: bool,
    /// The random 12-byte salt of this file (base64url, 16 characters), shared by the image and
    /// its thumbnail. Not a secret: it only separates one file's key from another's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nonce: String,
    /// Fingerprint of the hub key generation the file was sealed with (`crypto::key_id`). `0` on
    /// a file that is not sealed.
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub key_id: u64,
    /// v2: the clip's length in milliseconds. `0` on an image; anything else marks a clip (a clip
    /// the hub could check has `video/mp4`, a sealed one `application/octet-stream`).
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub duration_ms: u64,
}

impl Attachment {
    /// A clip (video), sealed or not.
    pub fn is_clip(&self) -> bool {
        self.duration_ms > 0
    }
}

/// How many of `attachments` are images and how many are clips.
pub fn attachment_counts(attachments: &[Attachment]) -> (usize, usize) {
    let clips = attachments.iter().filter(|a| a.is_clip()).count();
    (attachments.len() - clips, clips)
}

/// `GET /api/attachments/limits`: what this hub accepts, and how much of my daily allowance is
/// left. Its mere existence (not `404`) says the hub knows attachments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentLimits {
    pub max_per_message: u32,
    pub max_bytes: u64,
    pub max_animated_bytes: u64,
    pub max_side: u32,
    /// Bytes per person per day (UTC).
    pub daily_bytes: u64,
    pub daily_bytes_left: u64,
    /// The total storage cap is reached (uploads are refused until the owner frees space).
    #[serde(default)]
    pub storage_full: bool,
    /// v2: the biggest clip, its longest duration, and the clip allowances. `0` on a hub older
    /// than clips: the app then hides the share button for them.
    #[serde(default)]
    pub max_video_bytes: u64,
    #[serde(default)]
    pub max_video_ms: u64,
    #[serde(default)]
    pub video_daily_bytes: u64,
    #[serde(default)]
    pub video_daily_bytes_left: u64,
    #[serde(default)]
    pub video_storage_full: bool,
}

/// `POST /api/channels/{id}/messages`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessageRequest {
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentId>,
    /// Mentions and replies (v0.8, see [`crate::chat`]): absent when unused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<crate::UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<crate::MessageId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply_mention: bool,
    /// v1.9: the sealed text carries `@todos` (the hub cannot read it to find out).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mention_everyone: bool,
}

/// The line an older app shows for `n` images: `[imagem]`, `[2 imagens]`.
pub fn attachment_marker(n: usize) -> String {
    if n <= 1 { "[imagem]".to_string() } else { format!("[{n} imagens]") }
}

/// The line an older app shows for `n` clips: `[clipe]`, `[2 clipes]`.
pub fn clip_marker(n: usize) -> String {
    if n <= 1 { "[clipe]".to_string() } else { format!("[{n} clipes]") }
}

/// Marker lines for a message with `images` images and `clips` clips (images first), or an empty
/// string when it has neither.
pub fn markers(images: usize, clips: usize) -> String {
    let mut out = String::new();
    if images > 0 {
        out.push_str(&attachment_marker(images));
    }
    if clips > 0 {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&clip_marker(clips));
    }
    out
}

/// The stored / sent `content` of a message with `n` images: the caption, then the marker line.
pub fn with_attachment_marker(caption: &str, n: usize) -> String {
    if n == 0 {
        return caption.to_string();
    }
    let marker = attachment_marker(n);
    if caption.is_empty() { marker } else { format!("{caption}\n{marker}") }
}

/// The stored / sent `content` of a message with `images` images and `clips` clips.
pub fn with_markers(caption: &str, images: usize, clips: usize) -> String {
    let marker = markers(images, clips);
    if marker.is_empty() {
        return caption.to_string();
    }
    if caption.is_empty() { marker } else { format!("{caption}\n{marker}") }
}

/// The caption of a message with `n` images (the marker line taken off again). Content that does
/// not end with the marker is returned as it is.
pub fn strip_attachment_marker(content: &str, n: usize) -> &str {
    if n == 0 {
        return content;
    }
    let marker = attachment_marker(n);
    match content.strip_suffix(marker.as_str()) {
        Some("") => "",
        Some(rest) => rest.strip_suffix('\n').unwrap_or(content),
        None => content,
    }
}

/// The caption of a message with `images` images and `clips` clips: both marker lines taken off
/// (clips first: they were appended last). Content of another shape is returned as it is.
pub fn strip_markers(content: &str, images: usize, clips: usize) -> &str {
    if clips == 0 {
        return strip_attachment_marker(content, images);
    }
    let Some(rest) = content.strip_suffix(clip_marker(clips).as_str()) else { return content };
    let rest = if rest.is_empty() {
        ""
    } else {
        match rest.strip_suffix('\n') {
            Some(r) => r,
            None => return content,
        }
    };
    strip_attachment_marker(rest, images)
}

impl crate::Message {
    /// How many images and how many clips this message carries.
    pub fn attachment_counts(&self) -> (usize, usize) {
        attachment_counts(&self.attachments)
    }

    /// What to show as the text of this message (without the `[imagem]` / `[clipe]` markers).
    pub fn caption(&self) -> &str {
        let (images, clips) = self.attachment_counts();
        strip_markers(&self.content, images, clips)
    }
}

impl crate::DmMessage {
    /// How many images and how many clips this line carries.
    pub fn attachment_counts(&self) -> (usize, usize) {
        attachment_counts(&self.attachments)
    }

    /// What to show as the text of this line (without the `[imagem]` / `[clipe]` markers).
    pub fn caption(&self) -> &str {
        let (images, clips) = self.attachment_counts();
        strip_markers(&self.content, images, clips)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelId, Message, MessageId, ServerEvent, User, UserId};

    fn att(id: i64) -> Attachment {
        Attachment { id: AttachmentId(id), mime: "image/webp".into(), width: 1920, height: 1080, size: 312_000, thumb_w: 400, thumb_h: 225, animated: false, hash: "ab12".into(), sealed: false, nonce: String::new(), key_id: 0, duration_ms: 0 }
    }

    fn clip(id: i64, ms: u64) -> Attachment {
        Attachment { id: AttachmentId(id), mime: "video/mp4".into(), width: 1920, height: 1080, size: 8_000_000, thumb_w: 400, thumb_h: 225, animated: false, hash: "cd34".into(), sealed: false, nonce: String::new(), key_id: 0, duration_ms: ms }
    }

    #[test]
    fn clip_markers_round_trip_after_the_image_ones() {
        assert_eq!(clip_marker(1), "[clipe]");
        assert_eq!(clip_marker(4), "[4 clipes]");
        assert_eq!(markers(2, 1), "[2 imagens]\n[clipe]");
        assert_eq!(markers(0, 2), "[2 clipes]");
        assert_eq!(markers(0, 0), "");
        assert_eq!(with_markers("olha", 1, 1), "olha\n[imagem]\n[clipe]");
        assert_eq!(with_markers("", 0, 1), "[clipe]");
        assert_eq!(with_markers("só texto", 0, 0), "só texto");
        for (caption, images, clips) in [("olha", 1, 1), ("", 0, 2), ("x", 2, 0), ("[clipe]", 0, 1)] {
            assert_eq!(strip_markers(&with_markers(caption, images, clips), images, clips), caption);
        }
        // Mismatched counts: nothing is taken off.
        assert_eq!(strip_markers("oi\n[imagem]\n[clipe]", 1, 0), "oi\n[imagem]\n[clipe]");
        assert_eq!(strip_markers("oi\n[imagem]", 1, 1), "oi\n[imagem]");
        // An image-only marker still strips through `strip_markers`.
        assert_eq!(strip_markers("oi\n[2 imagens]", 2, 0), "oi");
    }

    #[test]
    fn a_clip_is_told_apart_from_an_image_and_an_old_app_sees_its_marker() {
        let mut m = Message { id: MessageId(1), channel_id: ChannelId(2), author: User::new(UserId(3), "a"), content: with_markers("boa", 1, 1), created_at_ms: 4, attachments: vec![att(7), clip(8, 30_000)], mentions: vec![], mention_everyone: false, reply: None, reactions: vec![], edited_at_ms: None, pinned: false };
        assert_eq!(m.attachment_counts(), (1, 1));
        assert_eq!(m.caption(), "boa");
        assert_eq!(m.content, "boa\n[imagem]\n[clipe]");
        assert!(m.attachments[1].is_clip() && !m.attachments[0].is_clip());
        // The wire keeps `duration_ms` out of an image and carries it on a clip.
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(json.matches("\"duration_ms\"").count(), 1);
        m.attachments.clear();
        assert_eq!(m.caption(), "boa\n[imagem]\n[clipe]", "without the rows the text is shown as it is");
    }

    #[test]
    fn markers_round_trip() {
        assert_eq!(attachment_marker(1), "[imagem]");
        assert_eq!(attachment_marker(3), "[3 imagens]");
        assert_eq!(with_attachment_marker("olha", 1), "olha\n[imagem]");
        assert_eq!(with_attachment_marker("", 2), "[2 imagens]");
        assert_eq!(with_attachment_marker("só texto", 0), "só texto");
        for (caption, n) in [("olha", 1), ("", 2), ("[imagem]", 1), ("duas\nlinhas", 4)] {
            assert_eq!(strip_attachment_marker(&with_attachment_marker(caption, n), n), caption);
        }
        // Not our marker: left alone.
        assert_eq!(strip_attachment_marker("oi", 1), "oi");
        assert_eq!(strip_attachment_marker("oi\n[2 imagens]", 1), "oi\n[2 imagens]");
        assert_eq!(strip_attachment_marker("x[imagem]", 1), "x[imagem]");
    }

    #[test]
    fn a_message_without_images_is_byte_identical_to_before() {
        let m = Message { id: MessageId(1), channel_id: ChannelId(2), author: User::new(UserId(3), "a"), content: "oi".into(), created_at_ms: 4, attachments: vec![], mentions: vec![], mention_everyone: false, reply: None, reactions: vec![], edited_at_ms: None, pinned: false };
        assert_eq!(serde_json::to_string(&m).unwrap(), r#"{"id":1,"channel_id":2,"author":{"id":3,"username":"a"},"content":"oi","created_at_ms":4}"#);
    }

    /// `Message` exactly as v0.6.0 had it.
    #[derive(Debug, Deserialize)]
    struct V060Message {
        content: String,
    }

    #[derive(Debug, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum V060ServerEvent {
        MessageCreated { message: V060Message },
    }

    #[test]
    fn an_old_app_reads_the_caption_and_the_marker() {
        let m = Message { id: MessageId(1), channel_id: ChannelId(2), author: User::new(UserId(3), "a"), content: with_attachment_marker("olha isso", 2), created_at_ms: 4, attachments: vec![att(7), att(8)], mentions: vec![], mention_everyone: false, reply: None, reactions: vec![], edited_at_ms: None, pinned: false };
        let json = serde_json::to_string(&ServerEvent::MessageCreated { message: m.clone() }).unwrap();
        assert!(json.contains("\"attachments\":["));
        let V060ServerEvent::MessageCreated { message } = serde_json::from_str::<V060ServerEvent>(&json).unwrap();
        assert_eq!(message.content, "olha isso\n[2 imagens]");
        // A new app gets the images and the bare caption.
        let ServerEvent::MessageCreated { message } = serde_json::from_str::<ServerEvent>(&json).unwrap() else { panic!() };
        assert_eq!(message.attachments.len(), 2);
        assert_eq!(message.caption(), "olha isso");
        assert_eq!(message, m);
    }

    #[test]
    fn old_json_parses_without_images() {
        let m: Message = serde_json::from_str(r#"{"id":1,"channel_id":2,"author":{"id":3,"username":"a"},"content":"[imagem]","created_at_ms":4}"#).unwrap();
        assert!(m.attachments.is_empty());
        assert_eq!(m.caption(), "[imagem]", "without attachments the text is shown as it is");
        let a: Attachment = serde_json::from_str(r#"{"id":1,"mime":"image/jpeg","width":10,"height":20,"size":30}"#).unwrap();
        assert_eq!((a.thumb_w, a.animated, a.hash.as_str()), (0, false, ""));
        assert_eq!((a.sealed, a.nonce.as_str(), a.key_id), (false, "", 0));
    }

    #[test]
    fn wire_shapes() {
        let a = att(5);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            r#"{"id":5,"mime":"image/webp","width":1920,"height":1080,"size":312000,"thumb_w":400,"thumb_h":225,"hash":"ab12"}"#
        );
        let gif = Attachment { animated: true, ..att(6) };
        assert!(serde_json::to_string(&gif).unwrap().contains("\"animated\":true"));
        // A sealed image carries its nonce and key generation; an open one stays byte-identical
        // to the old shape.
        let sealed = Attachment { sealed: true, nonce: "AAAAAAAAAAAAAAAA".into(), key_id: 7, ..att(9) };
        let json = serde_json::to_string(&sealed).unwrap();
        assert!(json.contains(r#""sealed":true"#) && json.contains(r#""nonce":"AAAAAAAAAAAAAAAA""#) && json.contains(r#""key_id":7"#));
        assert_eq!(serde_json::from_str::<Attachment>(&json).unwrap(), sealed);
        assert_eq!(serde_json::to_string(&SendMessageRequest { content: "oi".into(), ..Default::default() }).unwrap(), r#"{"content":"oi"}"#);
        assert_eq!(serde_json::to_string(&SendMessageRequest { content: String::new(), attachments: vec![AttachmentId(1), AttachmentId(2)], ..Default::default() }).unwrap(), r#"{"content":"","attachments":[1,2]}"#);
        let req: crate::DmSendRequest = serde_json::from_str(r#"{"content":"oi"}"#).unwrap();
        assert!(req.attachments.is_empty(), "an old app's DM request has no images");
        assert_eq!(serde_json::to_string(&crate::DmSendRequest { content: "oi".into(), ..Default::default() }).unwrap(), r#"{"content":"oi"}"#);
    }
}
