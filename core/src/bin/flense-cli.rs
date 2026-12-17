use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use flense_core::document::{Document, Kind};
use flense_core::{edit, import};
use flense_core::uses::Uses;
use flense_core::export::batch::{self, Plan, Progress, What};
use flense_core::render::Stage;
use flense_core::script::avm2::Abc;
use flense_core::script::index::{self, Script, Scripts, Spot};
use flense_core::script::{compile2, pcode2, pcode3};
use rayon::prelude::*;

fn info(doc: &Document) {
    println!("{}  v{}  {} fps  {} frames  as3={}", doc.title(), doc.version(), doc.fps(), doc.header.num_frames, doc.as3);
    for kind in Kind::ALL {
        let n = doc.chars.values().filter(|c| c.kind == kind).count();
        if n > 0 {
            println!("{:>8} {n}", kind.label());
        }
    }
}

fn render(doc: Document, out: &Path, kinds: &[Kind]) -> Result<()> {
    let stage = Stage::new(Arc::new(doc));
    let jobs: Vec<(u16, usize)> = stage.doc.chars.values().filter(|c| kinds.contains(&c.kind)).flat_map(|c| (0..stage.frame_count(Some(c.id))).map(move |f| (c.id, f))).collect();
    std::fs::create_dir_all(out)?;
    jobs.par_iter().try_for_each(|(id, frame)| -> Result<()> {
        let view = stage.full_bounds(*id);
        if let Some(pix) = stage.render_char(*id, *frame, view, 1.0) {
            std::fs::write(out.join(format!("{id}_{}.png", frame + 1)), pix.encode_png()?)?;
        }

        Ok(())
    })
}

fn dump_scripts(doc: &Document, out: &Path) -> Result<()> {
    let scripts = Scripts::of(doc);
    scripts.broken.iter().for_each(|b| eprintln!("{b}"));
    scripts.list.par_iter().try_for_each(|s| -> Result<()> {
        let file = out.join(format!("{}.as", s.path));
        std::fs::create_dir_all(file.parent().unwrap_or(out))?;
        std::fs::write(file, scripts.source(doc, s)?)?;

        Ok(())
    })
}

fn dump_pcode(doc: &Document, want: &str) -> Result<()> {
    let scripts = Scripts::of(doc);
    let (path, method) = want.split_once(' ').unwrap_or((want, ""));
    for s in scripts.list.iter().filter(|s| s.path.replace('/', ".") == path || s.path == path) {
        for (n, _, code) in scripts.pcode(doc, s)?.iter().filter(|(n, ..)| method.is_empty() || n == method) {
            println!("; {} {n}\n{code}", s.path);
        }
    }

    Ok(())
}

fn export(doc: Document, what: &str, out: &Path, zoom: f64) -> Result<()> {
    let mut items = Vec::new();
    for part in what.split(',') {
        let (name, format) = part.split_once(':').unwrap_or((part, ""));
        let kind = What::ALL.into_iter().find(|w| format!("{w:?}").eq_ignore_ascii_case(name)).ok_or_else(|| anyhow!("can't export {name}"))?;
        let format = match format {
            "" => kind.formats()[0],
            f => *kind.formats().iter().find(|x| format!("{x:?}").eq_ignore_ascii_case(f)).ok_or_else(|| anyhow!("{name} has no format {f}"))?,
        };
        items.push((kind, format));
    }

    let scripts = Scripts::of(&doc);
    let stage = Stage::new(Arc::new(doc));
    let progress = Progress::default();
    batch::run(&stage, &scripts, &Plan { items, only: None, scripts: None, zoom, out: out.to_path_buf() }, &progress);
    progress.problems.lock().iter().for_each(|p| eprintln!("{p}"));
    println!("{} files", progress.written.into_inner());

    Ok(())
}

fn guard<T>(what: &str, f: impl FnOnce() -> T) -> Option<T> {
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok();
    if out.is_none() {
        println!("PANIC {what}");
    }

    out
}

fn casts(doc: &Document, data: &[u8]) -> usize {
    pcode2::disassemble(doc.version(), data).matches("CastOp").count()
}

fn check_script(doc: &Document, scripts: &Scripts, s: &Script, file: &str) -> Result<()> {
    let text = scripts.source(doc, s)?;
    for bad in ["goto block", "_stack", "could not be decoded"] {
        if text.contains(bad) {
            println!("ODD {bad}\t{file}\t{}", s.path);
        }
    }

    match &s.spot {
        Spot::Action { .. } => {
            let data = index::action_bytes(doc, &s.spot)?;
            let code = pcode2::disassemble(doc.version(), &data);
            let back = pcode2::assemble(doc.version(), &code)?;
            if pcode2::disassemble(doc.version(), &back) != code {
                println!("ASM2\t{file}\t{}", s.path);
            }

            match compile2::compile(doc.version(), &text) {
                Err(e) => println!("COMPILE {e}\t{file}\t{}", s.path),
                Ok(made) if casts(doc, &made) != casts(doc, &data) => println!("CAST\t{file}\t{}", s.path),
                Ok(made) if scripts.reprint(doc, s, &made) != text => println!("DIFF\t{file}\t{}", s.path),
                Ok(_) => println!("SAME"),
            }
        }
        Spot::Class { tag, .. } => {
            let mut file2 = (*scripts.abcs[tag]).clone();
            for (n, m, code) in scripts.pcode(doc, s)? {
                let m = match m {
                    Some(m) if !code.starts_with(';') => m,
                    _ => continue,
                };
                pcode3::assemble(&mut file2, m, &code)?;
                if pcode3::disassemble(&Abc::of(Arc::new(file2.clone())), m) != code {
                    println!("ASM3\t{file}\t{} {n}", s.path);
                }
            }

            match scripts.patched(doc, s, &text, true) {
                Err(e) => println!("COMPILE3 {e}\t{file}\t{}", s.path),
                Ok(made) if scripts.reprint_class(s, &made) != text => println!("DIFF3\t{file}\t{}", s.path),
                Ok(_) => println!("SAME3"),
            }
        }
    }

    Ok(())
}

fn check(file: &str) {
    let doc = match Document::open(Path::new(file)) {
        Ok(d) => d,
        Err(e) => {
            println!("OPEN {e}\t{file}");
            return;
        }
    };
    let scripts = match guard(&format!("index\t{file}"), || Scripts::of(&doc)) {
        Some(s) => s,
        None => return,
    };
    scripts.broken.iter().for_each(|b| println!("ABC {b}\t{file}"));
    for s in &scripts.list {
        if let Some(Err(e)) = guard(&format!("script\t{file}\t{}", s.path), || check_script(&doc, &scripts, s, file)) {
            println!("FAIL {e}\t{file}\t{}", s.path);
        }
    }

    guard(&format!("tags\t{file}"), || check_tags(&doc, file));
    guard(&format!("abc\t{file}"), || check_abc(&scripts, file));
    guard(&format!("edits\t{file}"), || check_edits(&doc, &scripts, file));
    let stage = Stage::new(Arc::new(doc));
    guard(&format!("exports\t{file}"), || check_exports(&stage, &scripts, file));
    let ids: Vec<u16> = stage.doc.chars.keys().copied().collect();
    for id in ids {
        guard(&format!("render\t{file}\t{id}"), || stage.render_char(id, 0, stage.full_bounds(id), 0.5));
    }

    guard(&format!("stage\t{file}"), || stage.render_root(0, 0.5, true));
}

fn check_tags(doc: &Document, file: &str) {
    let v = doc.version();
    for t in doc.tags.iter().flat_map(|t| std::iter::once(t.clone()).chain(t.kids())) {
        let one = match t.parse(v) {
            Ok(p) => p,
            Err(e) => {
                println!("PARSE {e}\t{file}");
                continue;
            }
        };
        match edit::encode(&one, v) {
            Err(e) => println!("ENCODE {} {e}\t{file}", t.name()),
            Ok(made) if made.parse(v).ok().as_ref() != Some(&one) => println!("TAG {}\t{file}", t.name()),
            Ok(_) => {}
        }
    }
}

fn check_abc(scripts: &Scripts, file: &str) {
    for abc in scripts.abcs.values() {
        let back = edit::abc_bytes(abc).and_then(|b| Abc::parse(&b));
        match back {
            Err(e) => println!("ABCW {e}\t{file}"),
            Ok(b) if *b.file != **abc => {
                let (x, y) = (&*b.file, &**abc);
                println!(
                    "ABCDIFF pool {} methods {} meta {} instances {} classes {} scripts {} bodies {}\t{file}",
                    x.constant_pool == y.constant_pool, x.methods == y.methods, x.metadata == y.metadata, x.instances == y.instances, x.classes == y.classes, x.scripts == y.scripts, x.method_bodies == y.method_bodies
                );
            }
            Ok(_) => {}
        }
    }
}

fn check_edits(doc: &Document, scripts: &Scripts, file: &str) {
    let same = doc.to_bytes(swf::Compression::None).and_then(|b| Document::from_bytes(Path::new("x"), &b));
    if same.ok().map(|d| d.tags.len()) != Some(doc.tags.len()) {
        println!("SAVE\t{file}");
    }

    let mut copy = doc.clone();
    if let Err(e) = copy.remove_unused() {
        println!("UNUSED {e}\t{file}");
    }

    let mut copy = doc.clone();
    match copy.unscramble(scripts) {
        Err(e) => println!("CLEAN {e}\t{file}"),
        Ok(c) if c.changed > 0 => println!("CLEANED {} {}\t{file}", c.changed, c.skipped),
        Ok(_) => println!("CLEANOK"),
    }

    if let Err(e) = doc.clone().fix_names(scripts) {
        println!("NAMES {e}\t{file}");
    }

    let first = doc.chars.values().map(|c| c.id).next();
    let gone = first.map(|id| Uses::of(doc).only_for(doc, &[id])).unwrap_or_default();
    let mut copy = doc.clone();
    if let Err(e) = copy.remove_chars(&gone) {
        println!("REMOVE {e}\t{file}");
    }

    for c in doc.chars.values().filter(|c| matches!(c.kind, Kind::Text)) {
        let t = match doc.parse_char(c.id) {
            Some(swf::Tag::DefineText(t) | swf::Tag::DefineText2(t)) => t,
            _ => continue,
        };
        let stage = Stage::new(Arc::new(doc.clone()));
        let text = flense_core::font::static_string(&t, &stage);
        match import::text(doc, c.id, &text) {
            Err(e) => println!("TEXT {e}\t{file}\t{}", c.id),
            Ok(_) => println!("TEXTOK"),
        }
    }

    for c in doc.chars.values().filter(|c| matches!(c.kind, Kind::Shape)) {
        if let Some(Err(e)) = flense_core::export::svg::render(&Stage::new(Arc::new(doc.clone())), c.id, 0).map(|s| import::svg(doc, c.id, &s)) {
            println!("SVG {e}\t{file}\t{}", c.id);
        }
    }
}

fn check_exports(stage: &Stage, scripts: &Scripts, file: &str) {
    for c in stage.doc.chars.values() {
        match c.kind {
            Kind::Image => {
                if let Err(e) = flense_core::bitmap::decode(&stage.doc, c.id) {
                    println!("IMAGE {e}\t{file}\t{}", c.id);
                }
            }
            Kind::Font => {
                let data = flense_core::font::FontData::load(&stage.doc, c.id).map(|f| flense_core::export::ttf::write(&f)).unwrap_or_default();
                if import::font(&stage.doc, c.id, &data, "").is_err() {
                    println!("TTF\t{file}\t{}", c.id);
                }
            }
            Kind::Sound => {
                if let Err(e) = flense_core::export::sound::clip(&stage.doc, c.id).and_then(|c| c.pcm()).and_then(|p| import::sound(c.id, &p.wav(), 8)) {
                    println!("SOUND {e}\t{file}\t{}", c.id);
                }
            }
            _ => {}
        }
    }

    match flense_core::export::xfl::build(stage, scripts).and_then(|p| p.fla()) {
        Err(e) => println!("FLA {e}\t{file}"),
        Ok(_) => println!("FLAOK"),
    }
}

fn check_all(list: &Path) -> Result<()> {
    std::panic::set_hook(Box::new(|i| eprintln!("{i}")));
    let text = std::fs::read_to_string(list)?;
    let files: Vec<&str> = text.lines().collect();
    let pool = rayon::ThreadPoolBuilder::new().stack_size(64 << 20).build()?;
    pool.install(|| files.par_iter().for_each(|f| check(f)));
    println!("DONE {}", files.len());

    Ok(())
}

fn rebuild(doc: Document, out: &Path) -> Result<()> {
    let mut doc = doc;
    let mut scripts = Scripts::of(&doc);
    let list: Vec<Script> = scripts.list.iter().filter(|s| matches!(s.spot, Spot::Class { .. })).cloned().collect();
    let mut done = 0;
    for s in &list {
        let text = scripts.source(&doc, s)?;
        let file = match scripts.patched(&doc, s, &text, true) {
            Ok(f) => f,
            Err(e) => {
                println!("{}: {e}", s.path);
                continue;
            }
        };
        if let Spot::Class { tag, .. } = &s.spot {
            doc.put_abc(*tag, &file)?;
        }

        scripts = Scripts::of(&doc);
        done += 1;
    }

    println!("{done} of {} classes rebuilt", list.len());

    doc.save(out, swf::Compression::Zlib)
}

fn least(command: &str) -> usize {
    match command {
        "replace" | "apply" | "rename-class" => 5,
        "export" | "remove" | "import" | "add-class" => 4,
        "source" | "pcode" | "recompile" => 3,
        _ => 2,
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.get(1).map(PathBuf::from).ok_or_else(|| anyhow!("usage: flense-cli <command> <file.swf> [out] ...\ncommands: info, export, import, replace, remove, rename, compress, decompress, lzma, source, scripts, pcode, apply, add-class, rename-class, unscramble, rebuild"))?;
    if args.len() < least(&args[0]) {
        bail!("{} needs more arguments, see the README", args[0]);
    }

    if args[0] == "check" {
        return check_all(&file);
    }

    if args[0] == "xml2swf" {
        let data = flense_core::export::xml::read(&std::fs::read_to_string(&file)?)?;
        std::fs::write(args.get(2).map(String::as_str).unwrap_or("out.swf"), data)?;
        return Ok(());
    }

    if args[0] == "extract" {
        let out = PathBuf::from(args.get(2).map(String::as_str).unwrap_or("."));
        let list = flense_core::scan::file(&file)?;
        for f in &list {
            let name = f.name.replace(['/', '\\'], "_");
            std::fs::write(out.join(&name), &f.data)?;
            println!("{name}");
        }

        return Ok(());
    }

    let doc = Document::open(&file)?;
    let out = args.get(2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("out"));
    match args[0].as_str() {
        "info" => info(&doc),
        "export" => export(doc, &args[3], &out, args.get(4).and_then(|z| z.parse().ok()).unwrap_or(1.0))?,
        "replace" => {
            let mut doc = doc;
            edit::replace(&mut doc, args[2].parse()?, Path::new(&args[3]))?;
            doc.save(Path::new(&args[4]), doc.header.compression)?;
        }
        "remove" => {
            let mut doc = doc;
            let ids = args[2].split(',').map(|i| i.parse()).collect::<Result<Vec<u16>, _>>()?;
            let gone = Uses::of(&doc).only_for(&doc, &ids);
            doc.remove_chars(&gone)?;
            doc.save(Path::new(&args[3]), doc.header.compression)?;
            println!("{} characters removed", gone.len());
        }
        "import" => {
            let mut doc = doc;
            let scripts = Scripts::of(&doc);
            let r = edit::import_folder(&mut doc, &scripts, Path::new(&args[2]))?;
            r.problems.iter().for_each(|p| eprintln!("{p}"));
            doc.save(Path::new(&args[3]), doc.header.compression)?;
            println!("{} files imported", r.done);
        }
        "rename" => {
            let mut doc = doc;
            let scripts = Scripts::of(&doc);
            let n = doc.fix_names(&scripts)?;
            doc.save(&out, doc.header.compression)?;
            println!("{n} names changed");
        }
        "compress" | "decompress" | "lzma" => {
            let how = match args[0].as_str() {
                "compress" => swf::Compression::Zlib,
                "lzma" => swf::Compression::Lzma,
                _ => swf::Compression::None,
            };
            doc.save(&out, how)?;
        }
        "recompile" => {
            let scripts = Scripts::of(&doc);
            let s = scripts.list.iter().find(|s| s.path == args[2]).ok_or_else(|| anyhow!("no such script"))?;
            let text = scripts.source(&doc, s)?;
            if matches!(s.spot, Spot::Class { .. }) {
                print!("{}", scripts.reprint_class(s, &scripts.patched(&doc, s, &text, true)?));

                return Ok(());
            }

            let made = compile2::compile(doc.version(), &text)?;
            print!("{}", scripts.reprint(&doc, s, &made));
        }
        "apply" => {
            let mut doc = doc;
            let scripts = Scripts::of(&doc);
            let s = scripts.list.iter().find(|s| s.path == args[3]).ok_or_else(|| anyhow!("no such script"))?;
            doc.put_source(&scripts, s, &std::fs::read_to_string(&args[4])?)?;
            doc.save(&out, swf::Compression::Zlib)?;
        }
        "add-class" => {
            let mut doc = doc;
            let scripts = Scripts::of(&doc);
            println!("{}", doc.add_class(&scripts, &std::fs::read_to_string(&args[3])?)?);
            doc.save(&out, swf::Compression::Zlib)?;
        }
        "rename-class" => {
            let mut doc = doc;
            let scripts = Scripts::of(&doc);
            doc.rename_class(&scripts, &args[3], &args[4])?;
            doc.save(&out, swf::Compression::Zlib)?;
        }
        "rebuild" => rebuild(doc, &out)?,
        "unscramble" => {
            let mut doc = doc;
            let scripts = Scripts::of(&doc);
            let made = doc.unscramble(&scripts)?;
            println!("{} cleaned, {} skipped", made.changed, made.skipped);
            doc.save(&out, doc.header.compression)?;
        }
        "source" => {
            let scripts = Scripts::of(&doc);
            let s = scripts.list.iter().find(|s| s.path == args[2]).ok_or_else(|| anyhow!("no such script"))?;
            print!("{}", scripts.source(&doc, s)?);
        }
        "scripts" => dump_scripts(&doc, &out)?,
        "pcode" => dump_pcode(&doc, &args[2])?,
        "shapes" => render(doc, &out, &[Kind::Shape])?,
        "sprites" => render(doc, &out, &[Kind::Sprite])?,
        "stage" => {
            let frame = args.get(3).and_then(|f| f.parse().ok()).unwrap_or(0);
            let pix = Stage::new(Arc::new(doc)).render_root(frame, 1.0, true).ok_or_else(|| anyhow!("empty stage"))?;
            std::fs::write(&out, pix.encode_png()?)?;
        }
        other => bail!("unknown command {other}"),
    }

    Ok(())
}
