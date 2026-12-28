//! Shared by the launcher and the game. Remember only a device label, never
//! individual inputs. Settings and bindings change only on an explicit Save.
use std::sync::{LazyLock, Mutex};

static LAST: LazyLock<Mutex<Option<String>>> =
    LazyLock::new(|| Mutex::new(std::fs::read_to_string(path()).ok().filter(|s| !s.is_empty())));

fn path() -> std::path::PathBuf {
    crate::paths::user_dir().join("settings/last-controller.txt")
}

pub fn last() -> Option<String> {
    LAST.lock().unwrap().clone()
}

pub fn remember(name: &str) {
    let mut last = LAST.lock().unwrap();
    if name.is_empty() || last.as_deref() == Some(name) {
        return;
    }
    *last = Some(name.to_owned());
    let path = path();
    // Read-only media can still use the current session's choice.
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, name);
}
