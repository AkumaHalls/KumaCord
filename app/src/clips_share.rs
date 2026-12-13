//! Sharing a clip: the upload behind "Compartilhar" and the download behind a clip card.
//!
//! The hub stores clips and images separately (`/api/attachments/clip`, its own daily allowance),
//! and a clip leaves this machine with the metadata box stripped: the title, the app and the
//! edits are local. With end-to-end encryption on, the whole MP4 and its thumbnail are sealed
//! with the hub key before they go (`E2ee::seal_image`, which is generic over the bytes), so the
//! hub only ever holds ciphertext. A received clip is decoded on the way to disk and gets a
//! metadata box of its own, so the player and the gallery can open it like a local one.
//!
//! Answers travel as [`ShareEv`]s; a download reports its bytes so the player's "Abrindo" dialog
//! can show progress, and both directions honour an [`AtomicBool`] the UI flips on "Cancelar".

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use vox_client_core::hub::{HttpStatusError, HubClient, SealedUpload};
use vox_proto::{
    Attachment, DmSendRequest, SendMessageRequest, ATTACHMENT_MAX_VIDEO_BYTES,
    ATTACHMENT_MAX_VIDEO_MS,
};

use crate::chat_images::{error_text, SentMessage, Target};

/// The clip calls the backend runs ([`crate::backend::Cmd::ClipShare`]).
#[derive(Debug, Clone)]
pub enum ShareCmd {
    /// Upload `path` (already edited) and put it on a message in `target`.
    Upload {
        token: u64,
        target: Target,
        caption: String,
        path: PathBuf,
        cancel: Arc<AtomicBool>,
    },
    /// Download a received attachment to `dst` (the player waits for it).
    Download {
        token: u64,
        att: Attachment,
        dst: PathBuf,
        cancel: Arc<AtomicBool>,
    },
}

impl ShareCmd {
    pub fn offline(self) -> ShareEv {
        let msg = "Sem conexão com o servidor.".to_string();
        match self {
            ShareCmd::Upload { token, .. } => ShareEv::Sent {
                token,
                result: Err(msg),
            },
            ShareCmd::Download { token, .. } => ShareEv::Downloaded {
                token,
                result: Err(msg),
            },
        }
    }
}

#[derive(Debug)]
pub enum ShareEv {
    /// A download's progress (`total` is 0 when the hub does not say).
    Downloading { token: u64, got: u64, total: u64 },
    /// The received clip is on disk and ready for the player.
    Downloaded {
        token: u64,
        result: Result<PathBuf, String>,
    },
    /// The upload's body is about to go (`bytes` in all).
    Uploading { token: u64, bytes: u64 },
    Sent {
        token: u64,
        result: Result<SentMessage, String>,
    },
}

/// One clip on its way up: the file, where it goes and what the message says.
struct Upload {
    token: u64,
    target: Target,
    caption: String,
    path: PathBuf,
}

/// Run one call against the hub; `emit` sends the answers to the UI.
pub async fn run(hub: &HubClient, e2ee: &crate::e2ee::E2ee, cmd: ShareCmd, emit: impl Fn(ShareEv)) {
    match cmd {
        ShareCmd::Upload {
            token,
            target,
            caption,
            path,
            cancel,
        } => {
            let job = Upload {
                token,
                target,
                caption,
                path,
            };
            upload(hub, e2ee, job, &cancel, &emit).await;
        }
        ShareCmd::Download {
            token,
            att,
            dst,
            cancel,
        } => {
            let result = download(hub, e2ee, &att, &dst, token, &cancel, &emit).await;
            emit(ShareEv::Downloaded {
                token,
                result: result.map_err(|e| vox_log::scrub_ips(&format!("{e:#}"))),
            });
        }
    }
}

fn canceled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

async fn upload(
    hub: &HubClient,
    e2ee: &crate::e2ee::E2ee,
    job: Upload,
    cancel: &AtomicBool,
    emit: &impl Fn(ShareEv),
) {
    let Upload {
        token,
        target,
        caption,
        path,
    } = job;
    let fail = |message: String| ShareEv::Sent {
        token,
        result: Err(message),
    };
    if canceled(cancel) {
        emit(fail("Envio cancelado.".into()));
        return;
    }
    // The file is read and stripped off the async runtime (it can be 64 MiB).
    let local = path.clone();
    let prepared = tokio::task::spawn_blocking(move || prepare(&local)).await;
    let (info, bytes, thumb) = match prepared {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => {
            emit(fail(format!("Não consegui ler o clipe: {e:#}")));
            return;
        }
        Err(e) => {
            emit(fail(format!("Não consegui ler o clipe: {e}")));
            return;
        }
    };
    if bytes.len() > ATTACHMENT_MAX_VIDEO_BYTES {
        emit(fail("O clipe é grande demais para compartilhar (o limite é 64 MB). Exporte um trecho menor.".into()));
        return;
    }
    if info.duration_ms == 0 || info.duration_ms > ATTACHMENT_MAX_VIDEO_MS {
        emit(fail(
            "O clipe passa de 3 minutos; exporte um trecho menor para compartilhar.".into(),
        ));
        return;
    }
    let sealed = match e2ee.seal_image(&bytes, thumb.as_deref()) {
        Ok(s) => s,
        Err(msg) => {
            emit(fail(msg));
            return;
        }
    };
    let (main, thumb_bytes) = match &sealed {
        Some(s) => (s.main.as_slice(), s.thumb.as_deref()),
        None => (bytes.as_slice(), thumb.as_deref()),
    };
    let meta = sealed.as_ref().map(|s| SealedUpload {
        nonce: s.nonce.clone(),
        key_id: s.key_id,
        width: info.width,
        height: info.height,
        thumb_w: info.thumb_w,
        thumb_h: info.thumb_h,
        animated: false,
        dur: info.duration_ms,
    });
    // The caption is sealed before the upload: a message that cannot be sealed must not leave
    // the clip on the hub (the same rule as `chat_images::run`).
    let content = match target {
        Target::Channel(ch) => match e2ee.seal_channel(ch, &caption) {
            Ok(c) => c,
            Err(msg) => {
                emit(fail(msg));
                return;
            }
        },
        Target::Dm(dm) => match e2ee.dm_peer(dm) {
            Some(peer) if e2ee.can_seal_dm(peer) => match e2ee.seal_dm(dm, peer, &caption) {
                Ok(c) => c,
                Err(_) => {
                    emit(fail("Com a criptografia ligada, a legenda fica grande demais para uma linha. Divida em duas.".into()));
                    return;
                }
            },
            _ if e2ee.is_supported() => {
                emit(fail(
                    "A chave da outra pessoa ainda nao chegou neste computador. O app busca sozinho a cada 15 segundos; se ela usa uma versao antiga, peca para atualizar o app dela."
                        .into(),
                ));
                return;
            }
            _ => caption.clone(),
        },
    };
    if canceled(cancel) {
        emit(fail("Envio cancelado.".into()));
        return;
    }
    emit(ShareEv::Uploading {
        token,
        bytes: main.len() as u64,
    });
    let att = match hub.upload_clip(main, thumb_bytes, meta.as_ref()).await {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "clip upload failed");
            emit(fail(upload_error(&e)));
            return;
        }
    };
    if canceled(cancel) {
        emit(fail("Envio cancelado.".into()));
        return;
    }
    let sent = match target {
        Target::Channel(ch) => {
            let req = SendMessageRequest {
                content,
                attachments: vec![att.id],
                ..Default::default()
            };
            hub.send_channel_request(ch, &req).await.map(|mut m| {
                m.content = e2ee.open_channel(ch, m.author.id, &m.content, 0, 1);
                SentMessage::Channel(Box::new(m))
            })
        }
        Target::Dm(dm) => {
            let req = DmSendRequest {
                content,
                attachments: vec![att.id],
                reply_to: None,
            };
            hub.send_dm_request(dm, &req).await.map(|mut m| {
                m.content = e2ee.open_dm(dm, m.author.id, &m.content, 0, 1);
                SentMessage::Dm(Box::new(m))
            })
        }
    };
    match sent {
        Ok(m) => {
            tracing::info!(attachment = att.id.0, "clip shared");
            // "Postado" in the gallery: the marker is this file's own box (the hub copy carries
            // no metadata at all). A failure here must not turn a sent clip into an error.
            let original = path.clone();
            match tokio::task::spawn_blocking(move || mark_posted(&original)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "clip shared, but the local box was not marked")
                }
                Err(e) => {
                    tracing::warn!(error = %e, "clip shared, but the local box was not marked")
                }
            }
            emit(ShareEv::Sent {
                token,
                result: Ok(m),
            });
        }
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "clip message failed");
            emit(fail(error_text(&e)));
        }
    }
}

/// Put `posted` in the local clip's metadata box (what the gallery's "Postado" pill reads).
fn mark_posted(path: &Path) -> Result<()> {
    let mut data = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let Some(mut meta) = vox_capture::clips::mp4::read_meta_bytes(&data) else {
        return Ok(());
    };
    if meta.posted {
        return Ok(());
    }
    meta.posted = true;
    vox_capture::clips::mp4::update_meta_bytes(&mut data, &meta)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    std::fs::write(path, &data).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// What the upload needs from the file on disk: the stripped MP4, the thumbnail beside it and
/// the shape the card will show.
struct Prepared {
    duration_ms: u64,
    width: u32,
    height: u32,
    thumb_w: u32,
    thumb_h: u32,
}

fn prepare(path: &Path) -> Result<(Prepared, Vec<u8>, Option<Vec<u8>>)> {
    let data = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let meta = vox_capture::clips::mp4::read_meta_bytes(&data);
    let bytes = if meta.is_some() {
        vox_capture::clips::mp4::stripped_bytes(&data).map_err(|e| anyhow::anyhow!("{e}"))?
    } else {
        data
    };
    let info = vox_capture::clips::MediaInfo::open(path, meta.as_ref().map_or(0, |m| m.fps))
        .ok_or_else(|| anyhow::anyhow!("nao consegui ler o video do clipe"))?;
    let thumb = std::fs::read(path.with_extension("jpg"))
        .ok()
        .or_else(|| std::fs::read(path.with_extension("jpeg")).ok());
    let (tw, th) = thumb
        .as_deref()
        .and_then(thumb_size)
        .unwrap_or((info.width.min(400), info.width.min(400) * 9 / 16));
    let duration_ms = meta
        .as_ref()
        .map_or(info.duration_ms, |m| m.edit.length_ms(info.duration_ms));
    Ok((
        Prepared {
            duration_ms,
            width: info.width,
            height: info.height,
            thumb_w: tw.max(1),
            thumb_h: th.max(1),
        },
        bytes,
        thumb,
    ))
}

/// A JPEG's size, straight from its marker segments (no decode: the recorder's thumbnails are
/// baseline and small, but a file from elsewhere is still checked defensively).
fn thumb_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 9 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = data[i + 1];
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        }
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        i = i.checked_add(2 + len)?;
    }
    None
}

async fn download(
    hub: &HubClient,
    e2ee: &crate::e2ee::E2ee,
    att: &Attachment,
    dst: &Path,
    token: u64,
    cancel: &AtomicBool,
    emit: &impl Fn(ShareEv),
) -> Result<PathBuf> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let tmp = dst.with_extension("mp4.part");
    let mut resp = hub.attachment_stream(att.id).await?;
    let total = resp.content_length().unwrap_or(0);
    let mut file =
        std::fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
    let mut got = 0u64;
    let mut last_report = 0u64;
    use std::io::Write as _;
    while let Some(chunk) = resp.chunk().await.context("clip download body")? {
        if canceled(cancel) {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            anyhow::bail!("download cancelado");
        }
        file.write_all(&chunk)
            .with_context(|| format!("write {}", tmp.display()))?;
        got += chunk.len() as u64;
        // Stop at the cap as the bytes arrive: a chunked answer has no `Content-Length` to trust,
        // and a bad server must not be able to fill this disk before the check after the loop.
        if got > vox_client_core::hub::MAX_CLIP_DOWNLOAD_BYTES as u64 {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            anyhow::bail!("clip download: larger than any stored clip can be");
        }
        if got - last_report >= 256 * 1024 {
            last_report = got;
            emit(ShareEv::Downloading { token, got, total });
        }
    }
    drop(file);
    emit(ShareEv::Downloading {
        token,
        got,
        total: total.max(got),
    });
    // A sealed clip is opened whole (the format is one AEAD body) and only then written.
    let plain = if att.sealed {
        let body = std::fs::read(&tmp).with_context(|| format!("read {}", tmp.display()))?;
        let nonce = vox_client_core::crypto::parse_attachment_nonce(&att.nonce)
            .ok_or_else(|| anyhow::anyhow!("o clipe selado veio com um nonce inválido"))?;
        let opened = e2ee.open_image(att.key_id, &nonce, b"main", &body).ok_or_else(|| {
            anyhow::anyhow!("o clipe está selado e a chave deste servidor ainda não chegou neste computador")
        })?;
        let _ = std::fs::remove_file(&tmp);
        opened
    } else {
        std::fs::read(&tmp).with_context(|| format!("read {}", tmp.display()))?
    };
    // The player reads the metadata box; a received clip gets one naming its origin.
    let mut meta = vox_capture::clips::mp4::read_meta_bytes(&plain).unwrap_or_else(|| {
        let (w, h) = (att.width.max(1), att.height.max(1));
        vox_capture::clips::ClipMeta::new(
            "Compartilhado".into(),
            w,
            h,
            0,
            att.duration_ms.max(1),
            vox_capture::clips::ClipMethod::Manual,
        )
    });
    meta.posted = true;
    let mut plain = plain;
    vox_capture::clips::mp4::update_meta_bytes(&mut plain, &meta)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    std::fs::write(dst, &plain).with_context(|| format!("write {}", dst.display()))?;
    let _ = std::fs::remove_file(&tmp);
    Ok(dst.to_path_buf())
}

/// The attachment a just-sent clip message carries (the clip itself).
pub fn sent_attachment(m: &SentMessage) -> Option<&Attachment> {
    match m {
        SentMessage::Channel(x) => x.attachments.first(),
        SentMessage::Dm(x) => x.attachments.first(),
    }
}

/// The HTTP status behind a failed upload, for the sheet's sentence ([`error_text`] covers the
/// common ones; this names a clip-specific daily limit).
pub fn upload_error(e: &anyhow::Error) -> String {
    match e.downcast_ref::<HttpStatusError>() {
        Some(s) if s.status == 429 && s.message == vox_proto::ERR_CLIP_DAILY => {
            "Você chegou ao limite diário de clipes deste servidor. Tente de novo amanhã.".into()
        }
        Some(s) if s.status == 507 => {
            "O servidor está sem espaço para clipes. Avise quem hospeda.".into()
        }
        _ => error_text(e),
    }
}
