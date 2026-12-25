//! Один маленький снимок клиентской области. За пределы кадра уходят только
//! геометрия, факт пересечения и координаты отметок для следующего отсчёта.
use super::{
    Settings,
    scan::{self, N, Point},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Radar {
    pub bounds: (u32, u32, u32),
    pub square: bool,
}

impl Radar {
    pub fn predicted(settings: Settings, w: u32, h: u32) -> Self {
        Self { bounds: settings.bounds(w, h), square: settings.square }
    }

    fn circle(self) -> Self {
        // У обоих вариантов единый центр. Маска круга 250, квадрат 290 при 1080p.
        let (x, y, n) = self.bounds;
        let width = (n * 250 + 145) / 290;
        let inset = (n - width) / 2;
        Self { bounds: (x + inset, y + inset, width), square: false }
    }

    // Вдоль каждой стороны или четверти круга берём пары по обе стороны
    // границы. Большая часть фона внутри радара темнее, чем снаружи.
    fn score(self, pixel: &impl Fn(i32, i32) -> Option<[u8; 3]>) -> f32 {
        let (x, y, n) = self.bounds;
        let r = n as f32 * 0.5;
        let cx = x as f32 + r;
        let cy = y as f32 + r;
        let gap = (n as f32 * 0.009).clamp(2., 6.);
        let mut total = 0.;
        let mut visible = 0;
        let mut covered = 0;
        for side in 0..4 {
            let mut positive = 0;
            for k in 0..24 {
                let t = (k as f32 + 0.5) / 24.;
                let (u, v) = if self.square {
                    let p = t * 2. - 1.;
                    match side {
                        0 => (1., p),
                        1 => (p, 1.),
                        2 => (-1., p),
                        _ => (p, -1.),
                    }
                } else {
                    ((side as f32 + t) * std::f32::consts::FRAC_PI_2).sin_cos()
                };
                let sample = |d: f32| pixel((cx + u * (r + d)).floor() as i32, (cy + v * (r + d)).floor() as i32);
                if let (Some(a), Some(b)) = (sample(-gap), sample(gap)) {
                    let diff = (0..3).map(|i| b[i] as f32 - a[i] as f32).sum::<f32>() / 3.;
                    total += diff.clamp(-30., 60.);
                    positive += usize::from(diff > 14.);
                    visible += 1;
                }
            }
            covered += usize::from(positive >= 9);
        }
        if visible < 55 || covered < 3 { 0. } else { total / visible as f32 }
    }

    pub fn locate(self, auto: bool, pixel: impl Fn(i32, i32) -> Option<[u8; 3]>) -> Option<Self> {
        let mut best = if auto { Self { square: true, ..self } } else { self };
        let mut score = best.score(&pixel);
        if auto {
            let circle = self.circle();
            let round = circle.score(&pixel);
            if round > score {
                best = circle;
                score = round;
            }
        }
        (score >= 13.).then_some(best)
    }

    pub fn capture(self, w: u32, h: u32) -> (i32, i32, u32, u32) {
        let (x, y, n) = self.bounds;
        let margin = 8;
        let (left, top) = (x.saturating_sub(margin), y.saturating_sub(margin));
        (left as i32, top as i32, (x + n + margin).min(w) - left, (y + n + margin).min(h) - top)
    }
}

pub(super) struct Frame<'a> {
    pub rect: (i32, i32, u32, u32),
    pub bgra: &'a [u8],
}

impl Frame<'_> {
    pub fn pixel(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        let (left, top, w, h) = self.rect;
        let (u, v) = ((x - left) as u32, (y - top) as u32);
        if u >= w || v >= h {
            return None;
        }
        let i = (v * w + u) as usize * 4;
        let p = self.bgra.get(i..i + 3)?;
        Some([p[2], p[1], p[0]])
    }

    pub fn contacts(&self, radar: Radar) -> Vec<Point> {
        let (x, y, size) = radar.bounds;
        let source = |i: usize| ((2 * i + 1) * size as usize / (N * 2)) as i32;
        let mut rgb = Vec::with_capacity(N * N * 3);
        for j in 0..N {
            for i in 0..N {
                rgb.extend_from_slice(&self.pixel(x as i32 + source(i), y as i32 + source(j)).unwrap_or_default());
            }
        }
        scan::detect(&rgb, radar.square)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_and_single_edge_are_not_radar() {
        let r = Radar { bounds: (7, 7, 387), square: false };
        assert_eq!(r.locate(true, |_, _| Some([80; 3])), None);
        assert_eq!(r.locate(true, |_, y| Some([if y < 7 { 240 } else { 35 }; 3])), None);
    }
    #[test]
    #[ignore = "Три снимка радара в VOICEON_RADAR_SHOTS в порядке круг, квадрат, контакт"]
    fn actual_hud() {
        let paths = std::env::var_os("VOICEON_RADAR_SHOTS").unwrap();
        let paths: Vec<_> = std::env::split_paths(&paths).collect();
        assert_eq!(paths.len(), 3);
        for (i, path) in paths.iter().enumerate() {
            let mut im = image::open(path).unwrap().to_rgba8();
            let (w, h) = im.dimensions();
            for p in im.pixels_mut() {
                p.0.swap(0, 2);
            }
            let frame = Frame { rect: (0, 0, w, h), bgra: im.as_raw() };
            let expected = Radar { bounds: (7, 7, 387), square: false };
            let radar = expected.locate(true, |x, y| frame.pixel(x, y)).unwrap();
            let contacts = frame.contacts(radar);
            eprintln!("{radar:?} {contacts:?}");
            assert_eq!(radar.square, i == 1);
            assert_eq!(radar.bounds.2, if i == 1 { 387 } else { 334 });
            assert_eq!(contacts.len(), usize::from(i == 2));
            let mut sweep = scan::Sweep::default();
            assert!(!sweep.live_hit(0., &contacts));
            assert_eq!(sweep.live_hit(0.04, &contacts), i == 2);
            let repeats = (2..=26).filter(|k| sweep.live_hit(*k as f32 / 25., &contacts)).count();
            assert_eq!(repeats, usize::from(i == 2));
        }
    }
}
