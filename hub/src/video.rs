//! Checking an uploaded clip: an MP4 the hub can serve by byte ranges.
//!
//! The app writes the file (see `vox_capture::clips`), so the hub does not re-encode: it reads
//! the ISO-BMFF headers and refuses anything that is not exactly the shape it can serve:
//!
//! - `ftyp` first, then `moov` **before** `mdat` (faststart: the index travels in front, so a
//!   player seeks without waiting for the whole body);
//! - one `mvhd` with a real duration ([`ATTACHMENT_MAX_VIDEO_MS`] at most);
//! - one video track (`avc1` / `avc3`, up to 4096 px) and at most three audio tracks;
//! - no `moof` (fragmented), no `udta` / `meta` (they carry metadata), no top-level `uuid`
//!   (the app's own box; it holds the clip's title and must be stripped before sharing);
//! - at most [`ATTACHMENT_MAX_VIDEO_BYTES`].
//!
//! This is a *validation* of headers, not a media parser: nothing is decoded, so a file that
//! passes still has to be played by the receiver to matter. Every read is bounds-checked against
//! the buffer, every loop advances by at least eight bytes, and each container holds at most
//! [`MAX_BOXES`] boxes, so a hostile file cannot make the hub spin or allocate past a fixed
//! bound.

use vox_proto::{ATTACHMENT_MAX_VIDEO_BYTES, ATTACHMENT_MAX_VIDEO_MS, ATTACHMENT_MAX_VIDEO_TRACKS};

/// Boxes accepted in a single container. A real `moov` has a few dozen; the cap keeps a hostile
/// file full of tiny boxes from making `walk` allocate megabytes per upload.
const MAX_BOXES: usize = 4096;

/// What the headers say about a clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipInfo {
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    /// Video + audio tracks.
    pub tracks: usize,
}

/// Why an upload was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not an MP4, or a codec the hub does not serve.
    Unsupported,
    /// Broken boxes, missing pieces, fragmented, or not faststart.
    Damaged,
    /// Bigger than [`ATTACHMENT_MAX_VIDEO_BYTES`].
    TooBig,
    /// Longer than [`ATTACHMENT_MAX_VIDEO_MS`].
    Duration,
    /// A video track wider or taller than 4096 px (or zero).
    Dimensions,
    /// No video track, or more than [`ATTACHMENT_MAX_VIDEO_TRACKS`] tracks.
    Tracks,
    /// Carries metadata (`udta` / `meta` / top-level `uuid`): strip it before sharing.
    Metadata,
}

#[derive(Debug, Clone, Copy)]
struct B {
    kind: [u8; 4],
    /// First byte after the box.
    end: usize,
    /// First byte of the payload (after the size / type / largesize header).
    payload: usize,
}

fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn be64(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// The boxes in `b[at..limit]`; `None` when any of them is truncated or a size is nonsense.
fn walk(b: &[u8], mut at: usize, limit: usize) -> Option<Vec<B>> {
    let limit = limit.min(b.len());
    let mut out = Vec::new();
    while at + 8 <= limit {
        let size32 = be32(b, at)? as usize;
        let kind: [u8; 4] = b.get(at + 4..at + 8)?.try_into().ok()?;
        let (size, header) = match size32 {
            // A box that runs to the end of its container.
            0 => (limit.checked_sub(at)?, 8),
            1 => (usize::try_from(be64(b, at + 8)?).ok()?, 16),
            n => (n, 8),
        };
        if size < header {
            return None;
        }
        let end = at.checked_add(size)?;
        if end > limit {
            return None;
        }
        if out.len() >= MAX_BOXES {
            return None;
        }
        out.push(B {
            kind,
            end,
            payload: at + header,
        });
        at = end;
    }
    // Trailing bytes that cannot hold a box header are junk (unless the container is empty).
    if at != limit {
        return None;
    }
    Some(out)
}

/// The `hdlr` handler type of an `mdia` box.
fn handler(b: &[u8], mdia: B) -> Option<[u8; 4]> {
    let kids = walk(b, mdia.payload, mdia.end)?;
    let hdlr = kids.iter().find(|k| &k.kind == b"hdlr")?;
    // Full box (4) + pre_defined (4), then the handler type.
    b.get(hdlr.payload + 8..hdlr.payload + 12)?.try_into().ok()
}

/// The first sample entry's format of a track (`stsd` inside `mdia/minf/stbl`).
fn sample_format(b: &[u8], mdia: B) -> Option<[u8; 4]> {
    let kids = walk(b, mdia.payload, mdia.end)?;
    let minf = *kids.iter().find(|k| &k.kind == b"minf")?;
    let kids = walk(b, minf.payload, minf.end)?;
    let stbl = *kids.iter().find(|k| &k.kind == b"stbl")?;
    let kids = walk(b, stbl.payload, stbl.end)?;
    let stsd = *kids.iter().find(|k| &k.kind == b"stsd")?;
    // Full box (4) + entry count (4), then size (4) + format (4).
    b.get(stsd.payload + 12..stsd.payload + 16)?.try_into().ok()
}

/// `tkhd`'s width and height (16.16 fixed point, the last eight bytes of both versions).
fn track_size(b: &[u8], tkhd: B) -> Option<(u32, u32)> {
    if tkhd.end < tkhd.payload + 8 {
        return None;
    }
    let w = be32(b, tkhd.end - 8)? >> 16;
    let h = be32(b, tkhd.end - 4)? >> 16;
    Some((w, h))
}

/// Length in milliseconds from `mvhd` (version 0 or 1).
fn movie_duration_ms(b: &[u8], mvhd: B) -> Option<u64> {
    let v = *b.get(mvhd.payload)?;
    let (timescale, duration) = if v == 1 {
        (be32(b, mvhd.payload + 20)?, be64(b, mvhd.payload + 24)?)
    } else {
        (
            be32(b, mvhd.payload + 12)?,
            u64::from(be32(b, mvhd.payload + 16)?),
        )
    };
    if timescale == 0 {
        return None;
    }
    Some(duration.saturating_mul(1000) / u64::from(timescale))
}

/// Check an uploaded clip.
pub fn check(bytes: &[u8]) -> Result<ClipInfo, Refusal> {
    if bytes.len() > ATTACHMENT_MAX_VIDEO_BYTES {
        return Err(Refusal::TooBig);
    }
    if bytes.len() < 16 || &bytes[4..8] != b"ftyp" {
        return Err(Refusal::Unsupported);
    }
    let top = walk(bytes, 0, bytes.len()).ok_or(Refusal::Damaged)?;
    if top.first().is_none_or(|b| &b.kind != b"ftyp") {
        return Err(Refusal::Unsupported);
    }
    let (mut moov, mut mdat, mut seen_mdat) = (None, None, false);
    for bx in &top {
        match &bx.kind {
            b"ftyp" | b"free" | b"skip" | b"wide" => {}
            // The app's metadata box: it names the clip and must never leave the machine.
            b"uuid" => return Err(Refusal::Metadata),
            b"moov" => {
                if moov.replace(*bx).is_some() || seen_mdat {
                    return Err(Refusal::Damaged);
                }
            }
            b"mdat" => {
                if mdat.replace(*bx).is_some() {
                    return Err(Refusal::Damaged);
                }
                seen_mdat = true;
            }
            b"moof" => return Err(Refusal::Unsupported),
            _ => return Err(Refusal::Unsupported),
        }
    }
    let moov = moov.ok_or(Refusal::Damaged)?;
    let mdat = mdat.ok_or(Refusal::Damaged)?;
    if mdat.end == mdat.payload {
        return Err(Refusal::Damaged);
    }

    let kids = walk(bytes, moov.payload, moov.end).ok_or(Refusal::Damaged)?;
    let mut mvhd = None;
    let mut traks = Vec::new();
    for k in kids {
        match &k.kind {
            b"mvhd" => {
                if mvhd.replace(k).is_some() {
                    return Err(Refusal::Damaged);
                }
            }
            b"trak" => traks.push(k),
            // Metadata containers: the file is not anonymous.
            b"udta" | b"meta" => return Err(Refusal::Metadata),
            b"mvex" => return Err(Refusal::Unsupported),
            _ => {}
        }
    }
    let duration_ms =
        movie_duration_ms(bytes, mvhd.ok_or(Refusal::Damaged)?).ok_or(Refusal::Damaged)?;
    if duration_ms == 0 {
        return Err(Refusal::Damaged);
    }
    if duration_ms > ATTACHMENT_MAX_VIDEO_MS {
        return Err(Refusal::Duration);
    }
    if traks.is_empty() || traks.len() > ATTACHMENT_MAX_VIDEO_TRACKS {
        return Err(Refusal::Tracks);
    }

    let (mut video, mut width, mut height) = (0u32, 0u32, 0u32);
    for t in &traks {
        let tkhd = walk(bytes, t.payload, t.end)
            .and_then(|k| k.into_iter().find(|b| &b.kind == b"tkhd"))
            .ok_or(Refusal::Damaged)?;
        let mdia = walk(bytes, t.payload, t.end)
            .and_then(|k| k.into_iter().find(|b| &b.kind == b"mdia"))
            .ok_or(Refusal::Damaged)?;
        match handler(bytes, mdia).ok_or(Refusal::Damaged)? {
            ref h if h == b"vide" => {
                video += 1;
                if video > 1 {
                    return Err(Refusal::Tracks);
                }
                let (w, h) = track_size(bytes, tkhd).ok_or(Refusal::Damaged)?;
                if w == 0 || h == 0 || w > 4096 || h > 4096 {
                    return Err(Refusal::Dimensions);
                }
                (width, height) = (w, h);
                // H.264 only: the recorder writes `avc1`; `avc3` is the same bitstream without
                // the parameter sets in the sample entry.
                match sample_format(bytes, mdia).ok_or(Refusal::Damaged)? {
                    ref f if f == b"avc1" || f == b"avc3" => {}
                    _ => return Err(Refusal::Unsupported),
                }
            }
            ref h if h == b"soun" => {}
            _ => return Err(Refusal::Unsupported),
        }
    }
    if video != 1 {
        return Err(Refusal::Tracks);
    }
    Ok(ClipInfo {
        duration_ms,
        width,
        height,
        tracks: traks.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be(n: usize) -> [u8; 4] {
        (n as u32).to_be_bytes()
    }

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = be(8 + payload.len()).to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(payload);
        v
    }

    fn full(v: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = ((u32::from(v) << 24) | flags).to_be_bytes().to_vec();
        p.extend_from_slice(payload);
        p
    }

    fn mvhd(duration: u32, timescale: u32) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend(0u32.to_be_bytes()); // creation
        p.extend(0u32.to_be_bytes()); // modification
        p.extend(timescale.to_be_bytes());
        p.extend(duration.to_be_bytes());
        p.extend([0u8; 80]); // rate, volume, matrix, next id, ...
        bx(b"mvhd", &full(0, 0, &p))
    }

    fn tkhd(width: u32, height: u32) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend([0u8; 76]); // times, id, layer, volume, matrix
        p.extend((width << 16).to_be_bytes());
        p.extend((height << 16).to_be_bytes());
        bx(b"tkhd", &full(0, 3, &p))
    }

    fn hdlr(handler: &[u8; 4]) -> Vec<u8> {
        let mut p = 0u32.to_be_bytes().to_vec(); // pre_defined
        p.extend_from_slice(handler);
        let mut tail = vec![0u8; 12];
        tail.extend_from_slice(b"nome\0");
        p.extend(tail);
        bx(b"hdlr", &full(0, 0, &p))
    }

    fn stsd(format: &[u8; 4]) -> Vec<u8> {
        let mut entry = be(8 + 4).to_vec();
        entry.extend_from_slice(format);
        entry.extend([0u8; 4]);
        let mut p = be(1).to_vec();
        p.extend(entry);
        bx(b"stsd", &full(0, 0, &p))
    }

    fn trak(handler_kind: &[u8; 4], w: u32, h: u32, codec: &[u8; 4]) -> Vec<u8> {
        let stbl = bx(b"stbl", &stsd(codec));
        let minf = bx(b"minf", &stbl);
        let mut mdia = Vec::new();
        mdia.extend(hdlr(handler_kind));
        mdia.extend(minf);
        let mut p = tkhd(w, h);
        p.extend(bx(b"mdia", &mdia));
        bx(b"trak", &p)
    }

    fn file(duration_ms: u32, tracks: Vec<Vec<u8>>) -> Vec<u8> {
        let ftyp = {
            let mut p = b"isom".to_vec();
            p.extend(0u16.to_be_bytes());
            p.extend(b"isomiso2avc1mp41");
            bx(b"ftyp", &p)
        };
        let mut moov = mvhd(duration_ms, 1000);
        for t in tracks {
            moov.extend(t);
        }
        let mdat = bx(b"mdat", &[0u8; 128]);
        let mut out = ftyp;
        out.extend(bx(b"moov", &moov));
        out.extend(mdat);
        out
    }

    fn good() -> Vec<u8> {
        file(
            30_000,
            vec![
                trak(b"vide", 1920, 1080, b"avc1"),
                trak(b"soun", 0, 0, b"mp4a"),
                trak(b"soun", 0, 0, b"mp4a"),
            ],
        )
    }

    #[test]
    fn the_real_muxer_output_is_accepted() {
        // `hub/tests/fixtures/clip.mp4`: the real output of the clip muxer
        // (`crates/vox-capture/examples/gen_clip_fixture.rs`), metadata box stripped.
        let bytes: &[u8] = include_bytes!("../tests/fixtures/clip.mp4");
        assert_eq!(
            check(bytes).unwrap(),
            ClipInfo {
                duration_ms: 3071,
                width: 1280,
                height: 720,
                tracks: 2
            }
        );
        // The same export before stripping: the `uuid` box names the clip and must not be shared.
        let with_meta: &[u8] = include_bytes!("../tests/fixtures/clip-with-meta.mp4");
        assert_eq!(check(with_meta).unwrap_err(), Refusal::Metadata);
        // Truncated anywhere near the end is refused, never panics.
        for cut in [bytes.len() - 1, bytes.len() - 40, bytes.len() / 2] {
            assert!(check(&bytes[..cut]).is_err());
        }
    }

    #[test]
    fn a_faststart_avc_file_is_accepted() {
        let info = check(&good()).unwrap();
        assert_eq!(
            info,
            ClipInfo {
                duration_ms: 30_000,
                width: 1920,
                height: 1080,
                tracks: 3
            }
        );
    }

    #[test]
    fn junk_and_non_mp4_are_refused() {
        assert_eq!(check(b"").unwrap_err(), Refusal::Unsupported);
        assert_eq!(
            check(b"\xff\xd8\xff\xe0jpeg").unwrap_err(),
            Refusal::Unsupported
        );
        assert_eq!(
            check(b"RIFF\0\0\0\0WEBPVP8 ").unwrap_err(),
            Refusal::Unsupported
        );
        let mut cut = good();
        cut.truncate(cut.len() - 20);
        assert_eq!(check(&cut).unwrap_err(), Refusal::Damaged);
        let mut bad = good();
        bad[0] = 0xff; // absurd top-level size
        assert_eq!(check(&bad).unwrap_err(), Refusal::Damaged);
    }

    #[test]
    fn mdat_before_moov_is_not_servable() {
        let f = {
            let mut p = b"isom".to_vec();
            p.extend(0u16.to_be_bytes());
            p.extend(b"isomiso2avc1mp41");
            bx(b"ftyp", &p)
        };
        let mdat = bx(b"mdat", &[0u8; 64]);
        let mut moov = mvhd(1000, 1000);
        moov.extend(trak(b"vide", 640, 360, b"avc1"));
        let mut out = f;
        out.extend(mdat);
        out.extend(bx(b"moov", &moov));
        assert_eq!(check(&out).unwrap_err(), Refusal::Damaged);
    }

    #[test]
    fn metadata_boxes_are_refused() {
        let with_uuid = {
            let mut p = vec![0u8; 16];
            p.extend(b"{\"t\":\"x\"}");
            let mut v = good();
            v.extend(bx(b"uuid", &p));
            v
        };
        assert_eq!(check(&with_uuid).unwrap_err(), Refusal::Metadata);
        // `udta` inside moov.
        let f = {
            let mut p = b"isom".to_vec();
            p.extend(0u16.to_be_bytes());
            p.extend(b"isomiso2avc1mp41");
            let mut v = bx(b"ftyp", &p);
            let mut moov = mvhd(1000, 1000);
            moov.extend(trak(b"vide", 640, 360, b"avc1"));
            moov.extend(bx(b"udta", b"secret"));
            v.extend(bx(b"moov", &moov));
            v.extend(bx(b"mdat", &[0u8; 32]));
            v
        };
        assert_eq!(check(&f).unwrap_err(), Refusal::Metadata);
    }

    #[test]
    fn a_container_with_too_many_boxes_is_refused_not_allocated() {
        let ftyp = {
            let mut p = b"isom".to_vec();
            p.extend(0u16.to_be_bytes());
            p.extend(b"isomiso2avc1mp41");
            bx(b"ftyp", &p)
        };
        let mut moov = mvhd(1000, 1000);
        moov.extend(trak(b"vide", 640, 360, b"avc1"));
        for _ in 0..(MAX_BOXES + 8) {
            moov.extend(bx(b"free", &[]));
        }
        let mut f = ftyp;
        f.extend(bx(b"moov", &moov));
        f.extend(bx(b"mdat", &[0u8; 64]));
        assert_eq!(check(&f).unwrap_err(), Refusal::Damaged);
    }

    #[test]
    fn limits_are_enforced() {
        assert_eq!(
            check(&file(0, vec![trak(b"vide", 640, 360, b"avc1")])).unwrap_err(),
            Refusal::Damaged
        );
        assert_eq!(
            check(&file(180_001, vec![trak(b"vide", 640, 360, b"avc1")])).unwrap_err(),
            Refusal::Duration
        );
        assert_eq!(
            check(&file(1000, vec![trak(b"vide", 5000, 360, b"avc1")])).unwrap_err(),
            Refusal::Dimensions
        );
        assert_eq!(check(&file(1000, vec![])).unwrap_err(), Refusal::Tracks);
        let four_audio = file(
            1000,
            vec![
                trak(b"vide", 640, 360, b"avc1"),
                trak(b"soun", 0, 0, b"mp4a"),
                trak(b"soun", 0, 0, b"mp4a"),
                trak(b"soun", 0, 0, b"mp4a"),
            ],
        );
        assert!(
            check(&four_audio).is_ok(),
            "one video + three audio is the recorder's shape"
        );
        let five = file(
            1000,
            vec![
                trak(b"vide", 640, 360, b"avc1"),
                trak(b"soun", 0, 0, b"mp4a"),
                trak(b"soun", 0, 0, b"mp4a"),
                trak(b"soun", 0, 0, b"mp4a"),
                trak(b"soun", 0, 0, b"mp4a"),
            ],
        );
        assert_eq!(check(&five).unwrap_err(), Refusal::Tracks);
        assert_eq!(
            check(&file(1000, vec![trak(b"vide", 640, 360, b"hvc1")])).unwrap_err(),
            Refusal::Unsupported
        );
        assert_eq!(
            check(&file(
                1000,
                vec![
                    trak(b"vide", 640, 360, b"avc1"),
                    trak(b"vide", 320, 240, b"avc1")
                ]
            ))
            .unwrap_err(),
            Refusal::Tracks
        );
    }
}
