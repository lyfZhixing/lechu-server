use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Serialize, Deserialize)]
struct PersistedConfig {
    #[serde(default)]
    prefer_clipboard: bool,
    #[serde(default = "default_true")]
    clipboard_sync: bool,
    #[serde(default = "default_true")]
    active_app_sync: bool,
}

fn default_true() -> bool {
    true
}

static PREFER_CLIPBOARD: AtomicBool = AtomicBool::new(false);
static CLIPBOARD_SYNC: AtomicBool = AtomicBool::new(true);
static ACTIVE_APP_SYNC: AtomicBool = AtomicBool::new(true);

fn config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|dir| {
        let mut p = PathBuf::from(dir);
        p.push("lechu-server");
        p.push("config.json");
        p
    })
}

pub fn load() {
    let Some(path) = config_path() else {
        return;
    };
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(cfg) = serde_json::from_str::<PersistedConfig>(&raw) {
            PREFER_CLIPBOARD.store(cfg.prefer_clipboard, Ordering::Relaxed);
            CLIPBOARD_SYNC.store(cfg.clipboard_sync, Ordering::Relaxed);
            ACTIVE_APP_SYNC.store(cfg.active_app_sync, Ordering::Relaxed);
        }
    }
}

pub fn save() {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let cfg = PersistedConfig {
        prefer_clipboard: prefer_clipboard(),
        clipboard_sync: clipboard_sync_enabled(),
        active_app_sync: active_app_sync_enabled(),
    };
    if let Ok(raw) = serde_json::to_string_pretty(&cfg) {
        let _ = fs::write(path, raw);
    }
}

pub fn prefer_clipboard() -> bool {
    PREFER_CLIPBOARD.load(Ordering::Relaxed)
}

pub fn set_prefer_clipboard(v: bool) {
    PREFER_CLIPBOARD.store(v, Ordering::Relaxed);
    save();
}

pub fn clipboard_sync_enabled() -> bool {
    CLIPBOARD_SYNC.load(Ordering::Relaxed)
}

pub fn set_clipboard_sync_enabled(v: bool) {
    CLIPBOARD_SYNC.store(v, Ordering::Relaxed);
    save();
}

pub fn active_app_sync_enabled() -> bool {
    ACTIVE_APP_SYNC.load(Ordering::Relaxed)
}

pub fn set_active_app_sync_enabled(v: bool) {
    ACTIVE_APP_SYNC.store(v, Ordering::Relaxed);
    save();
}
