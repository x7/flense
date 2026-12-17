use anyhow::{Result, anyhow};

use crate::document::Document;
use crate::script::clean2::{Cleaner, Facts};
use crate::script::clean3;
use crate::script::index::{Scripts, Spot, action_code};

#[derive(Default, Debug)]
pub struct Cleaned {
    pub changed: usize,
    pub skipped: usize,
}

impl Document {
    pub fn unscramble(&mut self, scripts: &Scripts) -> Result<Cleaned> {
        let mut out = Cleaned::default();
        self.clean_actions(scripts, &mut out)?;
        self.clean_classes(scripts, &mut out)?;

        Ok(out)
    }

    fn clean_actions(&mut self, scripts: &Scripts, out: &mut Cleaned) -> Result<()> {
        let version = self.version();
        let mut facts = Facts::default();
        let mut list = Vec::new();
        for s in scripts.list.iter().filter(|s| matches!(s.spot, Spot::Action { .. })) {
            let (data, moved) = action_code(self, &s.spot)?;
            let mut c = Cleaner::new(version, None);
            match c.run(&data) {
                Ok(made) => list.push((&s.spot, data, made, c.solved, moved)),
                Err(_) => out.skipped += 1,
            }

            facts.join(c.facts);
        }

        for (spot, data, made, solved, moved) in list {
            let mut best = (made, solved);
            if !facts.empty() {
                let mut c = Cleaner::new(version, Some(&facts));
                best = c.run(&data).map(|m| (m, c.solved)).unwrap_or(best);
            }

            if moved || (best.1 > 0 && best.0 != data) {
                self.put_actions(spot, &best.0)?;
                out.changed += 1;
            }
        }

        Ok(())
    }

    fn clean_classes(&mut self, scripts: &Scripts, out: &mut Cleaned) -> Result<()> {
        let mut tags: Vec<usize> = scripts.abcs.keys().copied().collect();
        tags.sort_unstable();
        for tag in tags {
            let mut file = (**scripts.abcs.get(&tag).ok_or_else(|| anyhow!("that tag is gone"))?).clone();
            let before = out.changed;
            for slot in 0..file.method_bodies.len() {
                match clean3::body(&mut file, slot) {
                    Ok(hit) => out.changed += hit as usize,
                    Err(_) => out.skipped += 1,
                }
            }

            if out.changed > before {
                self.put_abc(tag, &file)?;
            }
        }

        Ok(())
    }
}
