use anyhow::Result;
use flense_core::export::sound::Pcm;

pub use system::Voice;

#[cfg(target_os = "linux")]
mod system {
    use std::io::Write;
    use std::process::{Child, Command, Stdio};

    use super::*;

    pub struct Voice(Child);

    fn spawn(p: &Pcm) -> Result<Child> {
        let (rate, ch) = (p.rate.to_string(), p.channels.to_string());
        let tries: [(&str, Vec<&str>); 3] = [
            ("aplay", vec!["-q", "-t", "raw", "-f", "S16_LE", "-r", &rate, "-c", &ch, "-"]),
            ("paplay", vec!["--raw", "--format=s16le", "--rate", &rate, "--channels", &ch]),
            ("pw-play", vec!["--format=s16", "--rate", &rate, "--channels", &ch, "-"]),
        ];
        for (prog, args) in tries {
            let made = Command::new(prog).args(&args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
            if let Ok(c) = made {
                return Ok(c);
            }
        }

        anyhow::bail!("no audio player found. Install alsa-utils or pulseaudio-utils to hear sounds")
    }

    impl Voice {
        pub fn start(p: Pcm) -> Result<Voice> {
            let mut child = spawn(&p)?;
            if let Some(mut pipe) = child.stdin.take() {
                std::thread::spawn(move || {
                    let data: Vec<u8> = p.samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                    let _ = pipe.write_all(&data);
                });
            }

            Ok(Voice(child))
        }
    }

    impl Drop for Voice {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[cfg(windows)]
mod system {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

    use super::*;

    pub struct Voice {
        _wav: Vec<u8>,
    }

    impl Voice {
        pub fn start(p: Pcm) -> Result<Voice> {
            let wav = p.wav();
            let done = unsafe { PlaySoundW(wav.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
            if done == 0 {
                anyhow::bail!("Windows couldn't play this sound");
            }

            Ok(Voice { _wav: wav })
        }
    }

    impl Drop for Voice {
        fn drop(&mut self) {
            unsafe {
                PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::path::PathBuf;
    use std::process::{Child, Command};

    use super::*;

    pub struct Voice {
        child: Child,
        file: PathBuf,
    }

    impl Voice {
        pub fn start(p: Pcm) -> Result<Voice> {
            let file = std::env::temp_dir().join(format!("flense-{}.wav", std::process::id()));
            std::fs::write(&file, p.wav())?;
            let child = Command::new("afplay").arg(&file).spawn()?;

            Ok(Voice { child, file })
        }
    }

    impl Drop for Voice {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_file(&self.file);
        }
    }
}
