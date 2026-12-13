// Temporary: writes the MP4 fixtures the hub's clip tests use (real output of the clip muxer,
// with and without the metadata box). Run with `cargo run -p vox-capture --example gen_clip_fixture`.
use vox_capture::clips::meta::{ClipMeta, ClipMethod};
use vox_capture::clips::mp4::{self, AacConfig, AudioSample, AudioTrack, VideoConfig, VideoSample};

fn fake_keyframe() -> Vec<u8> {
    let sps = [0x67u8, 0x42, 0x00, 0x1e, 0x95, 0xa8, 0x14, 0x01, 0x6e, 0x9b, 0x80];
    let pps = [0x68u8, 0xce, 0x3c, 0x80];
    let idr = [0x65u8, 0x88, 0x84, 0x00, 0x21];
    let mut v = Vec::new();
    for n in [sps.as_slice(), pps.as_slice(), idr.as_slice()] {
        v.extend_from_slice(&[0, 0, 0, 1]);
        v.extend_from_slice(n);
    }
    v
}

fn fake_p() -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&[0, 0, 1]);
    v.extend_from_slice(&[0x41, 0x9a, 0x22, 0x33]);
    v
}

fn main() {
    let key = fake_keyframe();
    let p = fake_p();
    let fps = 30u32;
    let frames = 90usize; // 3 s
    let t0 = 5_000_000i64;
    let mut video = Vec::new();
    for i in 0..frames {
        let data = if i == 0 { &key } else { &p };
        video.push(VideoSample { data, keyframe: i == 0, ts_us: t0 + (i as i64) * 1_000_000 / i64::from(fps) });
    }
    let cfg = AacConfig { sample_rate: 48_000, channels: 2, asc: vec![0x11, 0x90], bitrate: 128_000 };
    let frame = [0x21u8, 0x10, 0x05, 0x60];
    let mut audio = Vec::new();
    for i in 0..(3000 / 21 + 2) {
        audio.push(AudioSample { data: &frame, ts_us: t0 + i * 21_333 });
    }
    let tracks = [AudioTrack { cfg: &cfg, samples: &audio }];
    let meta = ClipMeta::new("Teste".into(), 1280, 720, fps, 3000, ClipMethod::Manual);
    let bytes = mp4::mux(VideoConfig { width: 1280, height: 720, fps }, &video, &tracks, &meta).expect("mux");
    let stripped = mp4::stripped_bytes(&bytes).expect("strip");
    let dir = std::path::Path::new("hub/tests/fixtures");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("clip.mp4"), &stripped).unwrap();
    std::fs::write(dir.join("clip-with-meta.mp4"), &bytes).unwrap();
    let probe = mp4::probe_bytes(&stripped).expect("probe");
    println!("wrote {} bytes ({} with meta); probe {probe:?}", stripped.len(), bytes.len());
}
