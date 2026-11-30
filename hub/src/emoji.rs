//! Custom emojis (v1.2, Discord-style): the server's own images, used as `:name:` in messages
//! and as reactions. The whole feature is small on purpose:
//!
//! - storage is one table (`custom_emojis`): the name, who uploaded it and the image bytes
//!   (always a square 128x128 PNG, produced here — an upload is decoded under the same
//!   untrusted-image limits as avatars and re-encoded, so nothing of the original file survives);
//! - `GET /api/emojis` lists them (everybody), `GET /api/emojis/{id}` serves the image (the id is
//!   never reused, so clients cache it forever); adding one needs
//!   [`vox_proto::perm::CREATE_EMOJIS`] *or* [`vox_proto::perm::MANAGE_EMOJIS`], and renaming or
//!   deleting an existing one needs `MANAGE_EMOJIS` (Discord's create/manage split);
//! - every change broadcasts [`vox_proto::ServerEvent::EmojisChanged`] and the `Ready` snapshot
//!   carries the list.
//!
//! The message text is untouched: `:name:` travels as ordinary characters (an older hub stores
//! them literally, an older client shows the token), and the app draws the image when it knows
//! the name.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use image::imageops::FilterType;
use image::{DynamicImage, ImageEncoder};
use rusqlite::Connection;
use serde::Deserialize;
use vox_proto::{perm, CustomEmoji, EmojiRenameRequest, OkResponse};

use crate::api::{ApiErr, ApiResult, Authed};
use crate::linkpreview::thumb::ThumbError;
use crate::state::AppState;

/// Most custom emojis one server may store.
pub const EMOJI_MAX_PER_SERVER: i64 = 250;
/// The largest file accepted for an upload (the stored PNG is far smaller).
pub const EMOJI_MAX_UPLOAD_BYTES: usize = 1024 * 1024;
/// The square the image is normalised to. 128 is what Discord serves at 1x for messages.
pub const EMOJI_SIDE: u32 = 128;

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS custom_emojis (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            animated INTEGER NOT NULL DEFAULT 0,
            uploader_id INTEGER,
            created_at_ms INTEGER NOT NULL,
            png BLOB NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS custom_emojis_name ON custom_emojis(name COLLATE NOCASE);",
    )
}

/// Normalise an upload: decode under the untrusted-image limits, centre-crop to a square,
/// resize to [`EMOJI_SIDE`] and encode as PNG (transparency is part of every emoji).
pub fn process(bytes: &[u8]) -> Result<Vec<u8>, ThumbError> {
    let img = crate::linkpreview::thumb::decode_untrusted(bytes)?;
    let still: DynamicImage = img.resize_to_fill(EMOJI_SIDE, EMOJI_SIDE, FilterType::Lanczos3);
    drop(img);
    let rgba = still.to_rgba8();
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(rgba.as_raw(), rgba.width(), rgba.height(), image::ExtendedColorType::Rgba8)
        .map_err(|_| ThumbError::Decode)?;
    Ok(out)
}

/// The one spelling of an emoji name: lowercase, `[a-z0-9_]`, 2-32 characters (no colons).
fn clean_name(raw: &str) -> Result<String, ApiErr> {
    let name = raw.trim().trim_matches(':').to_ascii_lowercase();
    let ok = (2..=32).contains(&name.chars().count())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !ok {
        return Err(ApiErr::new(
            StatusCode::BAD_REQUEST,
            "o nome do emoji precisa de 2 a 32 caracteres: letras minúsculas, números e _",
        ));
    }
    Ok(name)
}

/// `403` for a caller without the bit.
fn forbidden() -> ApiErr {
    ApiErr::new(StatusCode::FORBIDDEN, "sem permissão para isso")
}

fn rejection(e: BytesRejection) -> ApiErr {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiErr::new(e.status(), format!("imagem grande demais (no máximo {} MB)", EMOJI_MAX_UPLOAD_BYTES / (1024 * 1024)))
    } else {
        ApiErr::new(StatusCode::BAD_REQUEST, "não foi possível ler o corpo do pedido")
    }
}

fn refusal(e: ThumbError) -> ApiErr {
    match e {
        ThumbError::Unsupported => ApiErr::new(StatusCode::BAD_REQUEST, "formato não suportado (use PNG, JPEG, WebP ou GIF)"),
        ThumbError::TooLarge => ApiErr::new(StatusCode::BAD_REQUEST, "a imagem é grande demais"),
        ThumbError::Decode => ApiErr::new(StatusCode::BAD_REQUEST, "não foi possível ler a imagem (arquivo danificado?)"),
    }
}

/// The new list, stored and broadcast to everybody.
async fn announce(s: &AppState) -> Result<Vec<CustomEmoji>, ApiErr> {
    let list = s.db.call(|c| crate::db::list_emojis(c)).await?;
    s.set_emojis(list.clone());
    Ok(list)
}

/// v1.3: does this reaction name one of the server's emojis? A unicode emoji always does; a
/// `:name:` token only when the server has that emoji (so a reaction can never be a dead token).
pub async fn exists(s: &AppState, emoji: &str) -> Result<bool, ApiErr> {
    let Some(token) = vox_proto::clean_custom_emoji_token(emoji) else {
        return Ok(true);
    };
    let name = token.trim_matches(':').to_string();
    let taken = s.db.call(move |c| crate::db::emoji_name_taken(c, &name, None)).await?;
    Ok(taken)
}

/// `400` for a `:name:` the server does not have.
pub fn unknown() -> ApiErr {
    ApiErr::new(StatusCode::BAD_REQUEST, "esse emoji nao existe no servidor")
}

/// `GET /api/emojis`: the whole list (everybody logged in).
pub async fn list(State(s): State<AppState>, _: Authed) -> ApiResult<Vec<CustomEmoji>> {
    Ok(Json(s.db.call(|c| crate::db::list_emojis(c)).await?))
}

/// `GET /api/emojis/{id}`: the stored PNG, immutable per id.
pub async fn image(State(s): State<AppState>, _: Authed, Path(id): Path<i64>) -> Result<Response, ApiErr> {
    let png = s.db.call(move |c| crate::db::emoji_png(c, id)).await?;
    let Some(png) = png else {
        return Err(ApiErr::new(StatusCode::NOT_FOUND, "emoji não encontrado"));
    };
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        png,
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct UploadQuery {
    pub name: String,
}

/// `POST /api/emojis?name=foo` (body: the image bytes): upload. Discord separates *creating*
/// an expression (`CREATE_GUILD_EXPRESSIONS`) from *managing* the rest
/// (`MANAGE_GUILD_EXPRESSIONS`); either one lets somebody add a new emoji here, exactly like there.
pub async fn upload(State(s): State<AppState>, me: Authed, Query(q): Query<UploadQuery>, body: Result<Bytes, BytesRejection>) -> ApiResult<CustomEmoji> {
    if !crate::perms::may_any(&s, &me.user, me.role, perm::CREATE_EMOJIS | perm::MANAGE_EMOJIS).await {
        return Err(forbidden());
    }
    let bytes = body.map_err(rejection)?;
    if bytes.is_empty() {
        return Err(ApiErr::new(StatusCode::BAD_REQUEST, "corpo vazio"));
    }
    let name = clean_name(&q.name)?;
    let count = s.db.call(|c| crate::db::emoji_count(c)).await?;
    if count >= EMOJI_MAX_PER_SERVER {
        return Err(ApiErr::new(StatusCode::BAD_REQUEST, format!("o servidor já tem {EMOJI_MAX_PER_SERVER} emojis")));
    }
    if s.db.call({ let name = name.clone(); move |c| crate::db::emoji_name_taken(c, &name, None) }).await? {
        return Err(ApiErr::new(StatusCode::CONFLICT, "já existe um emoji com esse nome"));
    }
    let slot = s.avatars.decodes.clone().acquire_owned().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    let (len, who) = (bytes.len(), me.user.id);
    let png = crate::util::spawn_blocking_with(slot, move || process(&bytes))
        .await
        .map_err(|_| ApiErr::new(StatusCode::BAD_REQUEST, "não foi possível ler a imagem (arquivo danificado?)"))?
        .map_err(|e| {
            tracing::info!(user = %me.user.username, len, ?e, "emoji refused");
            refusal(e)
        })?;
    let png_len = png.len();
    let saved = s
        .db
        .call({ let name = name.clone(); move |c| crate::db::create_emoji(c, &name, false, Some(who), &png) })
        .await?;
    let list = announce(&s).await?;
    tracing::info!(user = %me.user.username, name = %saved.name, bytes = png_len, total = list.len(), "emoji saved");
    Ok(Json(saved))
}

/// `POST /api/emojis/{id}/rename`.
pub async fn rename(State(s): State<AppState>, me: Authed, Path(id): Path<i64>, body: Result<Json<EmojiRenameRequest>, axum::extract::rejection::JsonRejection>) -> ApiResult<OkResponse> {
    let Json(req) = body?;
    if !crate::perms::may(&s, &me.user, me.role, perm::MANAGE_EMOJIS).await {
        return Err(forbidden());
    }
    let name = clean_name(&req.name)?;
    if s.db.call({ let name = name.clone(); move |c| crate::db::emoji_name_taken(c, &name, Some(id)) }).await? {
        return Err(ApiErr::new(StatusCode::CONFLICT, "já existe um emoji com esse nome"));
    }
    if !s.db.call({ let name = name.clone(); move |c| crate::db::rename_emoji(c, id, &name) }).await? {
        return Err(ApiErr::new(StatusCode::NOT_FOUND, "emoji não encontrado"));
    }
    announce(&s).await?;
    Ok(Json(OkResponse { ok: true }))
}

/// `DELETE /api/emojis/{id}`: messages keep the `:name:` text (it just stops rendering).
pub async fn delete(State(s): State<AppState>, me: Authed, Path(id): Path<i64>) -> ApiResult<OkResponse> {
    if !crate::perms::may(&s, &me.user, me.role, perm::MANAGE_EMOJIS).await {
        return Err(forbidden());
    }
    if !s.db.call(move |c| crate::db::delete_emoji(c, id)).await? {
        return Err(ApiErr::new(StatusCode::NOT_FOUND, "emoji não encontrado"));
    }
    announce(&s).await?;
    Ok(Json(OkResponse { ok: true }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn names_are_the_discord_shape() {
        assert_eq!(clean_name(" KumaHi ").unwrap(), "kumahi");
        assert_eq!(clean_name(":kuma_hi:").unwrap(), "kuma_hi");
        assert!(clean_name("a").is_err());
        assert!(clean_name("kuma hi").is_err());
        assert!(clean_name("kuma-hi").is_err());
        assert!(clean_name(&"x".repeat(33)).is_err());
    }

    #[test]
    fn uploads_become_a_square_png() {
        let src = image::RgbaImage::from_fn(300, 100, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 40, 255]));
        let mut raw = Vec::new();
        image::codecs::png::PngEncoder::new(Cursor::new(&mut raw)).write_image(src.as_raw(), 300, 100, image::ExtendedColorType::Rgba8).unwrap();
        let png = process(&raw).unwrap();
        assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']);
        let out = image::load_from_memory(&png).unwrap();
        assert_eq!((out.width(), out.height()), (EMOJI_SIDE, EMOJI_SIDE));
    }

    #[test]
    fn damaged_files_are_refused() {
        assert!(process(b"not an image at all").is_err());
    }
}
