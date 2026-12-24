//! Видео при импорте становится WebP. У статики убираем метаданные и
//! уменьшаем разрешение. Ограничения на декодирование действуют и на приёме.
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use std::io::{Cursor, Read};
use std::path::Path;

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
const MAX_STATIC: usize = 2 << 20;
pub const MAX_TENTHS: u8 = 50;
pub const MAX_SAMPLES: usize = MAX_TENTHS as usize * crate::mixer::SAMPLE_RATE as usize / 10;
pub fn samples(tenths: u8) -> usize {
    tenths.clamp(1, MAX_TENTHS) as usize * crate::mixer::SAMPLE_RATE as usize / 10
}
type Frames<'a> = Box<dyn Iterator<Item = Result<(RgbaImage, u32), String>> + 'a>;

fn limits(side: u32) -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(side);
    l.max_image_height = Some(side);
    l.max_alloc = Some(96 << 20);
    l
}

pub fn read(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let mut bytes = vec![];
    std::fs::File::open(path)
        .and_then(|f| f.take(max as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > max {
        return Err(format!("Лимит файла — {} МиБ", max >> 20));
    }
    Ok(bytes)
}

pub fn load(path: &Path) -> Result<Vec<u8>, String> {
    read(path, MAX_BYTES)
}

pub fn import(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = read(path, 16 << 20)?;
    let mut reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    reader.limits(limits(8192));
    if reader.format() == Some(ImageFormat::Gif)
        || (reader.format() == Some(ImageFormat::WebP)
            && image::codecs::webp::WebPDecoder::new(Cursor::new(&bytes)).is_ok_and(|d| d.has_animation()))
    {
        if bytes.len() > MAX_BYTES {
            return Err("Анимация больше 10 МиБ".into());
        }
        return Ok(bytes);
    }
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    for bound in [1600, 960, 640] {
        let scaled = img.thumbnail(bound.min(img.width()), bound.min(img.height()));
        let mut out = Cursor::new(Vec::new());
        if scaled.color().has_alpha() {
            scaled.to_rgba8().write_to(&mut out, ImageFormat::Png).map_err(|e| e.to_string())?;
        } else {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
                .encode_image(&scaled.to_rgb8())
                .map_err(|e| e.to_string())?;
        }
        if out.get_ref().len() <= MAX_STATIC {
            return Ok(out.into_inner());
        }
    }
    Err("Не удалось сжать изображение".into())
}

// Храним только текущий кадр. За пять секунд при минимальной задержке
// 20 мс проигрыватель запрашивает не больше 250 кадров.
fn animation<'a>(mut decoder: impl AnimationDecoder<'a> + ImageDecoder) -> Result<Frames<'a>, String> {
    decoder.set_limits(limits(2048)).map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    Ok(Box::new(decoder.into_frames().map(move |frame| {
        let frame = frame.map_err(|e| e.to_string())?;
        let (a, b) = frame.delay().numer_denom_ms();
        let pixels = frame.into_buffer();
        if pixels.dimensions() != (w, h) || w == 0 || h == 0 {
            return Err("Неверный размер кадра".into());
        }
        Ok((pixels, (a / b.max(1)).clamp(20, 5000)))
    })))
}

fn decode(bytes: &[u8]) -> Result<Frames<'_>, String> {
    if bytes.len() > MAX_BYTES {
        return Err("Больше 10 МиБ".into());
    }
    let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
    match format {
        ImageFormat::Gif => {
            return animation(image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?);
        }
        ImageFormat::WebP => {
            let dec = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
            if dec.has_animation() {
                return animation(dec);
            }
        }
        ImageFormat::Jpeg | ImageFormat::Png => (),
        _ => return Err("Нужен PNG, JPG, GIF или WebP".into()),
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits(2048));
    let img = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
    if img.width() == 0 || img.height() == 0 {
        return Err("Пустое изображение".into());
    }
    Ok(Box::new(std::iter::once(Ok((img, 5000)))))
}

pub struct Player<'a> {
    bytes: &'a [u8],
    frames: Frames<'a>,
    pub image: RgbaImage,
    pub until: u32,
}

impl<'a> Player<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, String> {
        let mut frames = decode(bytes)?;
        let (image, until) = frames.next().ok_or("Нет кадров")??;
        Ok(Self { bytes, frames, image, until })
    }

    pub fn advance(&mut self, repeat: bool) -> Result<bool, String> {
        let frame = match self.frames.next() {
            Some(frame) => frame,
            None if repeat => {
                self.frames = decode(self.bytes)?;
                self.frames.next().ok_or("Нет кадров")?
            }
            None => return Ok(false),
        };
        let (image, delay) = frame?;
        self.image = image;
        self.until += delay;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_static_and_animated_decoding() {
        let mut bytes = Vec::new();
        let frame = RgbaImage::new(8, 8);
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            bytes.clear();
            DynamicImage::ImageRgba8(frame.clone()).write_to(&mut Cursor::new(&mut bytes), format).unwrap();
            assert_eq!(Player::new(&bytes).unwrap().image.dimensions(), (8, 8));
        }
        bytes.clear();
        image::codecs::gif::GifEncoder::new(&mut bytes)
            .encode_frames([image::Frame::new(frame.clone()), image::Frame::new(frame)])
            .unwrap();
        let mut player = Player::new(&bytes).unwrap();
        assert!(player.advance(false).unwrap());
        assert!(!player.advance(false).unwrap());
        assert!(player.advance(true).unwrap());
        assert_eq!(player.until, 60);
        drop(player);
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_err());
        assert!(decode(b"GIF89a").is_err());
        bytes.clear();
        RgbaImage::new(2049, 2).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();
        assert!(decode(&bytes).is_err());
    }
}

#[test]
fn gif_at_limit_and_over_limit() {
    let mut bytes = vec![];
    image::codecs::gif::GifEncoder::new(&mut bytes)
        .encode_frame(image::Frame::new(RgbaImage::new(32, 32)))
        .unwrap();
    bytes.resize(MAX_BYTES, 0);
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &bytes).unwrap();
    let data = import(file.path()).unwrap();
    assert_eq!(data.len(), 10 << 20);
    assert!(Player::new(&data).is_ok());
    file.as_file().set_len((MAX_BYTES + 1) as u64).unwrap();
    assert!(import(file.path()).is_err());
}
