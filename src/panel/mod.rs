//! Control panel: one page, `assets/panel.html`.
//!
//! The render loop owns all app state, so the two sides only meet through
//! messages: the page sends a `Command`, which `update` drains each frame, and
//! `update` publishes a `Status` snapshot that the page polls ~10 times a
//! second. On the desktop they travel over a small HTTP server on 127.0.0.1
//! (`server.rs`); in the browser version the page calls the app directly
//! (`browser.rs`). Messages written with `log_info!`/`log_warn!` go to the terminal
//! as before and also to the page's log.

macro_rules! log_info {
    ($($t:tt)*) => { $crate::panel::log(false, format!($($t)*)) };
}
macro_rules! log_warn {
    ($($t:tt)*) => { $crate::panel::log(true, format!($($t)*)) };
}

use std::collections::VecDeque;
use std::sync::Mutex;

use web_time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::midi::{Control, KeyRange};
use crate::presets::ControllerLayout;

#[cfg(not(target_arch = "wasm32"))]
mod server;
#[cfg(not(target_arch = "wasm32"))]
pub use server::Panel;

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
pub use browser::Panel;

pub const DEFAULT_PORT: u16 = 7878;
const LOG_LINES: usize = 300;

// ── Log ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Serialize)]
struct LogLine {
    seq: u64,
    /// Unix time in ms, so the page can show local wall-clock times.
    ms: u64,
    warn: bool,
    text: String,
}

static LOG: Mutex<(u64, VecDeque<LogLine>)> = Mutex::new((0, VecDeque::new()));

pub fn log(warn: bool, text: String) {
    #[cfg(target_arch = "wasm32")]
    if warn {
        web_sys::console::warn_1(&text.as_str().into());
    } else {
        web_sys::console::log_1(&text.as_str().into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if warn {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
    let ms = unix_ms();
    let mut log = LOG.lock().unwrap();
    log.0 += 1;
    let seq = log.0;
    if log.1.len() >= LOG_LINES {
        log.1.pop_front();
    }
    log.1.push_back(LogLine { seq, ms, warn, text });
}

fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn log_since(seq: u64) -> Vec<LogLine> {
    LOG.lock().unwrap().1.iter().filter(|l| l.seq > seq).cloned().collect()
}

// ── Messages ────────────────────────────────────────────────────────────────

/// Something the page asks the app to do.
#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    Sketch { idx: usize },
    /// One of the active sketch's `actions()`.
    Action { idx: usize },
    /// A pad slot, as if hit on the controller (bank A's 8, then bank B's).
    Pad { slot: usize },
    Input { audio: bool },
    Engine { idx: usize },
    Gate { db: f32 },
    /// A PipeWire/Pulse source name, or `None` for the system default.
    Source { name: Option<String> },
    /// A knob value in [0, 1], as a MIDI controller would send it.
    Cc { cc: u8, value: f32 },
    /// The pitch wheel, in [0, 1] with 0.5 at rest.
    Bend { value: f32 },
    /// A key on the page's piano, as if played on a MIDI keyboard.
    Note { note: u8, velocity: f32, on: bool },
    /// Puts a control in a controller slot (wheels, then knobs, then pads).
    Assign { slot: usize, control: Control },
    ResetLayout,
    /// Starts learning the keyboard's range from the next two keys played.
    ConfigureKeys,
    CancelKeys,
    /// Back to an 88-key piano.
    ResetKeys,
    LoadPreset { idx: usize },
    SavePreset { name: String },
    DeletePreset { idx: usize },
    Hud { on: bool },
}

#[derive(Serialize, Default)]
pub struct Status {
    /// Whether this build can take notes from audio.
    pub has_audio: bool,
    pub sketches: Vec<&'static str>,
    pub sketch: usize,
    pub info: Option<String>,
    pub actions: Vec<&'static str>,
    /// What bank B's pads do.
    pub app_actions: Vec<&'static str>,
    pub params: Vec<ParamStatus>,
    pub layout: ControllerLayout,
    /// Every CC's position in [0, 1], so unused knobs move on the page too.
    pub ccs: Vec<f32>,
    pub pitch_bend: f32,
    /// How hard each pad (by note) is pressed, in [0, 1].
    pub pads: Vec<f32>,
    pub last_control: Option<Control>,
    pub control_moves: u64,
    /// The knob that scrolls through presets.
    pub scroll_cc: u8,
    pub presets: Vec<String>,
    pub preset: usize,
    pub hud: bool,
    pub fps: f32,
    /// Tempo while the beat tracker is locked, else 0.
    pub bpm: f32,
    /// Beats so far, so the page can tell a new one from an old one.
    pub beats: u64,
    pub audio_on: bool,
    pub midi_port: Option<String>,
    pub midi_active: bool,
    /// Notes held on the active source.
    pub notes: Vec<u8>,
    pub keys: KeyRange,
    /// While the keyboard is being configured, the key asked for next:
    /// "low" or "high".
    pub key_setup: Option<&'static str>,
    pub engines: Vec<&'static str>,
    pub engine: usize,
    pub gate_db: f32,
    pub source: Option<String>,
    /// Present while audio capture runs.
    pub audio: Option<AudioStatus>,
    pub audio_error: Option<String>,
}

#[derive(Serialize)]
pub struct ParamStatus {
    pub cc: u8,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    /// Knob position in [0, 1].
    pub raw: f32,
}

#[derive(Serialize)]
pub struct AudioStatus {
    pub device: String,
    pub level_db: f32,
    pub load: f32,
    pub latency_ms: f32,
    pub engine_error: Option<String>,
}

/// An audio input the page can offer.
#[derive(Clone, Serialize)]
pub struct Source {
    pub name: String,
    pub description: String,
    /// Monitors carry what an output is playing rather than a microphone.
    pub monitor: bool,
}

/// The page's answer to a poll. `boot` lets an open page notice that the app
/// restarted and reset its log.
fn state_json(boot: u64, status: &Status, sources: &[Source], since: u64) -> String {
    serde_json::json!({ "boot": boot, "status": status, "sources": sources, "log": log_since(since) }).to_string()
}
