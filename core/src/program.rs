use std::path::Path;

use anyhow::{Result, bail};

const MARK: [u8; 4] = 0xFA12_3456u32.to_le_bytes();

pub fn is_program(data: &[u8]) -> bool {
    data.starts_with(b"MZ") || data.starts_with(b"\x7fELF")
}

fn bare(data: &[u8]) -> &[u8] {
    let len = data.len();
    let tail = match data.last_chunk::<8>() {
        Some(t) if t[..4] == MARK => t,
        _ => return data,
    };
    let size = u32::from_le_bytes([tail[4], tail[5], tail[6], tail[7]]) as usize;

    &data[..len.saturating_sub(8 + size)]
}

pub fn join(projector: &[u8], movie: &[u8]) -> Result<Vec<u8>> {
    if !is_program(projector) {
        bail!("that file isn't a Flash projector");
    }

    Ok([bare(projector), movie, &MARK, &(movie.len() as u32).to_le_bytes()].concat())
}

pub fn write(to: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(to, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755))?;
    }

    Ok(())
}

pub fn folder(to: &Path, title: &str, player: &Path, movie: &[u8]) -> Result<()> {
    let ext = player.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let name = format!("ruffle{ext}");
    let (script, text) = match cfg!(windows) {
        true => (format!("{title}.bat"), format!("@echo off\r\nstart \"\" \"%~dp0{name}\" --no-gui \"%~dp0movie.swf\"\r\n")),
        false => (format!("{title}.sh"), format!("#!/bin/sh\ncd \"$(dirname \"$0\")\" && exec ./{name} --no-gui movie.swf\n")),
    };
    std::fs::create_dir_all(to)?;
    std::fs::copy(player, to.join(name))?;
    std::fs::write(to.join("movie.swf"), movie)?;

    write(&to.join(script), text.as_bytes())
}
