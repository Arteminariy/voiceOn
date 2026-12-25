//! Только выбранные локальные файлы. FFmpeg извлекает первый кадр для разметки,
//! затем до 15 секунд выбранного участка без аудио и остальной части экрана.
use super::{
    Settings,
    scan::{N, Point, detect},
};
use image::{RgbImage, imageops::FilterType};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) const FPS: usize = 20;
const FRAME: usize = N * N * 3;
pub(super) const SECONDS: usize = 15;

pub(super) struct Source {
    pub image: RgbImage,
    pub video: Option<PathBuf>,
}

pub(super) struct Frame {
    pub rgb: Vec<u8>,
    pub points: Vec<Point>,
}

// Оба контакта проходят тот же детектор, что и кадры из файла.
pub(super) fn demo_frame(i: usize) -> Frame {
    let mut image = RgbImage::from_pixel(N as u32, N as u32, image::Rgb([7, 24, 24]));
    let t = i as f32 / FPS as f32;
    for (x, y) in [(141, 60), (96 + (61. * (1.7 * t).sin()) as i32, 143)] {
        for u in -4i32..=4 {
            for v in -4i32..=4 {
                if u * u + v * v <= 16 {
                    image.put_pixel((x + u) as u32, (y + v) as u32, image::Rgb([253, 61, 55]));
                }
            }
        }
    }
    let rgb = image.into_raw();
    Frame { points: detect(&rgb, false), rgb }
}

fn ffmpeg(path: &Path, filter: &str, out: &Path, preview: bool) -> Result<(), String> {
    let format = match path.extension().and_then(|v| v.to_str()).unwrap_or_default().to_ascii_lowercase().as_str()
    {
        "mp4" | "mov" => "mov",
        "webm" | "mkv" => "matroska",
        _ => return Err("Выбери PNG, JPEG, MP4, MOV, MKV или WebM".into()),
    };
    let mut cmd = Command::new("ffmpeg");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-filter_threads",
        "2",
        "-protocol_whitelist",
        "file",
        "-f",
        format,
        "-threads",
        "3",
        "-i",
    ])
    .arg(path)
    .args(["-map", "0:V:0", "-an", "-vf", filter]);
    if preview {
        cmd.args(["-frames:v", "1", "-c:v", "png"]);
    } else {
        cmd.args(["-frames:v", &(FPS * SECONDS).to_string(), "-pix_fmt", "rgb24", "-f", "rawvideo"]);
    }
    let mut child = cmd.arg(out).stderr(Stdio::null()).spawn().map_err(|_| "Для видео нужен FFmpeg в PATH")?;
    let start = Instant::now();
    loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            return if s.success() {
                Ok(())
            } else {
                Err("Не удалось прочитать видео".into())
            };
        }
        if start.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Превышено время обработки видео".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn read_image(path: &Path) -> Result<RgbImage, String> {
    let mut reader = image::ImageReader::open(path).map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(192 << 20);
    reader.limits(limits);
    let im = reader.decode().map_err(|e| e.to_string())?;
    if im.width() < 64 || im.height() < 64 {
        return Err("Слишком маленькое изображение".into());
    }
    Ok(im.into_rgb8())
}

impl Source {
    pub fn load(path: PathBuf) -> Result<Self, String> {
        if !path.is_file() {
            return Err("Нужен локальный файл".into());
        }
        if matches!(image::ImageFormat::from_path(&path), Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg)) {
            return Ok(Self { image: read_image(&path)?, video: None });
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let out = dir.path().join("hud.png");
        ffmpeg(&path, "scale=w='min(iw,3840)':h=-2", &out, true)?;
        Ok(Self { image: read_image(&out)?, video: Some(path) })
    }

    pub fn frames(&self, cfg: Settings) -> Result<Vec<Frame>, String> {
        let (w, h) = self.image.dimensions();
        let (x, y, n) = cfg.bounds(w, h);
        let raw = if let Some(path) = &self.video {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let out = dir.path().join("radar.rgb");
            ffmpeg(
                path,
                &format!("fps={FPS},scale={w}:{h},crop={n}:{n}:{x}:{y}:exact=1,scale={N}:{N}"),
                &out,
                false,
            )?;
            std::fs::read(out).map_err(|e| e.to_string())?
        } else {
            let crop = image::imageops::crop_imm(&self.image, x, y, n, n);
            image::imageops::resize(&*crop, N as u32, N as u32, FilterType::Triangle).into_raw()
        };
        if raw.is_empty() || raw.len() % FRAME != 0 {
            return Err("Нет кадров радара".into());
        }
        Ok(raw
            .chunks_exact(FRAME)
            .map(|rgb| Frame { rgb: rgb.to_vec(), points: detect(rgb, cfg.square) })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Нужен FFmpeg"]
    fn video_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("contact.mp4");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:s=640x480:r=20:d=1,drawbox=x=40:y=40:w=6:h=6:color=red:t=fill",
                    "-c:v",
                    "mpeg4"
                ])
                .arg(&file)
                .status()
                .unwrap()
                .success()
        );
        let src = Source::load(file).unwrap();
        let frames = src.frames(Settings { left: 0., top: 0., size: 25., ..Default::default() }).unwrap();
        assert_eq!(frames.len(), FPS);
        assert!(frames.iter().all(|f| f.points.len() == 1));
    }
}

#[test]
#[ignore = "VOICEON_SONAR_SHOT указывает на локальный скриншот CS2"]
fn screenshot_check() {
    let src = Source::load(std::env::var_os("VOICEON_SONAR_SHOT").unwrap().into()).unwrap();
    let cfg = super::hud::fit(&src.image, Settings::default());
    let (w, h) = src.image.dimensions();
    eprintln!("Границы {:?}, квадрат {}", cfg.bounds(w, h), cfg.square);
    let frames = src.frames(cfg).unwrap();
    assert_eq!(frames.len(), 1);
    eprintln!("Размер {:?}, кандидаты {:?}", src.image.dimensions(), frames[0].points);
}
