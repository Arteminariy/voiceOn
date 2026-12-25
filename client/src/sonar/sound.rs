//! Эффекты в формате саундпада, моно 48 кГц. Номер 0 сохраняет старое звучание.
use std::f32::consts::TAU;

pub const NAMES: [&str; 6] =
    ["Исходный", "Подлодка", "Глубина", "Свист с понижением", "Двойной импульс", "Металлическое эхо"];

pub fn synth(id: u8) -> Vec<f32> {
    // Несущая, начальное отклонение частоты, время скольжения, атака, выдержка,
    // скорость затухания, интервал отражения и его уровень.
    let (hz, bend, slide, attack, hold, decay, delay, reflection): (f32, f32, f32, f32, f32, f32, usize, f32) =
        match id {
            1 => (835., 27., 0.018, 0.008, 0.106, 7., 10608, 0.36),
            2 => (420., -39., 0.045, 0.017, 0.058, 4.6, 13824, 0.31),
            3 => (690., 800., 0.088, 0.005, 0.04, 6.8, 9360, 0.24),
            4 => (1310., -80., 0.006, 0.002, 0.022, 45., 12000, 0.18),
            5 => (1030., 100., 0.009, 0.001, 0., 6.3, 7392, 0.38),
            _ => (965., 0., 1., 0.004, 0., 12., 5200, 0.29),
        };
    let len = match id {
        0 => 33600,
        4 => 38400,
        _ => 76800,
    };
    let mut pcm = vec![0f32; len];
    for i in 0..len {
        let t = i as f32 / 48000.;
        let u = if id == 4 && t >= 0.135 { t - 0.135 } else { t };
        let phase = TAU * (hz * u + bend * slide * (1. - (-u / slide).exp()));
        let wave = phase.sin()
            + match id {
                0 => 0.16 * (TAU * 1940. * t).sin(),
                1 => 0.12 * (phase * 1.005).sin(),
                2 => 0.24 * (phase * 2.016).sin() + 0.12 * (phase * 0.5).sin(),
                5 => 0.42 * (phase * 1.473).sin() * (-14. * u).exp() + 0.26 * (phase * 1.007).sin(),
                _ => 0.,
            };
        let level = match id {
            1 => 0.22,
            2 => 0.25,
            4 => 0.40,
            5 => 0.24,
            _ => 0.32,
        };
        let mut sample = level * wave * (u / attack).min(1.) * (-decay * (u - hold).max(0.)).exp();
        if i >= delay {
            sample += reflection * pcm[i - delay];
        }
        let late = if id == 0 { 9100 } else { delay + 4175 };
        if i >= late {
            sample += 0.12 * pcm[i - late];
        }
        pcm[i] = sample * ((len - i) as f32 / 960.).min(1.);
    }
    pcm
}

#[test]
fn presets_have_headroom_and_fade_out() {
    for id in 0..NAMES.len() {
        let samples = synth(id as u8);
        let peak = samples.iter().copied().map(f32::abs).fold(0., f32::max);
        assert!((0.15..0.85).contains(&peak));
        assert_eq!(samples[0], 0.);
        assert!(samples.last().unwrap().abs() < 0.001);
    }
}
