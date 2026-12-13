//! Clip thumbnails: one NV12 frame (what the capture preview hands over) to a small JPEG.
//!
//! BT.709 limited range, area-averaged downscale, quality 82. No decoder involved: the recorder
//! keeps the newest preview frame and turns it into the card picture when a clip is saved.

use crate::Nv12Frame;

/// Longest side of the stored thumbnail (the hub's box is 400x400).
pub const THUMB_MAX_SIDE: u32 = 400;

/// Encode `frame` as a JPEG fitting inside `max_side`.
pub fn jpeg(frame: &Nv12Frame<'_>, max_side: u32) -> Vec<u8> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let max_side = max_side.clamp(16, 1024) as usize;
    let scale = (w.max(h) as f32 / max_side as f32).max(1.0);
    let ow = ((w as f32 / scale).round() as usize).clamp(1, w);
    let oh = ((h as f32 / scale).round() as usize).clamp(1, h);

    let y = frame.y;
    let uv = frame.uv;
    let ys = frame.y_stride as usize;
    let uvs = frame.uv_stride as usize;
    let mut rgb = Vec::with_capacity(ow * oh * 3);
    let step_x = w as f32 / ow as f32;
    let step_y = h as f32 / oh as f32;
    for oy in 0..oh {
        let sy0 = (oy as f32 * step_y) as usize;
        let sy1 = (((oy + 1) as f32 * step_y) as usize).min(h).max(sy0 + 1);
        for ox in 0..ow {
            let sx0 = (ox as f32 * step_x) as usize;
            let sx1 = (((ox + 1) as f32 * step_x) as usize).min(w).max(sx0 + 1);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for py in sy0..sy1 {
                for px in sx0..sx1 {
                    let yi = py * ys + px;
                    let ci = (py / 2) * uvs + (px / 2) * 2;
                    if yi >= y.len() || ci + 1 >= uv.len() {
                        continue;
                    }
                    let (yy, u, v) = (
                        y[yi] as f32,
                        uv[ci] as f32 - 128.0,
                        uv[ci + 1] as f32 - 128.0,
                    );
                    let c = (yy - 16.0) * (255.0 / 219.0);
                    let (rr, gg, bb) =
                        (c + 1.5748 * v, c - 0.1873 * u - 0.4681 * v, c + 1.8556 * u);
                    r += rr.clamp(0.0, 255.0) as u32;
                    g += gg.clamp(0.0, 255.0) as u32;
                    b += bb.clamp(0.0, 255.0) as u32;
                    n += 1;
                }
            }
            let n = n.max(1);
            rgb.extend_from_slice(&[(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    let mut out = Vec::new();
    match jpeg_encoder::Encoder::new(&mut out, 82).encode(
        &rgb,
        ow as u16,
        oh as u16,
        jpeg_encoder::ColorType::Rgb,
    ) {
        Ok(()) => out,
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_small_jpeg() {
        let (w, h) = (64usize, 36usize);
        let y = vec![126u8; w * h];
        let uv = vec![128u8; (w / 2) * 2 * (h / 2) / 2 * 2];
        let f = Nv12Frame {
            width: w as u32,
            height: h as u32,
            timestamp_us: 0,
            y: &y,
            y_stride: w as u32,
            uv: &uv,
            uv_stride: w as u32,
        };
        let jpg = jpeg(&f, 400);
        assert!(jpg.starts_with(&[0xff, 0xd8]));
        assert!(jpg.len() > 100);
    }

    #[test]
    fn downscales_to_the_box() {
        let (w, h) = (1920usize, 1080usize);
        let y = vec![100u8; w * h];
        let uv = vec![128u8; w * h / 2];
        let f = Nv12Frame {
            width: w as u32,
            height: h as u32,
            timestamp_us: 0,
            y: &y,
            y_stride: w as u32,
            uv: &uv,
            uv_stride: w as u32,
        };
        let jpg = jpeg(&f, 400);
        // SOF0 marker: find the frame header and read the dimensions.
        let mut i = 2;
        let mut dims = None;
        while i + 9 < jpg.len() {
            if jpg[i] != 0xff {
                i += 1;
                continue;
            }
            let m = jpg[i + 1];
            let len = u16::from_be_bytes([jpg[i + 2], jpg[i + 3]]) as usize;
            if m == 0xc0 || m == 0xc2 {
                let hh = u16::from_be_bytes([jpg[i + 5], jpg[i + 6]]);
                let ww = u16::from_be_bytes([jpg[i + 7], jpg[i + 8]]);
                dims = Some((ww, hh));
                break;
            }
            i += 2 + len;
        }
        assert_eq!(dims, Some((400, 225)));
    }
}
