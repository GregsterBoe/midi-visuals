//! Stand-in for the audio input in the browser version, which takes its notes
//! from MIDI only so far. Same interface as `mod.rs`, minus the engines.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::midi::{NoteEvent, NoteState};

pub const AVAILABLE: bool = false;
pub const ENGINES: [&str; 1] = ["none"];
pub const DEFAULT_GATE_DB: f32 = -50.0;

pub fn engine_index(_name: &str) -> Option<usize> {
    None
}

pub struct AudioState {
    pub notes: [NoteState; 128],
    pub recent_events: VecDeque<NoteEvent>,
    pub onsets: VecDeque<f32>,
    pub level_db: f32,
    pub engine: usize,
    pub engine_error: Option<String>,
    pub latency_ms: f32,
    pub load: f32,
}

pub struct AudioInput {
    pub state: Arc<Mutex<AudioState>>,
    pub device: String,
}

impl AudioInput {
    pub fn start(_engine: usize, _gate_db: f32, _source: Option<&str>) -> Result<Self, String> {
        Err("the browser version doesn't listen to audio yet; use the desktop app for that".into())
    }

    pub fn set_source(&mut self, _source: &str) -> bool { false }
    pub fn set_engine(&self, _idx: usize) {}
    pub fn gate_db(&self) -> f32 { DEFAULT_GATE_DB }
    pub fn set_gate(&self, _db: f32) {}
}
