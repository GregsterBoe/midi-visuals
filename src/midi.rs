use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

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
}

impl Default for MidiState {
    fn default() -> Self {
        Self {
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

/// Connects every hardware MIDI device, so a keyboard and a controller can be
/// played together. Also returns the connected devices' names.
pub fn start() -> (Arc<Mutex<MidiState>>, Vec<MidiInputConnection<()>>, Option<String>) {
    let state = Arc::new(Mutex::new(MidiState::default()));

    let midi_in = match MidiInput::new("midi-visuals") {
        Ok(m) => m,
        Err(e) => {
            log_warn!("Failed to create MIDI input: {e}. Continuing without MIDI.");
            return (state, Vec::new(), None);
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
        return (state, Vec::new(), None);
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
        return (state, conns, None);
    }
    (state, conns, Some(names.join(" + ")))
}

fn handle_message(state: &Mutex<MidiState>, message: &[u8]) {
    if message.len() < 3 {
        return;
    }
    let status = message[0];
    let b1 = message[1] as usize;
    let b2 = message[2];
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
            let on = b2 > 0;
            s.notes[b1] = NoteState { velocity: b2 as f32 / 127.0, on };
            push_event(
                &mut s.recent_events,
                NoteEvent { note: b1 as u8, velocity: b2 as f32 / 127.0, on },
            );
        }
        0x80 => {
            s.notes[b1].on = false;
            push_event(
                &mut s.recent_events,
                NoteEvent { note: b1 as u8, velocity: 0.0, on: false },
            );
        }
        _ => {}
    }
}

pub fn push_event(queue: &mut VecDeque<NoteEvent>, event: NoteEvent) {
    if queue.len() >= 64 {
        queue.pop_front();
    }
    queue.push_back(event);
}
