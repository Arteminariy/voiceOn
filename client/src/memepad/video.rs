//! FFmpeg запускается только при выборе локального файла. На принимающей
//! стороне и при повторном открытии используются обычные WebP и PCM.
use super::media;
use crate::soundpad::import::prepare_clip;
use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub fn format(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" | "mov" => Some("mov"),
        "webm" => Some("matroska"),
        _ => None,
    }
}

pub fn import(path: &Path, format: &str) -> Result<(Vec<u8>, Vec<f32>), String> {
    if path.metadata().map_err(|e| e.to_string())?.len() > media::MAX_BYTES as u64 {
        return Err("Видео больше 10 МиБ".into());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let webp = dir.path().join("clip.webp");
    let audio = dir.path().join("clip.pcm");
    let seconds = (media::MAX_TENTHS / 10).to_string();
    // Без аудиопотока FFmpeg отклоняет -map 0:a:0 до кодирования.
    let mut with_audio = true;
    loop {
        let mut run = Command::new("ffmpeg");
        let filters = concat!(
            "fps=20:start_time=0,",
            "scale=w='min(iw,800)':h='min(ih,800)':force_original_aspect_ratio=decrease:force_divisible_by=2"
        );
        run.args(["-nostdin", "-y", "-filter_threads", "2", "-v", "error", "-protocol_whitelist", "file"])
            .args(["-f", format, "-threads", "4", "-i"])
            .arg(path)
            .args(["-map", "0:V:0", "-t", &seconds, "-vf", filters])
            .args(["-c:v", "libwebp_anim", "-quality", "75", "-compression_level", "2"])
            .arg(&webp);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            run.creation_flags(0x08000000);
        }
        if with_audio {
            run.args([
                "-map",
                "0:a:0",
                "-t",
                &seconds,
                "-af",
                "aresample=async=1:first_pts=0",
                "-ac",
                "1",
                "-ar",
                "48000",
                "-f",
                "s16le",
            ])
            .arg(&audio);
        }
        let mut child = run
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Для импорта видео установи FFmpeg и добавь его в PATH")?;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            if start.elapsed() > Duration::from_secs(45) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Не удалось обработать видео за 45 секунд".into());
            }
            std::thread::sleep(Duration::from_millis(40));
        };
        if status.success() {
            break;
        }
        if !with_audio || audio.exists() {
            return Err("Не удалось прочитать видео. Попробуй MP4 (H.264 + AAC) и FFmpeg с libwebp_anim".into());
        }
        with_audio = false;
    }
    let sound = if with_audio {
        let raw = std::fs::read(audio).map_err(|e| e.to_string())?;
        let samples = super::sound::decode_pcm(&raw);
        prepare_clip(&samples, 0.0, 5.0)
    } else {
        Vec::new()
    };
    Ok((media::load(&webp)?, sound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memepad::{Change, load, sound};

    #[test]
    fn oversized_video_rejected_before_launch() {
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len((media::MAX_BYTES + 1) as u64).unwrap();
        assert!(import(file.path(), "mov").unwrap_err().contains("10 МиБ"));
    }

    #[test]
    #[ignore = "requires FFmpeg and VOICEON_TEST_VIDEO pointing at a short video"]
    fn import_local_video() {
        let path = std::path::PathBuf::from(std::env::var_os("VOICEON_TEST_VIDEO").unwrap());
        let slot = load(0, Some(path)).unwrap();
        let (visual, pcm) = sound::split(&slot.bytes).unwrap();
        assert_eq!(!pcm.is_empty(), std::env::var_os("VOICEON_TEST_AUDIO").is_some());
        assert!(pcm.len() <= media::MAX_SAMPLES * 2);
        let mut frames = media::Player::new(visual).unwrap();
        let mut count = 1;
        while frames.advance(false).unwrap() {
            count += 1;
        }
        assert!(count > 1 && count <= 100);
        assert!(frames.image.width().max(frames.image.height()) <= 800);
        let Change::Media { duration, .. } = slot.change else { panic!() };
        assert_eq!(duration.unwrap() as u32, frames.until.div_ceil(100).min(50));
        eprintln!("{count} frames, {} ms, {} bytes, {} audio samples", frames.until, visual.len(), pcm.len() / 2);
    }
}
