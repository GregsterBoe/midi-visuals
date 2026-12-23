//! Small named text files the app keeps between runs: presets and settings.
//! On the desktop they are files in `presets/`; in the browser they live in
//! its local storage, starting from the presets committed to the repository.

#[cfg(not(target_arch = "wasm32"))]
pub fn read(name: &str) -> Option<String> {
    std::fs::read_to_string(std::path::Path::new("presets").join(name)).ok()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write(name: &str, text: &str) {
    let dir = std::path::Path::new("presets");
    if let Err(e) = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(dir.join(name), text)) {
        log_warn!("Couldn't save presets/{name}: {e}");
    }
}

#[cfg(target_arch = "wasm32")]
const PREFIX: &str = "midi-visuals/";

#[cfg(target_arch = "wasm32")]
fn local() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

#[cfg(target_arch = "wasm32")]
pub fn read(name: &str) -> Option<String> {
    let saved = local().and_then(|s| s.get_item(&format!("{PREFIX}{name}")).ok()?);
    saved.or_else(|| {
        Some(match name {
            "cardano.txt" => include_str!("../presets/cardano.txt"),
            "rings.txt" => include_str!("../presets/rings.txt"),
            _ => return None,
        }.to_string())
    })
}

#[cfg(target_arch = "wasm32")]
pub fn write(name: &str, text: &str) {
    let saved = local().is_some_and(|s| s.set_item(&format!("{PREFIX}{name}"), text).is_ok());
    if !saved {
        log_warn!("Couldn't save {name}: the browser blocks storage for this page.");
    }
}

pub fn read_json<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    read(name).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn write_json(name: &str, value: &impl serde::Serialize) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        write(name, &text);
    }
}
