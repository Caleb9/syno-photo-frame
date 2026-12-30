//! Silent video previews on the existing SDL canvas.
use std::{
    fs::File,
    io::{self, Read, Seek},
    process::{Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, ensure};
use image::{DynamicImage, RgbImage};

use crate::{
    cli::Rotation,
    sdl::{Sdl, TextureIndex},
};

pub(crate) const MAX_BYTES: u64 = 32 * 1024 * 1024;

// MP4 metadata can be at the end. An anonymous, seekable file lets FFmpeg
// read it without exposing a share URL or holding the whole clip in RAM.
pub(crate) fn buffer(reader: impl Read) -> Result<File> {
    let mut file = tempfile::tempfile()?;
    let n = io::copy(&mut reader.take(MAX_BYTES + 1), &mut file)?;
    ensure!((1..=MAX_BYTES).contains(&n), "Empty or oversized video");
    file.rewind()?;
    Ok(file)
}

fn filter(w: u32, h: u32, rotation: Rotation) -> String {
    let rotate = match rotation {
        Rotation::D0 => "",
        Rotation::D90 => "transpose=clock,",
        Rotation::D180 => "hflip,vflip,",
        Rotation::D270 => "transpose=cclock,",
    };
    format!(
        "fps=15,{rotate}scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    )
}

pub(crate) fn play(
    file: File,
    sdl: &mut impl Sdl,
    rotation: Rotation,
    limit: Duration,
) -> Result<DynamicImage> {
    let (w, h) = sdl.size();
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "fd",
            "-f",
            "mov",
            "-fd",
            "0",
            "-i",
            "fd:",
            "-an",
            "-sn",
            "-dn",
            "-vf",
            &filter(w, h, rotation),
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(file)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stream = child.stdout.take().expect("piped FFmpeg stdout");
    // Keep only one pending frame. A blocked decoder must not block SDL quit events.
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        loop {
            let mut frame = RgbImage::new(w, h);
            if stream.read_exact(frame.as_mut()).is_err() || tx.send(frame).is_err() {
                break;
            }
        }
    });
    let result = (|| {
        let start = Instant::now();
        let mut last = None;
        let mut next = start;
        while start.elapsed() < limit {
            sdl.handle_quit_event()?;
            let tick = Duration::from_millis(16);
            if Instant::now() < next {
                std::thread::sleep(tick.min(next.saturating_duration_since(Instant::now())));
                continue;
            }
            match rx.recv_timeout(tick) {
                Ok(frame) => {
                    sdl.update_texture(frame.as_raw(), TextureIndex::Current)?;
                    sdl.copy_texture_to_canvas(TextureIndex::Current)?;
                    sdl.present_canvas();
                    last = Some(DynamicImage::ImageRgb8(frame));
                    next = Instant::now() + Duration::from_secs_f64(1.0 / 15.0);
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => continue,
            }
        }
        last.ok_or_else(|| anyhow!("FFmpeg returned no frames"))
    })();
    drop(rx);
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdl::MockSdl;

    #[test]
    #[ignore = "requires FFmpeg 7 or newer"]
    fn quit_during_video_propagates_to_the_slideshow() {
        let mut sdl = MockSdl::new();
        sdl.expect_size().return_const((64, 48));
        sdl.expect_handle_quit_event()
            .once()
            .return_once(|| Err(crate::QuitEvent));
        let err = play(
            tempfile::tempfile().unwrap(),
            &mut sdl,
            Rotation::D0,
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(err.is::<crate::QuitEvent>());
    }

    #[test]
    #[ignore = "requires FFmpeg 7 or newer"]
    fn a_non_video_response_never_replaces_the_thumbnail() {
        let mut sdl = MockSdl::new();
        sdl.expect_size().return_const((64, 48));
        sdl.expect_handle_quit_event().returning(|| Ok(()));
        let file = buffer(&b"{}"[..]).unwrap();
        assert!(play(file, &mut sdl, Rotation::D0, Duration::from_secs(5)).is_err());
    }

    #[test]
    fn buffer_is_rewound_and_bounded() {
        let mut data = Vec::new();
        buffer(&b"clip"[..])
            .unwrap()
            .read_to_end(&mut data)
            .unwrap();
        assert_eq!(data, b"clip");
        assert!(buffer(io::empty()).is_err());
        assert!(buffer(io::repeat(0)).is_err());
    }

    #[test]
    #[ignore = "requires FFmpeg 7 or newer"]
    fn plays_short_mp4_on_existing_canvas() {
        check_playback(&["-movflags", "frag_keyframe+empty_moov", "pipe:1"]);
    }

    #[test]
    #[ignore = "requires FFmpeg 7 or newer"]
    fn plays_mp4_with_metadata_at_the_end() {
        // A seekable output lets the muxer write the index after the media.
        check_playback(&["-fd", "1", "fd:"]);
    }

    fn check_playback(output: &[&str]) {
        let mut clip = tempfile::tempfile().unwrap();
        let status = Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=red:s=64x48:d=0.4",
                "-an",
                "-c:v",
                "mpeg4",
                "-f",
                "mp4",
            ])
            .args(output)
            .stdout(clip.try_clone().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
        clip.rewind().unwrap();
        let mut sdl = MockSdl::new();
        sdl.expect_size().return_const((48, 64));
        sdl.expect_handle_quit_event().returning(|| Ok(()));
        sdl.expect_update_texture()
            .times(6)
            .returning(|bytes, index| {
                assert_eq!(bytes.len(), 48 * 64 * 3);
                assert_eq!(index, TextureIndex::Current);
                assert!(bytes[0] > 200 && bytes[1] < 20 && bytes[2] < 20);
                Ok(())
            });
        sdl.expect_copy_texture_to_canvas()
            .times(6)
            .returning(|_| Ok(()));
        sdl.expect_present_canvas().times(6).return_const(());
        play(clip, &mut sdl, Rotation::D90, Duration::from_secs(10)).unwrap();
    }
}
