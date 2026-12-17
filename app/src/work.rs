use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use flense_core::document::Kind;
use flense_core::geom::{Bounds, Mat};
use flense_core::pick::Shot;
use flense_core::render::Stage;
use parking_lot::{Condvar, Mutex};

const THUMB: f64 = 192.0;
const KEEP: usize = 4000;

pub struct Pix {
    w: usize,
    h: usize,
    data: Vec<u8>,
}

fn to_image(p: &Pix) -> ColorImage {
    ColorImage::from_rgba_premultiplied([p.w, p.h], &p.data)
}

type Key = (u64, Option<u16>);

struct Job {
    key: Key,
    stamp: u64,
    stage: Arc<Stage>,
}

#[derive(Default)]
struct Slot {
    tex: Option<TextureHandle>,
    asked: u64,
    used: u64,
}

type Made = (Key, u64, Option<Pix>);

pub struct Thumbs {
    map: HashMap<Key, Slot>,
    queue: Arc<(Mutex<Vec<Job>>, Condvar)>,
    rx: Receiver<Made>,
    clock: u64,
}

fn paint_thumb(stage: &Stage, id: Option<u16>) -> Option<Pix> {
    let frame = best_frame(stage, id);
    let view = match id {
        Some(id) => stage.char_bounds(id, frame),
        None => Bounds::from_swf(&stage.doc.header.stage_size),
    };
    if view.is_empty() || view.width() < 0.01 || view.height() < 0.01 {
        return None;
    }

    let zoom = (THUMB / view.width()).min(THUMB / view.height()).min(4.0);
    let pix = match id {
        Some(id) => stage.render_char(id, frame, view, zoom),
        None => stage.render_root(0, zoom, true),
    };

    pix.map(|p| Pix { w: p.width() as usize, h: p.height() as usize, data: p.data().to_vec() })
}

fn best_frame(stage: &Stage, id: Option<u16>) -> usize {
    let id = match id {
        Some(i) if stage.doc.chars.get(&i).is_some_and(|c| c.kind == Kind::Sprite) => i,
        _ => return 0,
    };
    let n = stage.frame_count(Some(id)).min(40);

    (0..n).find(|f| !stage.char_bounds(id, *f).is_empty()).unwrap_or(0)
}

impl Thumbs {
    pub fn new(ctx: &Context) -> Thumbs {
        let queue: Arc<(Mutex<Vec<Job>>, Condvar)> = Default::default();
        let (tx, rx) = channel();
        let threads = std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(2).clamp(2, 6);
        for _ in 0..threads {
            let (queue, tx, ctx) = (queue.clone(), tx.clone(), ctx.clone());
            let run = move || loop {
                let job = next_job(&queue);
                let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| paint_thumb(&job.stage, job.key.1))).ok().flatten();
                if tx.send((job.key, job.stamp, made)).is_err() {
                    return;
                }

                ctx.request_repaint();
            };
            let _ = std::thread::Builder::new().name("thumbs".into()).stack_size(32 << 20).spawn(run);
        }

        Thumbs { map: HashMap::new(), queue, rx, clock: 0 }
    }

    pub fn pump(&mut self, ctx: &Context) {
        self.clock += 1;
        while let Ok((key, stamp, made)) = self.rx.try_recv() {
            if let Some(slot) = self.map.get_mut(&key).filter(|s| s.asked == stamp) {
                slot.tex = made.map(|p| ctx.load_texture("thumb", to_image(&p), TextureOptions::LINEAR));
            }
        }

        if self.map.len() > KEEP {
            let mut used: Vec<u64> = self.map.values().map(|s| s.used).collect();
            used.sort_unstable();
            let cut = used[self.map.len() - KEEP * 3 / 4];
            self.map.retain(|_, s| s.used > cut);
        }
    }

    pub fn get(&mut self, session: u64, stage: &Arc<Stage>, stamp: u64, id: Option<u16>) -> Option<TextureHandle> {
        let key = (session, id);
        let slot = self.map.entry(key).or_default();
        slot.used = self.clock;
        if slot.asked != stamp {
            slot.asked = stamp;
            let mut q = self.queue.0.lock();
            q.push(Job { key, stamp, stage: stage.clone() });
            self.queue.1.notify_one();
        }

        slot.tex.clone()
    }

    pub fn forget(&mut self, session: u64) {
        self.map.retain(|k, _| k.0 != session);
        self.queue.0.lock().retain(|j| j.key.0 != session);
    }
}

fn next_job(queue: &(Mutex<Vec<Job>>, Condvar)) -> Job {
    let mut q = queue.0.lock();
    loop {
        if let Some(j) = q.pop() {
            return j;
        }

        queue.1.wait(&mut q);
    }
}

#[derive(Clone, PartialEq)]
pub struct Ask {
    pub stamp: u64,
    pub id: Option<u16>,
    pub frame: usize,
    pub view: Bounds,
    pub zoom: f64,
    pub hidden: BTreeSet<u16>,
    pub nudge: Option<(u16, Mat)>,
}

pub struct Painted {
    pub ask: Ask,
    pub tex: Option<TextureHandle>,
}

type Inbox = Arc<(Mutex<Option<(Arc<Stage>, Ask)>>, Condvar)>;

pub struct Painter {
    inbox: Inbox,
    rx: Receiver<(Ask, Option<Pix>)>,
    last: Option<Ask>,
    pub busy: bool,
}

impl Painter {
    pub fn new(ctx: &Context) -> Painter {
        let inbox: Inbox = Default::default();
        let (tx, rx) = channel();
        let (side, ctx) = (inbox.clone(), ctx.clone());
        let _ = std::thread::Builder::new().name("painter".into()).stack_size(64 << 20).spawn(move || paint_loop(side, tx, ctx));

        Painter { inbox, rx, last: None, busy: false }
    }

    pub fn ask(&mut self, stage: &Arc<Stage>, ask: Ask) {
        if self.last.as_ref() == Some(&ask) {
            return;
        }

        self.last = Some(ask.clone());
        self.busy = true;
        *self.inbox.0.lock() = Some((stage.clone(), ask));
        self.inbox.1.notify_one();
    }

    pub fn take(&mut self, ctx: &Context) -> Option<Painted> {
        let (ask, pix) = self.rx.try_iter().last()?;
        self.busy = self.last.as_ref() != Some(&ask);
        let tex = pix.map(|p| ctx.load_texture("view", to_image(&p), TextureOptions::LINEAR));

        Some(Painted { ask, tex })
    }
}

fn paint_loop(inbox: Inbox, tx: Sender<(Ask, Option<Pix>)>, ctx: Context) {
    loop {
        let (stage, ask) = {
            let mut q = inbox.0.lock();
            while q.is_none() {
                inbox.1.wait(&mut q);
            }

            match q.take() {
                Some(j) => j,
                None => continue,
            }
        };
        let shot = Shot { id: ask.id, frame: ask.frame, view: ask.view, zoom: ask.zoom, hidden: &ask.hidden, nudge: ask.nudge };
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stage.shoot(&shot))).ok().flatten();
        let pix = made.map(|p| Pix { w: p.width() as usize, h: p.height() as usize, data: p.data().to_vec() });
        if tx.send((ask, pix)).is_err() {
            return;
        }

        ctx.request_repaint();
    }
}
