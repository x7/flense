use std::time::Instant;

use anyhow::{Result, bail};
use flense_core::document::Document;
use flense_core::export::sound::{Pcm, clip, describe, stream};

use crate::voice::Voice;

pub struct Wave {
    pub pcm: std::sync::Arc<Pcm>,
    pub about: String,
    pub peaks: Vec<(f32, f32)>,
}

const PEAKS: usize = 1600;

pub fn load(doc: &Document, id: Option<u16>, streamed: bool) -> Result<Wave> {
    let c = match (id, streamed) {
        (Some(id), false) => clip(doc, id)?,
        (owner, _) => match stream(doc, owner) {
            Some(c) => c,
            None => bail!("there is no streamed sound on this timeline"),
        },
    };
    let pcm = c.pcm()?;

    Ok(Wave { peaks: peaks(&pcm), about: describe(&c.format), pcm: std::sync::Arc::new(pcm) })
}

fn peaks(p: &Pcm) -> Vec<(f32, f32)> {
    let step = (p.samples.len() / PEAKS).max(1);

    p.samples.chunks(step).map(|c| {
        let low = c.iter().min().copied().unwrap_or(0) as f32 / 32768.0;
        let high = c.iter().max().copied().unwrap_or(0) as f32 / 32768.0;

        (low, high)
    }).collect()
}

pub struct Player {
    voice: Option<Voice>,
    started: Instant,
    from: f64,
    length: f64,
    pub key: Option<(u64, Option<u16>)>,
}

impl Default for Player {
    fn default() -> Player {
        Player { voice: None, started: Instant::now(), from: 0.0, length: 0.0, key: None }
    }
}

impl Player {
    pub fn play(&mut self, key: (u64, Option<u16>), p: &Pcm, from: f64) -> Result<()> {
        self.stop();
        let ch = p.channels.max(1) as usize;
        let skip = ((from * p.rate as f64) as usize * ch).min(p.samples.len());
        let rest = Pcm { samples: p.samples[skip..].to_vec(), ..*p };
        self.voice = Some(Voice::start(rest)?);
        self.started = Instant::now();
        self.from = from;
        self.length = p.seconds();
        self.key = Some(key);

        Ok(())
    }

    pub fn stop(&mut self) {
        self.voice = None;
        self.key = None;
    }

    pub fn position(&mut self, key: (u64, Option<u16>)) -> Option<f64> {
        if self.key != Some(key) {
            return None;
        }

        let now = self.from + self.started.elapsed().as_secs_f64();
        if now > self.length + 0.15 {
            self.stop();
            return None;
        }

        Some(now.min(self.length))
    }
}
