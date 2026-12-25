//! Расчёт области поиска по сохранённым настройкам HUD.
use super::Settings;
use std::{fs, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Hud {
    scale: f32,
    radar: f32,
    safe: [f32; 2],
    square: bool,
}

impl Default for Hud {
    fn default() -> Self {
        Self { scale: 1., radar: 1., safe: [1.; 2], square: false }
    }
}

impl Hud {
    fn parse(text: &str) -> Option<Self> {
        let mut hud = Self::default();
        let mut found = false;
        for line in text.lines() {
            let mut fields = line.split('"');
            let (Some(key), Some(value)) = (fields.nth(1), fields.nth(1)) else { continue };
            let key = key.split('$').next()?;
            if key == "cl_radar_square_always" {
                hud.square = matches!(value, "true" | "1");
                continue;
            }
            let Ok(v) = value.parse::<f32>() else { continue };
            if !v.is_finite() {
                continue;
            }
            match key {
                "cl_hud_radar_scale" => {
                    hud.radar = v.clamp(0.5, 2.);
                    found = true;
                }
                "hud_scaling" => hud.scale = v.clamp(0.5, 1.5),
                "safezonex" => hud.safe[0] = v.clamp(0.5, 1.),
                "safezoney" => hud.safe[1] = v.clamp(0.5, 1.),
                _ => {}
            }
        }
        found.then_some(hud)
    }

    pub fn read() -> Option<Self> {
        let path = steam_roots()
            .into_iter()
            .filter_map(|root| fs::read_dir(root.join("userdata")).ok())
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().parse::<u64>().is_ok())
            .filter_map(|entry| {
                let path = entry.path().join("730/local/cfg/cs2_machine_convars.vcfg");
                let info = path.metadata().ok()?;
                if !info.is_file() || info.len() > 1024 * 1024 {
                    return None;
                }
                Some((info.modified().ok()?, path))
            })
            .max_by_key(|(time, _)| *time)?
            .1;
        Self::parse(&fs::read_to_string(path).ok()?)
    }

    pub fn apply(self, mut settings: Settings, w: u32, h: u32) -> Settings {
        // Оценка по рамке 290 из 300 единиц при высоте Panorama 1080.
        // Внутренний масштаб карты cl_radar_scale не меняет рамку.
        let unit = h as f32 / 1080. * self.scale * self.radar;
        settings.left = 50. * (1. - self.safe[0]) + 500. * unit / w.max(1) as f32;
        settings.top = 50. * (1. - self.safe[1]) + 500. * unit / h.max(1) as f32;
        settings.size = 29000. * unit / h.max(1) as f32;
        settings.square = self.square;
        settings.sanitize();
        settings
    }
}

#[cfg(target_os = "linux")]
fn steam_roots() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    [
        ".steam/steam",
        ".local/share/Steam",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        "snap/steam/common/.local/share/Steam",
    ]
    .map(|p| home.join(p))
    .to_vec()
}

#[cfg(windows)]
fn steam_roots() -> Vec<PathBuf> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let mut roots = vec![];
    if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Valve\Steam")
        && let Ok(path) = key.get_value::<String, _>("SteamPath")
    {
        roots.push(PathBuf::from(path));
    }
    if let Some(dir) = std::env::var_os("ProgramFiles(x86)") {
        roots.push(PathBuf::from(dir).join("Steam"));
    }
    roots
}

/// На снимке форма может отличаться от сохранённой (наблюдатель, Tab).
/// Ищем контрастную границу вблизи расчётного контура, не анализируя отметки.
pub(super) fn fit(image: &image::RgbImage, settings: Settings) -> Settings {
    let (w, h) = image.dimensions();
    let mut guess = Hud::read().unwrap_or_default().apply(settings, w, h);
    let expected = super::visible::Radar::predicted(guess, w, h);
    if let Some(radar) = expected.locate(true, |x, y| image.get_pixel_checked(x as u32, y as u32).map(|p| p.0)) {
        let (x, y, n) = radar.bounds;
        guess.square = radar.square;
        guess.left = 100. * x as f32 / w as f32;
        guess.top = 100. * y as f32 / h as f32;
        guess.size = 100. * n as f32 / h as f32;
        guess.sanitize();
    }
    guess
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vcfg_and_scaled_safe_area() {
        let text = r#"
            "cl_hud_radar_scale" "1.25"
            "hud_scaling$3" "0.8"
            "cl_radar_scale" "0.35"
            "safezonex" "0.9"
            "safezoney" "0.95"
            "cl_radar_square_with_scoreboard" "true"
            "cl_radar_square_always" "false"
        "#;
        let s = Hud::parse(text).unwrap().apply(Settings::default(), 1920, 1080);
        assert_eq!(s.bounds(1920, 1080), (101, 32, 290));
        assert!(!s.square);
        assert!(Hud::parse("bad data").is_none());
    }
    #[test]
    fn screenshot_at_1440p() {
        let s = Hud::default().apply(Settings::default(), 2560, 1440);
        let (x, y, n) = s.bounds(2560, 1440);
        assert!(x.abs_diff(6) <= 1 && y.abs_diff(6) <= 1 && n.abs_diff(387) <= 1);
    }
}
