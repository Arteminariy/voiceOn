//! Звук мема хранится в самом слоте. На проводе перед картинкой идут
//! сигнатура, длина PCM в байтах (BE) и моно PCM16LE 48 кГц.
//! Немой мем — обычная картинка, совместимая со старыми клиентами.
use super::media;
use std::sync::Arc;
use voiceon_core::pad::Pad;

const MAGIC: &[u8] = b"VOM1";
pub const MAX_PACKET_BYTES: usize = media::MAX_BYTES + 8 + 2 * media::MAX_SAMPLES;
pub const PREVIEW: usize = 0;
pub const INCOMING: usize = 1;
pub const SENT: usize = 2;

pub fn pack(image: &[u8], samples: &[f32]) -> Vec<u8> {
    let n = samples.len().min(media::MAX_SAMPLES);
    if n == 0 {
        return image.to_vec();
    }
    let mut data = Vec::with_capacity(8 + 2 * n + image.len());
    data.extend(MAGIC);
    data.extend(((n * 2) as u32).to_be_bytes());
    for sample in &samples[..n] {
        data.extend(((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    data.extend(image);
    data
}

pub fn split(data: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let (image, pcm) = if let Some(body) = data.strip_prefix(MAGIC) {
        let (size, rest) = body.split_first_chunk::<4>().ok_or("Нет размера звука")?;
        let n = u32::from_be_bytes(*size) as usize;
        if n == 0 || n > media::MAX_SAMPLES * 2 || !n.is_multiple_of(2) || n >= rest.len() {
            return Err("Неверная длина звука".into());
        }
        (&rest[n..], &rest[..n])
    } else {
        (data, &[][..])
    };
    if image.is_empty() || image.len() > media::MAX_BYTES {
        return Err("Неверный размер мема".into());
    }
    Ok((image, pcm))
}

pub fn decode_pcm(pcm: &[u8]) -> Vec<f32> {
    pcm.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0).collect()
}

/// Для выбранного адресата не отправляем даже байты скрытой дорожки.
pub fn outgoing(data: Arc<Vec<u8>>, audible: bool, tenths: u8) -> Arc<Vec<u8>> {
    let Ok((image, pcm)) = split(&data) else { return data };
    let n = if audible { media::samples(tenths) * 2 } else { 0 };
    if pcm.len() <= n {
        data
    } else if n == 0 {
        Arc::new(image.to_vec())
    } else {
        let mut bytes = Vec::with_capacity(8 + n + image.len());
        bytes.extend(MAGIC);
        bytes.extend((n as u32).to_be_bytes());
        bytes.extend(&pcm[..n]);
        bytes.extend(image);
        Arc::new(bytes)
    }
}

#[derive(Clone)]
pub struct Output {
    pub pad: Arc<Pad>,
    pub channel: usize,
    pub gain: f32,
}

impl Output {
    pub fn play(&self, pcm: &[u8], tenths: u8) {
        let end = media::samples(tenths).min(pcm.len() / 2);
        let mut samples = decode_pcm(&pcm[..end * 2]);
        for s in &mut samples {
            *s *= self.gain;
        }
        self.pad.preview(self.channel, Arc::new(samples), 0, end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_changes_apply_during_playback_on_all_meme_channels() {
        let data = pack(b"image", &[0.5; 3]);
        let (_, pcm) = split(&data).unwrap();
        let pad = Arc::new(Pad::new());
        for channel in [PREVIEW, SENT, INCOMING] {
            let gain = if channel == INCOMING { 0.5 } else { 1.0 };
            Output { pad: pad.clone(), channel, gain }.play(pcm, 1);
            for volume in [0.2, 0.0, 0.4] {
                pad.set_gain(volume);
                let mut out = [0.0];
                pad.mix_monitor(&mut out, false);
                assert!((out[0] - 0.5 * gain * volume).abs() < 0.001);
            }
        }
    }

    #[test]
    fn bounded_audio_private_send_and_monitor_only() {
        let data = Arc::new(pack(b"image", &vec![0.25; media::MAX_SAMPLES + 1]));
        let (image, pcm) = split(&data).unwrap();
        assert_eq!(image, b"image");
        assert_eq!(pcm.len(), 2 * media::MAX_SAMPLES);
        assert_eq!(&*outgoing(data.clone(), false, 1), b"image");
        let short = outgoing(data.clone(), true, 1);
        assert_eq!(split(&short).unwrap().1.len(), 9600);
        let pad = Arc::new(Pad::new());
        let output = Output { pad: pad.clone(), channel: INCOMING, gain: 0.5 };
        output.play(pcm, 1);
        output.play(pcm, 1);
        let mut out = [0.0; 4801];
        assert!(!pad.mix_tx(&mut out, false));
        pad.mix_monitor(&mut out, false);
        assert!((out[0] - 0.125).abs() < 0.001);
        assert_eq!(out[4800], 0.);
        assert!(!pad.any_active());
        assert!(split(b"VOM1").is_err());
        assert!(split(b"VOM1\0\0\0\x01xx").is_err());
        assert!(split(b"VOM1\xff\xff\xff\xff").is_err());
    }
}
