use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

#[cfg(not(target_arch = "wasm32"))]
use midir::{MidiInput, MidiInputConnection};
use serde::{Deserialize, Serialize};

use crate::music::Music;

#[derive(Clone, Copy, Default)]
pub struct NoteState {
    #[allow(dead_code)]
    pub velocity: f32,
    pub on: bool,
}

#[derive(Clone, Copy)]
pub struct NoteEvent {
    pub note: u8,
    pub velocity: f32,
    pub on: bool,
}

/// MIDI channel the controller's pads play on (10, counted from 0). Notes
/// on it are pad hits rather than notes, so keys and pads don't mix.
pub const PAD_CHANNEL: u8 = 9;

/// A physical control on the controller, as it shows up in MIDI.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Cc(u8),
    PitchBend,
    /// A pad, by the note it sends on `PAD_CHANNEL`.
    Pad(u8),
}

/// The keys the keyboard has, lowest and highest, as MIDI notes. Sketches
/// spread notes over this range, so the whole keyboard fills the screen.
/// Defaults to an 88-key piano (A0 to C8); set from the panel.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct KeyRange {
    pub low: u8,
    pub high: u8,
}

impl Default for KeyRange {
    fn default() -> Self {
        Self { low: 21, high: 108 }
    }
}

impl KeyRange {
    /// Where `note` sits on the keyboard: 0 at the lowest key, 1 at the
    /// highest. Notes off the keyboard are held at the ends.
    pub fn pitch(&self, note: u8) -> f32 {
        let span = self.high.saturating_sub(self.low).max(1) as f32;
        ((note as f32 - self.low as f32) / span).clamp(0.0, 1.0)
    }
}

#[derive(Clone)]
pub struct MidiState {
    /// The connected devices' names.
    pub port: Option<String>,
    pub ccs: [f32; 128],
    pub notes: [NoteState; 128],
    pub recent_events: VecDeque<NoteEvent>,
    pub pitch_bend: f32,
    /// Pads hit since the last frame, by note.
    pub pad_hits: VecDeque<u8>,
    /// How hard each pad is pressed in [0, 1]: the hit's velocity, then its
    /// pressure while held, 0 once released.
    pub pads: [f32; 128],
    /// The control the hardware moved last, and a count of all moves so far,
    /// which lets the panel tell a new move from an old one.
    pub last_control: Option<Control>,
    pub control_moves: u64,
    /// What the sketches react to, worked out from the notes each frame
    /// (`main` fills it in; it is never set in the shared state).
    pub music: Music,
    /// The keyboard's range (`main` fills it in, like `music`).
    pub keys: KeyRange,
}

impl MidiState {
    /// `note`'s place on the keyboard, in [0, 1]: see `KeyRange::pitch`.
    pub fn pitch(&self, note: u8) -> f32 {
        self.keys.pitch(note)
    }

    /// A key went down or up.
    pub fn note(&mut self, note: u8, velocity: f32, on: bool) {
        let Some(state) = self.notes.get_mut(note as usize) else { return };
        *state = NoteState { velocity, on };
        push_event(&mut self.recent_events, NoteEvent { note, velocity, on });
    }
}

impl Default for MidiState {
    fn default() -> Self {
        Self {
            port: None,
            ccs: [0.0; 128],
            notes: [NoteState::default(); 128],
            recent_events: VecDeque::with_capacity(64),
            pitch_bend: 0.5,
            pad_hits: VecDeque::with_capacity(16),
            pads: [0.0; 128],
            last_control: None,
            control_moves: 0,
            music: Music::default(),
            keys: KeyRange::default(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub type Connections = Vec<MidiInputConnection<()>>;

/// Connects every hardware MIDI device, so a keyboard and a controller can be
/// played together. They stay connected while the returned value lives.
#[cfg(not(target_arch = "wasm32"))]
pub fn start() -> (Arc<Mutex<MidiState>>, Connections) {
    let state = Arc::new(Mutex::new(MidiState::default()));

    let midi_in = match MidiInput::new("midi-visuals") {
        Ok(m) => m,
        Err(e) => {
            log_warn!("Failed to create MIDI input: {e}. Continuing without MIDI.");
            return (state, Vec::new());
        }
    };

    // One port per device: a controller such as the MPK mini lists several
    // (MIDI, DAW, Plugin...), and its knobs, keys and pads all come on the
    // first. The Linux "Midi Through" virtual loopback is skipped.
    let mut wanted: Vec<(String, String)> = Vec::new(); // (device, port name)
    for port in midi_in.ports() {
        let Ok(name) = midi_in.port_name(&port) else { continue };
        if name.contains("Midi Through") {
            continue;
        }
        let device = name.split(':').next().unwrap_or(&name).trim().to_string();
        if !wanted.iter().any(|(d, _)| *d == device) {
            wanted.push((device, name));
        }
    }
    if wanted.is_empty() {
        log_info!("No MIDI devices found. Continuing without MIDI.");
        return (state, Vec::new());
    }

    let mut conns = Vec::new();
    let mut names = Vec::new();
    for (device, port_name) in wanted {
        // Connecting consumes the MidiInput, so each device gets its own.
        let input = match MidiInput::new("midi-visuals") {
            Ok(m) => m,
            Err(e) => {
                log_warn!("Failed to create MIDI input for {device}: {e}");
                continue;
            }
        };
        let Some(port) = input
            .ports()
            .into_iter()
            .find(|p| input.port_name(p).map(|n| n == port_name).unwrap_or(false))
        else {
            log_warn!("MIDI port {port_name} went away before connecting");
            continue;
        };
        log_info!("Connecting to MIDI port: {port_name}");
        let state_clone = Arc::clone(&state);
        match input.connect(
            &port,
            "midi-visuals-input",
            move |_stamp, message, _| handle_message(&state_clone, message),
            (),
        ) {
            Ok(c) => {
                conns.push(c);
                names.push(device);
            }
            Err(e) => log_warn!("Failed to connect to MIDI port {port_name}: {e}"),
        }
    }

    if conns.is_empty() {
        log_warn!("Could not connect to any MIDI device. Continuing without MIDI.");
        return (state, conns);
    }
    state.lock().unwrap().port = Some(names.join(" + "));
    (state, conns)
}

/// In the browser, the page's script owns the MIDI devices and passes what
/// they send to `browser::midi_message`.
#[cfg(target_arch = "wasm32")]
pub type Connections = ();

#[cfg(target_arch = "wasm32")]
pub fn start() -> (Arc<Mutex<MidiState>>, Connections) {
    (Arc::clone(&browser::STATE), ())
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use std::sync::LazyLock;
    use wasm_bindgen::prelude::*;

    pub static STATE: LazyLock<Arc<Mutex<MidiState>>> = LazyLock::new(Default::default);

    #[wasm_bindgen]
    pub fn midi_message(message: &[u8]) {
        handle_message(&STATE, message);
    }

    /// The names of the connected devices; empty when there are none.
    #[wasm_bindgen]
    pub fn midi_ports(names: &str) {
        let port = (!names.is_empty()).then(|| names.to_string());
        let mut s = STATE.lock().unwrap();
        if port != s.port {
            // A device pulled out mid-chord never sends its note-offs.
            for note in 0..128u8 {
                if s.notes[note as usize].on {
                    s.note(note, 0.0, false);
                }
            }
            s.port = port;
            match &s.port {
                Some(p) => log_info!("MIDI connected: {p}"),
                None => log_info!("No MIDI device connected"),
            }
        }
    }
}

fn handle_message(state: &Mutex<MidiState>, message: &[u8]) {
    if message.len() < 3 {
        return;
    }
    let status = message[0];
    // Data bytes are 7 bits; masking keeps a corrupt one from indexing out of range.
    let b1 = (message[1] & 0x7F) as usize;
    let b2 = message[2] & 0x7F;
    let mut s = state.lock().unwrap();
    if status & 0x0F == PAD_CHANNEL {
        let pad = b1 as u8;
        match status & 0xF0 {
            0x90 if b2 > 0 => {
                s.pads[b1] = b2 as f32 / 127.0;
                if s.pad_hits.len() >= 16 {
                    s.pad_hits.pop_front();
                }
                s.pad_hits.push_back(pad);
                s.last_control = Some(Control::Pad(pad));
                s.control_moves += 1;
                return;
            }
            0x90 | 0x80 => {
                s.pads[b1] = 0.0;
                return;
            }
            // Pressure while a pad is held.
            0xA0 => {
                if s.pads[b1] > 0.0 {
                    s.pads[b1] = (b2 as f32 / 127.0).max(0.01);
                }
                return;
            }
            _ => {}
        }
    }
    match status & 0xF0 {
        0xB0 => {
            s.ccs[b1] = b2 as f32 / 127.0;
            s.last_control = Some(Control::Cc(b1 as u8));
            s.control_moves += 1;
        }
        0xE0 => {
            // 14-bit pitch bend: message[1]=LSB, message[2]=MSB, range 0-16383
            let raw = ((b2 as u16) << 7) | (b1 as u16);
            s.pitch_bend = raw as f32 / 16383.0;
            s.last_control = Some(Control::PitchBend);
            s.control_moves += 1;
        }
        0x90 => {
            s.note(b1 as u8, b2 as f32 / 127.0, b2 > 0);
        }
        0x80 => {
            s.note(b1 as u8, 0.0, false);
        }
        _ => {}
    }
}

pub const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn note_name(n: u8) -> String {
    format!("{}{}", NAMES[n as usize % 12], n as i32 / 12 - 1)
}

pub fn push_event(queue: &mut VecDeque<NoteEvent>, event: NoteEvent) {
    if queue.len() >= 64 {
        queue.pop_front();
    }
    queue.push_back(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(messages: &[[u8; 3]]) -> MidiState {
        let state = Mutex::new(MidiState::default());
        for m in messages {
            handle_message(&state, m);
        }
        state.into_inner().unwrap()
    }

    #[test]
    fn keys_go_down_and_up() {
        let s = play(&[[0x90, 60, 127], [0x91, 64, 64], [0x80, 60, 0], [0x91, 64, 0]]);
        assert!(!s.notes[60].on && !s.notes[64].on);
        let seen: Vec<_> = s.recent_events.iter().map(|e| (e.note, e.on)).collect();
        assert_eq!(seen, [(60, true), (64, true), (60, false), (64, false)]);
    }

    #[test]
    fn channel_10_is_pads_not_notes() {
        let s = play(&[[0x99, 36, 100]]);
        assert!(s.recent_events.is_empty() && s.pads[36] > 0.7);
        assert_eq!(s.pad_hits, [36]);
    }

    #[test]
    fn knobs_and_bend_are_scaled() {
        let s = play(&[[0xB0, 24, 127], [0xE0, 0x7F, 0x7F]]);
        assert_eq!((s.ccs[24], s.pitch_bend), (1.0, 1.0));
    }

    #[test]
    fn corrupt_and_short_messages_are_harmless() {
        play(&[[0x90, 0xFF, 0xFF], [0xB0, 0xFF, 0xFF], [0x99, 0xFF, 0xFF]]);
        handle_message(&Mutex::new(MidiState::default()), &[0xF8]);
    }
}
