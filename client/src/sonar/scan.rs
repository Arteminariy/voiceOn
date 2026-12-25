//! Координаты в радиусах от центра HUD. Ноль сверху, оборот по часовой стрелке.
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Point(pub f32, pub f32);

impl Point {
    pub fn angle(self) -> f32 {
        self.0.atan2(-self.1) / TAU
    }
    fn dist(self, other: Self) -> f32 {
        (self.0 - other.0).hypot(self.1 - other.1)
    }
}

// Компоненты связности вместо детекции изменений между кадрами.
// На входе всегда квадрат 192x192, даже если исходник 4K.
pub(super) const N: usize = 192;
pub(super) fn detect(rgb: &[u8], square: bool) -> Vec<Point> {
    let mut mask: Vec<bool> =
        rgb.chunks_exact(3).map(|p| p[0] >= 165 && p[0].saturating_sub(p[1].max(p[2])) >= 70).collect();
    let mut stack = Vec::new();
    let mut points = Vec::new();
    for start in 0..mask.len() {
        if !mask[start] {
            continue;
        }
        stack.push(start);
        mask[start] = false;
        let mut core = 0;
        let (mut x0, mut y0, mut x1, mut y1, mut count) = (N, N, 0, 0, 0);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % N, i / N);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            count += 1;
            // Более насыщенное ядро исключает терракотовые участки карты у плентов.
            let p = &rgb[i * 3..i * 3 + 3];
            if p[0].saturating_sub(p[1].max(p[2])) >= 122 {
                core += 1;
            }
            for v in y.saturating_sub(1)..=(y + 1).min(N - 1) {
                for u in x.saturating_sub(1)..=(x + 1).min(N - 1) {
                    let j = v * N + u;
                    if std::mem::take(&mut mask[j]) {
                        stack.push(j);
                    }
                }
            }
        }
        let (w, h) = (x1 + 1 - x0, y1 + 1 - y0);
        if core < 2 || count < 5 || count * 4 < w * h || w.max(h) > 19 || w.max(h) > w.min(h) * 2 {
            continue;
        }
        let point = Point((x0 + x1 + 1) as f32 / N as f32 - 1., (y0 + y1 + 1) as f32 / N as f32 - 1.);
        let radius = point.dist(Point::default());
        if radius > 0.035 && (square || radius <= 1.) {
            points.push(point);
            if points.len() >= 32 {
                break;
            }
        }
    }
    points
}

struct Track {
    at: Point,
    seen: f32,
    hit: f32,
    confirmed: bool,
}
#[derive(Default)]
pub(super) struct Sweep {
    tracks: Vec<Track>,
}

fn wrap(angle: f32) -> f32 {
    angle - angle.round()
}

impl Sweep {
    // t в оборотах. Между двумя отсчётами пересечь луч может и сама цель.
    pub fn step(&mut self, t: f32, points: &[Point]) -> Vec<Point> {
        self.track(t, points, false)
    }

    /// В игре контакт может исчезнуть до того, как дойдёт луч.
    pub fn live_hit(&mut self, t: f32, points: &[Point]) -> bool {
        !self.track(t, points, true).is_empty()
    }

    fn track(&mut self, t: f32, points: &[Point], on_appear: bool) -> Vec<Point> {
        self.tracks.retain(|a| t >= a.seen && t - a.seen <= 0.16);
        let mut candidates = Vec::new();
        for (i, a) in self.tracks.iter().enumerate() {
            for (j, &p) in points.iter().enumerate() {
                let d = a.at.dist(p);
                if d <= 0.24 {
                    candidates.push((d, i, j));
                }
            }
        }
        candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut used = vec![false; points.len()];
        let mut taken = vec![false; self.tracks.len()];
        let mut hits = Vec::new();
        for (_, i, j) in candidates {
            if used[j] || taken[i] {
                continue;
            }
            used[j] = true;
            taken[i] = true;
            let a = &mut self.tracks[i];
            let p = points[j];
            let before = wrap(a.at.angle() - a.seen);
            let now = wrap(p.angle() - t);
            let enters = before.abs() >= 0.009 && now.abs() < 0.009;
            let crosses = (before - now).abs() < 0.5 && before.signum() != now.signum();
            if t - a.hit >= 0.22 && (crosses || enters || (!a.confirmed && (on_appear || before.abs() < 0.009))) {
                hits.push(p);
                a.hit = t;
            }
            a.at = p;
            a.seen = t;
            a.confirmed = true;
        }
        for (&at, used) in points.iter().zip(used) {
            if !used {
                self.tracks.push(Track { at, seen: t, hit: -1., confirmed: false });
            }
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(a: f32) -> Point {
        Point((a * TAU).sin() * 0.7, -(a * TAU).cos() * 0.7)
    }
    #[test]
    fn still_target_repeats_once_per_turn_even_on_seam() {
        for phase in [0., 0.25, 0.5, 0.904] {
            let mut s = Sweep::default();
            let hits: usize = (0..180).map(|i| s.step(i as f32 / 60., &[at(phase)]).len()).sum();
            assert_eq!(hits, 3);
        }
    }
    #[test]
    fn both_directions_and_no_false_hit_on_opposite_side() {
        for (a, b, expected) in [(0.23, 0.27, 1), (0.27, 0.23, 1), (0.74, 0.76, 0)] {
            let mut s = Sweep::default();
            assert!(s.step(0.24, &[at(a)]).is_empty());
            assert_eq!(s.step(0.26, &[at(b)]).len(), expected);
        }
    }
    #[test]
    fn target_travelling_with_beam_only_pings_on_first_contact() {
        let mut sweep = Sweep::default();
        let hits: usize = (0..180)
            .map(|i| {
                let t = i as f32 / 60.;
                sweep.step(t, &[at(t + 0.002)]).len()
            })
            .sum();
        assert_eq!(hits, 1);
    }
    #[test]
    fn opposing_motion_can_cross_twice_per_turn() {
        let mut sweep = Sweep::default();
        let hits: usize = (0..180)
            .map(|i| {
                let t = i as f32 / 60.;
                sweep.step(t, &[at(0.25 - t)]).len()
            })
            .sum();
        assert_eq!(hits, 6);
    }

    #[test]
    fn blink_does_not_double_ping_or_leave_ghosts() {
        let mut s = Sweep::default();
        for t in [0.2, 0.23] {
            s.step(t, &[at(0.25)]);
        }
        assert_eq!(s.step(0.25, &[at(0.25)]).len(), 1);
        assert!(s.step(0.26, &[]).is_empty());
        assert!(s.step(0.28, &[at(0.29)]).is_empty());
        assert!(s.step(1.25, &[]).is_empty());
        assert!(s.tracks.is_empty());
    }
    #[test]
    fn live_acquisition_then_beam_without_double_ping() {
        let mut sweep = Sweep::default();
        let target = [at(0.6)];
        assert!(!sweep.live_hit(0., &target));
        assert!(sweep.live_hit(0.04, &target));
        let hits = (2..50).filter(|i| sweep.live_hit(*i as f32 / 25., &target)).count();
        assert_eq!(hits, 2);
    }

    #[test]
    fn detector_respects_shape_and_rejects_noise() {
        let mut frame = vec![0; N * N * 3];
        for (x, y, size) in [(5, 5, 5), (100, 54, 6), (26, 60, 1), (90, 110, 24)] {
            for i in x..x + size {
                for j in y..y + size {
                    frame[(j * N + i) * 3] = 225;
                }
            }
        }
        for y in 90..100 {
            for x in 120..126 {
                let i = (y * N + x) * 3;
                frame[i..i + 3].copy_from_slice(&[215, 104, 76]);
            }
        }
        assert_eq!(detect(&frame, false).len(), 1);
        assert_eq!(detect(&frame, true).len(), 2);
    }
}
