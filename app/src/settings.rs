use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub light: bool,
    pub recent: Vec<PathBuf>,
    pub folder: Option<PathBuf>,
    pub last_export: Option<PathBuf>,
    pub cell: f32,
    pub backdrop: u8,
    pub player: Option<PathBuf>,
    pub projector: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { light: false, recent: Vec::new(), folder: None, last_export: None, cell: 132.0, backdrop: 0, player: None, projector: None }
    }
}

pub fn folder() -> Option<PathBuf> {
    let home = std::env::var_os("FLENSE_HOME").map(PathBuf::from);

    home.or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(|p| PathBuf::from(p).join("flense"))).or_else(|| std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Flense"))).or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config/flense")))
}

fn file() -> Option<PathBuf> {
    folder().map(|b| b.join("settings.json"))
}

impl Settings {
    pub fn load() -> Settings {
        file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let path = match file() {
            Some(p) => p,
            None => return,
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }

        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }

    pub fn opened(&mut self, path: PathBuf) {
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path);
        self.recent.truncate(30);
        self.save();
    }
}
