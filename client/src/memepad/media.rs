//! В сеть уходят только файлы изображений. У статики убираем метаданные и
//! уменьшаем разрешение. Ограничения на декодирование действуют и на приёме.
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use std::io::{Cursor, Read};
use std::path::Path;

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_PIXELS: u64 = 12_000_000;
pub type Frames = Vec<(RgbaImage, u32)>;

fn limits(side: u32) -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(side);
    l.max_image_height = Some(side);
    l.max_alloc = Some(96 << 20);
    l
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>, String> {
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
            return Err("Анимация больше 2 МиБ".into());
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
        if out.get_ref().len() <= MAX_BYTES {
            return Ok(out.into_inner());
        }
    }
    Err("Не удалось сжать изображение".into())
}

fn animation<'a>(mut decoder: impl AnimationDecoder<'a> + ImageDecoder) -> Result<Frames, String> {
    decoder.set_limits(limits(2048)).map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    let mut frames = vec![];
    for frame in decoder.into_frames() {
        if frames.len() >= 250 || (frames.len() as u64 + 1) * w as u64 * h as u64 > MAX_PIXELS {
            return Err("Слишком большая анимация · сократи или уменьши её".into());
        }
        let frame = frame.map_err(|e| e.to_string())?;
        let (a, b) = frame.delay().numer_denom_ms();
        let pixels = frame.into_buffer();
        if pixels.dimensions() != (w, h) || w == 0 || h == 0 {
            return Err("Неверный размер кадра".into());
        }
        frames.push((pixels, (a / b.max(1)).clamp(20, 5000)));
    }
    if frames.is_empty() {
        return Err("Нет кадров".into());
    }
    Ok(frames)
}

pub fn decode(bytes: &[u8]) -> Result<Frames, String> {
    if bytes.len() > MAX_BYTES {
        return Err("Больше 2 МиБ".into());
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
    Ok(vec![(img, 5000)])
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
            assert_eq!(decode(&bytes).unwrap()[0].0.dimensions(), (8, 8));
        }
        bytes.clear();
        image::codecs::gif::GifEncoder::new(&mut bytes)
            .encode_frames([image::Frame::new(frame.clone()), image::Frame::new(frame)])
            .unwrap();
        assert_eq!(decode(&bytes).unwrap().len(), 2);
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_err());
        assert!(decode(b"GIF89a").is_err());
        bytes.clear();
        RgbaImage::new(2049, 2).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();
        assert!(decode(&bytes).is_err());
    }
}
