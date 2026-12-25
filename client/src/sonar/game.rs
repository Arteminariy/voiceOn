//! Отдельный выход. Сюда попадает только синтезированный импульс.
//! Никакого захвата микрофона, управления клавишами или вывода по умолчанию.
use super::{Settings, sound};
use std::time::{Duration, Instant};

pub(super) struct Game {
    output: platform::Output,
    last: Option<Instant>,
}

impl Game {
    pub fn start() -> Result<Self, String> {
        Ok(Self { output: platform::Output::open()?, last: None })
    }

    pub fn hit(&mut self, cfg: Settings, now: Instant) {
        if !cfg.auto_ping
            || cfg.volume == 0
            || self.last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(2))
        {
            return;
        }
        let mut pcm = sound::synth(cfg.tone);
        for x in &mut pcm {
            *x *= cfg.volume as f32 / 100.;
        }
        self.output.send(pcm);
        self.last = Some(now);
    }

    pub fn error(&mut self) -> Option<String> {
        self.output.error()
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        fs,
        io::Write,
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    const NODE: &str = r#"{ factory.name=support.null-audio-sink node.name=voiceon_sonar node.description="voiceOn Sonar" media.class=Audio/Source/Virtual object.linger=true audio.position=[ MONO ] priority.session=1 adapter.auto-port-config={ mode=dsp monitor=true position=preserve } }"#;
    const PORT: &str = "voiceon_sonar:input_MONO";
    const TOOLS: &str = "Нужны работающий PipeWire и утилиты pw-cli, pw-cat, pw-link.";
    fn has_port() -> Result<bool, String> {
        let out = Command::new("pw-link").arg("-i").output().map_err(|_| TOOLS)?;
        if !out.status.success() {
            return Err(TOOLS.into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).lines().any(|s| s.trim() == PORT))
    }

    fn provision() -> Result<(), String> {
        if !has_port()? {
            let status = Command::new("pw-cli").args(["create-node", "adapter", NODE]).status().map_err(|_| TOOLS)?;
            if !status.success() {
                return Err(TOOLS.into());
            }
            for _ in 0..20 {
                if has_port()? {
                    break;
                }
                thread::sleep(Duration::from_millis(15));
            }
            if !has_port()? {
                return Err("PipeWire не создал вход voiceOn Sonar".into());
            }
        }
        // Вход остаётся тихим и после закрытия voiceOn. Удалять его при
        // выключении РЛС опасно: игра может переключиться на настоящий микрофон.
        let dir = dirs::config_dir().ok_or("Недоступен каталог конфигурации")?.join("pipewire/pipewire.conf.d");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("90-voiceon-sonar.conf");
        let body = format!("context.objects = [ {{ factory = adapter args = {NODE} }} ]\n");
        if !path.exists() {
            let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
            file.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
            file.persist_noclobber(&path).map_err(|e| e.to_string())?;
        } else if fs::read_to_string(path).ok().as_ref() != Some(&body) {
            return Err("Конфликт настроек PipeWire в 90-voiceon-sonar.conf".into());
        }
        Ok(())
    }

    // Запрещаем автоподключение. Если виртуальный вход пропадёт,
    // пинг не уйдёт ни на колонки, ни в другой выход.
    struct Player(Child);
    impl Drop for Player {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn play(pcm: Vec<f32>) -> Result<(), String> {
        let name = format!("voiceon_ping_{}", std::process::id());
        let mut player = Player(
            Command::new("pw-cat")
                .args([
                    "-p",
                    "--raw",
                    "--target",
                    "0",
                    "--properties",
                    &format!("node.name={name}"),
                    "--rate",
                    "48000",
                    "--channels",
                    "1",
                    "--format",
                    "s16",
                    "--latency",
                    "20ms",
                    "-",
                ])
                .stdin(Stdio::piped())
                .spawn()
                .map_err(|_| TOOLS)?,
        );
        let port = format!("{name}:output_MONO");
        let start = Instant::now();
        loop {
            if Command::new("pw-link").args([&port, PORT]).output().map_err(|_| TOOLS)?.status.success() {
                break;
            }
            if start.elapsed() > Duration::from_millis(350) {
                return Err("Потерян вход voiceOn Sonar. Проверь устройство в CS2.".into());
            }
            thread::sleep(Duration::from_millis(12));
        }
        let mut pipe = player.0.stdin.take().ok_or(TOOLS)?;
        let writer = thread::spawn(move || {
            let buf: Vec<_> =
                pcm.into_iter().flat_map(|x| ((x.clamp(-1., 1.) * 32767.) as i16).to_le_bytes()).collect();
            pipe.write_all(&buf)
        });
        while start.elapsed() < Duration::from_secs(3) {
            if let Some(result) = player.0.try_wait().map_err(|e| e.to_string())? {
                if result.success() && matches!(writer.join(), Ok(Ok(()))) {
                    return Ok(());
                }
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err("Не удалось передать импульс в voiceOn Sonar".into())
    }
    #[derive(Default)]
    pub(super) struct Output(Option<thread::JoinHandle<Result<(), String>>>);
    impl Output {
        pub fn open() -> Result<Self, String> {
            provision()?;
            Ok(Self::default())
        }
        pub fn send(&mut self, pcm: Vec<f32>) {
            if self.0.is_none() {
                self.0 = Some(thread::spawn(move || play(pcm)));
            }
        }
        pub fn error(&mut self) -> Option<String> {
            if self.0.as_ref()?.is_finished() {
                self.0.take()?.join().unwrap_or_else(|_| Err("Ошибка PipeWire".into())).err()
            } else {
                None
            }
        }
    }

    #[test]
    #[ignore = "Только изолированный PipeWire со своим XDG_CONFIG_HOME"]
    fn isolated_ping() {
        assert_eq!(std::env::var("VOICEON_ISOLATED").as_deref(), Ok("1"));
        provision().unwrap();
        provision().unwrap();
        thread::sleep(Duration::from_millis(600));
        play(super::sound::synth(1)).unwrap();
    }
}

#[cfg(windows)]
mod platform {
    use crate::soundpad::preview::LocalPad;
    pub(super) struct Output(LocalPad);
    impl Output {
        pub fn open() -> Result<Self, String> {
            let cable = crate::audio::list_devices()
                .outputs
                .into_iter()
                .find(|name| name.starts_with("CABLE Input (VB-Audio Virtual Cable"))
                .ok_or("Для войса CS2 нужен отдельный VB-CABLE. Выход CABLE Input не найден.")?;
            Ok(Self(LocalPad::start_exact(&cable)?))
        }
        pub fn send(&mut self, pcm: Vec<f32>) {
            let len = pcm.len();
            self.0.pad.preview(super::super::SLOT, std::sync::Arc::new(pcm), 0, len);
        }
        pub fn error(&self) -> Option<String> {
            None
        }
    }
}
