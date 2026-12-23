#[macro_use]
mod panel;
#[cfg(not(target_arch = "wasm32"))]
mod audio;
#[cfg(target_arch = "wasm32")]
#[path = "audio/browser.rs"]
mod audio;
#[cfg(target_arch = "wasm32")]
mod browser;
mod chords;
mod midi;
mod music;
mod presets;
mod quality;
mod sketches;
mod storage;

use audio::AudioInput;
use midi::{note_name, KeyRange, MidiState, NoteEvent};
use nannou::prelude::*;
use presets::{AudioSettings, ControllerLayout, PresetStore};
use sketches::{registry, Sketch, SketchFactory};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use web_time::Instant;
use panel::{AudioStatus, Command, Panel, ParamStatus, Status};

#[derive(Clone, Copy, PartialEq)]
enum InputSource {
    Midi,
    Audio,
}

/// What bank B's pads do, on any sketch: the app's own keys. Bank A plays
/// the active sketch's `actions()`.
const APP_ACTIONS: &[(Key, &str)] = &[
    (Key::Tab, "Next sketch"),
    (Key::A, "MIDI / audio"),
    (Key::H, "HUD"),
    (Key::Return, "Load preset"),
];
const PADS_PER_BANK: usize = 8;

/// Learning the keyboard's range: the lowest key is asked for first, then
/// the highest.
#[derive(Clone, Copy)]
enum KeySetup {
    Low,
    High { low: u8 },
}

enum PresetMode {
    Normal,
    Naming { buf: String, skip: bool },
}

#[cfg(target_arch = "wasm32")]
fn main() {
    browser::run();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let tool = match args.get(1).map(String::as_str) {
        Some("--probe") => Some(audio::probe::run as fn(&[String]) -> Result<(), String>),
        Some("--listen") => Some(audio::probe::listen as fn(&[String]) -> Result<(), String>),
        Some("--beats") => Some(audio::probe::beats as fn(&[String]) -> Result<(), String>),
        _ => None,
    };
    if let Some(tool) = tool {
        if let Err(e) = tool(&args[2..]) {
            eprintln!("{}: {e}", args[1]);
            std::process::exit(1);
        }
        return;
    }
    nannou::app(model).update(update).run();
}

fn print_sketch_info(sketch: &dyn Sketch) {
    let params = sketch.params();
    if params.is_empty() {
        log_info!("Sketch: {}", sketch.name());
    } else {
        let mapping: Vec<String> = params.iter()
            .map(|p| format!("CC{}={}", p.cc, p.name))
            .collect();
        log_info!("Sketch: {}  [{}]", sketch.name(), mapping.join("  "));
    }
}

struct Model {
    midi_state: Arc<Mutex<MidiState>>,
    _midi_conns: midi::Connections,
    active: Box<dyn Sketch>,
    prev_ccs: [f32; 128],
    sketch_idx: usize,
    registry: Vec<(&'static str, SketchFactory)>,
    show_hud: bool,
    last_midi_t: Instant,
    midi_cc_seen: bool,
    midi_note_seen: bool,
    midi_pad_seen: bool,
    presets: PresetStore,
    preset_idx: usize,
    preset_mode: PresetMode,
    preset_scroll_accum: f32,
    /// Where notes come from. CC knobs always come from MIDI.
    input: InputSource,
    /// Running only while audio is the note source.
    audio: Option<AudioInput>,
    audio_engine: usize,
    audio_gate_db: f32,
    audio_error: Option<String>,
    /// PipeWire/Pulse source to capture; `None` uses the default input.
    audio_source: Option<String>,
    /// Set when engine, gate or source changed; saved once they settle.
    settings_changed: Option<Instant>,
    last_input: InputSource,
    last_notes_on: [bool; 128],
    panel: Option<Panel>,
    /// When the panel last got a status.
    published: Instant,
    /// Where each control sits on the controller, for the panel's drawing.
    layout: ControllerLayout,
    fps: f32,
    music: music::Analyzer,
    /// The last frame's beat pulse and tempo, for the HUD.
    music_hud: (f32, f32),
    beats: u64,
    /// Knob values as the sketches see them. They glide toward the real
    /// ones, so neither a knob's 7-bit steps nor a preset load jumps.
    glide_ccs: [f32; 128],
    glide_bend: f32,
    /// How fast they glide; slowed for a moment after a preset load.
    glide_rate: f32,
    /// Black over the sketch while switching sketches: 0 clear, 1 black.
    fade: f32,
    pending_sketch: Option<usize>,
    /// The keyboard's range, and the setup learning a new one, if running.
    keys: KeyRange,
    key_setup: Option<KeySetup>,
}

const MAX_FRAME_SECS: f32 = 0.25;
/// Knobs glide at this rate (1/s): 63% of the way in 70 ms.
const GLIDE_RATE: f32 = 14.0;
/// After a preset load: 63% in 0.4 s, back to `GLIDE_RATE` over ~2 s.
const PRESET_GLIDE_RATE: f32 = 2.5;
const GLIDE_RECOVER: f32 = 6.0;
/// A sketch switch fades out to black, then the new sketch fades in.
const FADE_OUT_SECS: f32 = 0.35;
const FADE_IN_SECS: f32 = 0.6;

fn window(app: &App) -> window::Builder<'_> {
    app.new_window()
        .title("midi-visuals")
        .size(800, 600)
        .view(view)
        .key_pressed(key_pressed)
        .received_character(received_character)
}

#[cfg(not(target_arch = "wasm32"))]
fn model(app: &App) -> Model {
    window(app).build().unwrap();
    init(std::env::args().skip(1).collect())
}

fn init(args: Vec<String>) -> Model {
    // Positional arg picks the sketch; `--audio` starts on audio input and
    // `--engine=<name>` picks the pitch engine. The control panel serves on
    // `--port=<n>` (default 7878), `--open` opens it, `--no-panel` disables it.
    let panel = if args.iter().any(|a| a == "--no-panel") {
        None
    } else {
        let port = args.iter().find_map(|a| a.strip_prefix("--port=")).and_then(|p| p.parse().ok());
        match Panel::start(port.unwrap_or(panel::DEFAULT_PORT)) {
            Ok(p) => {
                if !p.url.is_empty() {
                    log_info!("Control panel: {}  (W opens it)", p.url);
                }
                Some(p)
            }
            Err(e) => {
                log_warn!("Control panel unavailable: {e}");
                None
            }
        }
    };

    let (midi_state, midi_conns) = midi::start();
    let reg = registry();

    let settings = AudioSettings::load();
    let audio_engine = args
        .iter()
        .find_map(|a| a.strip_prefix("--engine="))
        .map(|name| audio::engine_index(name).unwrap_or_else(|| {
            log_warn!("Unknown engine '{name}', expected one of {:?}", audio::ENGINES);
            0
        }))
        .unwrap_or(settings.engine.min(audio::ENGINES.len() - 1));
    let idx = match args.iter().find(|a| !a.starts_with("--")).cloned() {
        Some(name) => match reg.iter().position(|(n, _)| *n == name.as_str()) {
            Some(i) => i,
            None => {
                log_warn!("Unknown sketch '{name}', falling back to '{}'", reg[0].0);
                0
            }
        },
        None => 0,
    };

    let active = reg[idx].1();
    print_sketch_info(&*active);
    let presets = PresetStore::load(active.name());

    let mut model = Model {
        midi_state,
        _midi_conns: midi_conns,
        active,
        prev_ccs: [0.0; 128],
        sketch_idx: idx,
        registry: reg,
        show_hud: true,
        last_midi_t: Instant::now(),
        midi_cc_seen: false,
        midi_note_seen: false,
        midi_pad_seen: false,
        presets,
        preset_idx: 0,
        preset_mode: PresetMode::Normal,
        preset_scroll_accum: 0.0,
        input: InputSource::Midi,
        audio: None,
        audio_engine,
        audio_gate_db: settings.gate_db,
        audio_error: None,
        audio_source: settings.source,
        settings_changed: None,
        last_input: InputSource::Midi,
        last_notes_on: [false; 128],
        panel,
        published: Instant::now(),
        layout: ControllerLayout::load(),
        fps: 0.0,
        music: music::Analyzer::new(),
        music_hud: (0.0, 0.0),
        beats: 0,
        glide_ccs: [0.0; 128],
        glide_bend: 0.5,
        glide_rate: GLIDE_RATE,
        fade: 1.0,
        pending_sketch: None,
        keys: presets::load_keys(),
        key_setup: None,
    };
    if cfg!(target_arch = "wasm32") {
        model.show_hud = false;
        model.open_knobs();
        model.glide_ccs = model.prev_ccs;
    }
    if args.iter().any(|a| a == "--audio") {
        model.set_input(InputSource::Audio);
    }
    if let Some(p) = model.panel.as_ref().filter(|_| args.iter().any(|a| a == "--open")) {
        p.open_in_browser();
    }
    model
}

impl Model {
    fn set_input(&mut self, input: InputSource) {
        if input == InputSource::Audio && self.audio.is_none() && !self.start_audio() {
            log_warn!("Staying on MIDI.");
            return;
        }
        if input == InputSource::Midi {
            // Stops capture and the engine, so MIDI mode costs no CPU.
            self.audio = None;
        }
        self.input = input;
        log_info!("Note input: {}", if input == InputSource::Audio { "audio" } else { "MIDI" });
    }

    fn start_audio(&mut self) -> bool {
        match AudioInput::start(self.audio_engine, self.audio_gate_db, self.audio_source.as_deref()) {
            Ok(a) => {
                self.audio = Some(a);
                self.audio_error = None;
                true
            }
            Err(e) => {
                log_warn!("Audio input unavailable: {e}");
                self.audio_error = Some(e);
                false
            }
        }
    }

    fn set_source(&mut self, source: Option<String>) {
        if source == self.audio_source {
            return;
        }
        self.audio_source = source;
        self.settings_changed = Some(Instant::now());
        let moved = match (&mut self.audio, &self.audio_source) {
            (Some(a), Some(src)) => a.set_source(src),
            _ => false,
        };
        // A stream not opened through `pulse` (or going back to the default
        // input) can't be moved, so capture restarts on the new input.
        if self.audio.is_some() && !moved {
            self.audio = None;
            if !self.start_audio() {
                self.set_input(InputSource::Midi);
            }
        }
        if self.audio.is_none() {
            log_info!("Audio source: {}", self.audio_source.as_deref().unwrap_or("system default"));
        }
    }

    fn set_engine(&mut self, idx: usize) {
        self.audio_engine = idx % audio::ENGINES.len();
        self.settings_changed = Some(Instant::now());
        match &self.audio {
            Some(a) => a.set_engine(self.audio_engine),
            None => log_info!("Audio engine: {} (used when audio input starts)", audio::ENGINES[self.audio_engine]),
        }
    }

    fn set_gate(&mut self, db: f32) {
        self.audio_gate_db = db.clamp(-90.0, -6.0);
        self.settings_changed = Some(Instant::now());
        if let Some(a) = &self.audio {
            a.set_gate(self.audio_gate_db);
        }
    }

    /// Starts a switch to sketch `idx`: the current one fades out first.
    fn select_sketch(&mut self, idx: usize) {
        self.pending_sketch = Some(idx % self.registry.len());
    }

    fn switch_sketch_now(&mut self, idx: usize) {
        self.sketch_idx = idx;
        self.active = self.registry[self.sketch_idx].1();
        print_sketch_info(&*self.active);
        self.presets = PresetStore::load(self.active.name());
        self.preset_idx = 0;
        self.preset_scroll_accum = 0.0;
        self.open_knobs();
    }

    /// Visitors to the web version rarely have a controller, and with every
    /// knob at zero the sketches are small and slow. Until a real knob is
    /// moved, each sketch opens with values that suit it.
    fn open_knobs(&mut self) {
        let knobs = matches!(self.midi_state.lock().unwrap().last_control, Some(midi::Control::Cc(_)));
        if !cfg!(target_arch = "wasm32") || knobs {
            return;
        }
        let mut ccs = [0.5; 128];
        match self.active.name() {
            "cardano" if !self.presets.list.is_empty() => ccs = self.presets.list[0].ccs,
            "mandala" => (ccs[25], ccs[26]) = (0.95, 0.75),
            "rings" => (ccs[25], ccs[26], ccs[28]) = (0.2, 0.25, 0.2),
            _ => {}
        }
        self.set_ccs(ccs);
    }

    fn set_ccs(&mut self, ccs: [f32; 128]) {
        self.midi_state.lock().unwrap().ccs = ccs;
        self.prev_ccs = ccs;
    }

    fn load_preset(&mut self, idx: usize) {
        if let Some(p) = self.presets.list.get(idx) {
            let ccs = p.ccs;
            log_info!("Preset loaded: {}", p.name);
            self.preset_idx = idx;
            self.set_ccs(ccs);
            self.glide_rate = PRESET_GLIDE_RATE;
        }
    }

    fn save_preset(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.presets.add(name.to_string(), self.prev_ccs);
        self.preset_idx = self.presets.list.iter().position(|p| p.name == name).unwrap_or(0);
        self.presets.save();
        log_info!("Preset saved: {name}");
    }

    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::Sketch { idx } => self.select_sketch(idx),
            Command::Action { idx } => {
                if let Some(&(key, _)) = self.active.actions().get(idx) {
                    self.active.key_pressed(key);
                }
            }
            Command::Pad { slot } => self.hit_pad(slot),
            Command::Input { audio } => self.set_input(if audio { InputSource::Audio } else { InputSource::Midi }),
            Command::Engine { idx } => self.set_engine(idx),
            Command::Gate { db } => self.set_gate(db),
            Command::Source { name } => self.set_source(name),
            Command::Cc { cc, value } => {
                // Written where the controller's values land; `update` then sees
                // the change exactly as if a knob had moved.
                if let Some(v) = self.midi_state.lock().unwrap().ccs.get_mut(cc as usize) {
                    *v = value.clamp(0.0, 1.0);
                }
            }
            Command::Bend { value } => self.midi_state.lock().unwrap().pitch_bend = value.clamp(0.0, 1.0),
            Command::Note { note, velocity, on } => {
                self.midi_state.lock().unwrap().note(note, velocity.clamp(0.0, 1.0), on);
            }
            Command::Assign { slot, control } => {
                self.layout.assign(slot, control);
                self.layout.save();
            }
            Command::ResetLayout => {
                self.layout = ControllerLayout::default();
                self.layout.save();
            }
            Command::ConfigureKeys => {
                self.key_setup = Some(KeySetup::Low);
                log_info!("Keyboard setup: press the lowest key");
            }
            Command::CancelKeys => {
                if self.key_setup.take().is_some() {
                    log_info!("Keyboard setup cancelled");
                }
            }
            Command::ResetKeys => {
                self.key_setup = None;
                self.set_keys(KeyRange::default());
            }
            Command::LoadPreset { idx } => self.load_preset(idx),
            Command::SavePreset { name } => self.save_preset(&name),
            Command::DeletePreset { idx } => {
                if idx < self.presets.list.len() {
                    let p = self.presets.list.remove(idx);
                    self.presets.save();
                    self.preset_idx = self.preset_idx.min(self.presets.list.len().saturating_sub(1));
                    log_info!("Preset deleted: {}", p.name);
                }
            }
            Command::Hud { on } => self.show_hud = on,
        }
    }

    fn set_keys(&mut self, keys: KeyRange) {
        self.keys = keys;
        presets::save_keys(keys);
        log_info!(
            "Keyboard: {} to {} ({} keys)",
            note_name(keys.low),
            note_name(keys.high),
            keys.high - keys.low + 1,
        );
    }

    /// Feeds MIDI keys played to a running keyboard setup.
    fn learn_keys(&mut self, events: &std::collections::VecDeque<NoteEvent>) {
        for ev in events.iter().filter(|e| e.on) {
            match self.key_setup {
                Some(KeySetup::Low) => {
                    self.key_setup = Some(KeySetup::High { low: ev.note });
                    log_info!("Keyboard setup: lowest key {}; now press the highest", note_name(ev.note));
                }
                // The same key again is a double press, not a one-key keyboard.
                Some(KeySetup::High { low }) if ev.note != low => {
                    self.key_setup = None;
                    self.set_keys(KeyRange { low: low.min(ev.note), high: low.max(ev.note) });
                }
                _ => {}
            }
        }
    }

    /// A pad slot (bank A's 8, then bank B's) was hit, on the MPK or the panel.
    fn hit_pad(&mut self, slot: usize) {
        let (bank, i) = (slot / PADS_PER_BANK, slot % PADS_PER_BANK);
        match bank {
            0 => {
                if let Some(&(key, _)) = self.active.actions().get(i) {
                    self.active.key_pressed(key);
                }
            }
            1 => {
                if let Some(&(key, _)) = APP_ACTIONS.get(i) {
                    self.press(key);
                }
            }
            _ => {}
        }
    }

    /// The app's keys; anything it doesn't use goes to the sketch.
    fn press(&mut self, key: Key) {
        match key {
            Key::Tab => self.select_sketch(self.pending_sketch.unwrap_or(self.sketch_idx) + 1),
            Key::H => self.show_hud = !self.show_hud,
            Key::W => match &self.panel {
                Some(p) => p.open_in_browser(),
                None => log_warn!("The control panel isn't running."),
            },
            Key::A => {
                let next = if self.input == InputSource::Midi { InputSource::Audio } else { InputSource::Midi };
                self.set_input(next);
            }
            Key::E => self.set_engine(self.audio_engine + 1),
            Key::Minus | Key::Equals => {
                self.set_gate(self.audio_gate_db + if key == Key::Minus { -3.0 } else { 3.0 });
                log_info!("Audio gate: {:.0} dB", self.audio_gate_db);
            }
            Key::S => self.preset_mode = PresetMode::Naming { buf: String::new(), skip: true },
            Key::Return => self.load_preset(self.preset_idx),
            _ => self.active.key_pressed(key),
        }
    }

    fn publish_status(&mut self, midi: &MidiState) {
        let Some(panel) = &self.panel else { return };
        // The page polls ~10 times a second, so a snapshot per frame is wasted.
        if self.published.elapsed() < Duration::from_millis(40) {
            return;
        }
        self.published = Instant::now();
        let audio = self.audio.as_ref().map(|a| {
            let s = a.state.lock().unwrap();
            AudioStatus {
                device: a.device.clone(),
                level_db: s.level_db,
                load: s.load,
                latency_ms: s.latency_ms,
                engine_error: s.engine_error.clone(),
            }
        });
        let status = Status {
            has_audio: audio::AVAILABLE,
            sketches: self.registry.iter().map(|(n, _)| *n).collect(),
            sketch: self.sketch_idx,
            info: self.active.hud_info(),
            actions: self.active.actions().iter().map(|(_, label)| *label).collect(),
            app_actions: APP_ACTIONS.iter().map(|(_, label)| *label).collect(),
            params: self.active.params().iter()
                .map(|p| ParamStatus { cc: p.cc, name: p.name, min: p.min, max: p.max, raw: self.prev_ccs[p.cc as usize] })
                .collect(),
            layout: self.layout.clone(),
            ccs: self.prev_ccs.to_vec(),
            pitch_bend: midi.pitch_bend,
            pads: midi.pads.to_vec(),
            last_control: midi.last_control,
            control_moves: midi.control_moves,
            scroll_cc: presets::SCROLL_CC,
            presets: self.presets.list.iter().map(|p| p.name.clone()).collect(),
            preset: self.preset_idx,
            hud: self.show_hud,
            fps: self.fps,
            bpm: self.music_hud.1,
            beats: self.beats,
            audio_on: self.input == InputSource::Audio,
            midi_port: midi.port.clone(),
            midi_active: self.last_midi_t.elapsed() < Duration::from_millis(500),
            notes: (0..128u8).filter(|&n| midi.notes[n as usize].on).collect(),
            keys: self.keys,
            key_setup: self.key_setup.map(|k| match k {
                KeySetup::Low => "low",
                KeySetup::High { .. } => "high",
            }),
            engines: audio::ENGINES.to_vec(),
            engine: self.audio_engine,
            gate_db: self.audio_gate_db,
            source: self.audio_source.clone(),
            audio,
            audio_error: self.audio_error.clone(),
        };
        panel.publish(status);
    }
}

fn received_character(_app: &App, model: &mut Model, ch: char) {
    if let PresetMode::Naming { ref mut buf, ref mut skip } = model.preset_mode {
        if *skip { *skip = false; return; }
        match ch {
            '\x08' => { buf.pop(); }
            c if !c.is_control() => buf.push(c),
            _ => {}
        }
    }
}

fn key_pressed(_app: &App, model: &mut Model, key: Key) {
    // In naming mode only control keys are handled; characters come via received_character.
    if matches!(model.preset_mode, PresetMode::Naming { .. }) {
        match key {
            Key::Return => {
                let name = if let PresetMode::Naming { ref buf, .. } = model.preset_mode {
                    buf.trim().to_string()
                } else {
                    String::new()
                };
                model.save_preset(&name);
                model.preset_mode = PresetMode::Normal;
            }
            Key::Escape => model.preset_mode = PresetMode::Normal,
            _ => {}
        }
        return;
    }

    model.press(key);
}

fn update(app: &App, model: &mut Model, update: Update) {
    // A stall (a hidden browser tab, a dragged window) counts as one longish
    // frame, so simulations carry on instead of leaping.
    let dt = (update.since_last.secs() as f32).min(MAX_FRAME_SECS);
    #[cfg(target_arch = "wasm32")]
    browser::fit_canvas(app);
    model.fps = app.fps();
    if let Some(cmds) = model.panel.as_ref().map(Panel::commands) {
        for cmd in cmds {
            model.apply(cmd);
        }
    }
    if model.settings_changed.is_some_and(|t| t.elapsed() > Duration::from_millis(500)) {
        model.settings_changed = None;
        AudioSettings { engine: model.audio_engine, gate_db: model.audio_gate_db, source: model.audio_source.clone() }.save();
    }
    let mut midi_snapshot = {
        let mut s = model.midi_state.lock().unwrap();
        let snap = s.clone();
        s.recent_events.clear();
        s.pad_hits.clear();
        snap
    };

    // Pads trigger actions in either input mode; they are never notes.
    if !midi_snapshot.pad_hits.is_empty() {
        model.last_midi_t = Instant::now();
        if !model.midi_pad_seen {
            log_info!("MIDI pads: OK");
            model.midi_pad_seen = true;
        }
    }
    for &note in &midi_snapshot.pad_hits {
        if let Some(slot) = model.layout.pads.iter().position(|&c| c == midi::Control::Pad(note)) {
            model.hit_pad(slot);
        }
    }

    // Keyboard setup listens to the MIDI keys, whichever source is active.
    if model.key_setup.is_some() {
        model.learn_keys(&midi_snapshot.recent_events);
    }
    midi_snapshot.keys = model.keys;

    // In audio mode the detected notes replace MIDI's; knobs stay on MIDI.
    let mut onsets = Vec::new();
    let mut loudness = None;
    if model.input == InputSource::Audio {
        if let Some(a) = &model.audio {
            let mut s = a.state.lock().unwrap();
            midi_snapshot.notes = s.notes;
            midi_snapshot.recent_events = std::mem::take(&mut s.recent_events);
            onsets.extend(s.onsets.drain(..));
            loudness = Some(((s.level_db - a.gate_db()) / 30.0).clamp(0.0, 1.0));
        }
    }
    // On a source switch, release notes the old source still held so
    // sketches tracking held notes (chords, tension) don't get stuck.
    if model.input != model.last_input {
        for n in 0..128 {
            if model.last_notes_on[n] && !midi_snapshot.notes[n].on {
                midi_snapshot.recent_events.push_back(NoteEvent { note: n as u8, velocity: 0.0, on: false });
            }
        }
        model.last_input = model.input;
    }
    for n in 0..128 {
        model.last_notes_on[n] = midi_snapshot.notes[n].on;
    }

    let cc_changed = midi_snapshot.ccs.iter().enumerate()
        .any(|(i, &val)| (val - model.prev_ccs[i]).abs() > f32::EPSILON);
    if cc_changed {
        model.last_midi_t = Instant::now();
        if !model.midi_cc_seen {
            log_info!("MIDI knobs: OK");
            model.midi_cc_seen = true;
        }
    }

    // Preset scroll: accumulate CC deltas; one step per 10 MIDI ticks (~1/12 turn).
    if !model.presets.list.is_empty() {
        let cur   = midi_snapshot.ccs[presets::SCROLL_CC as usize];
        let prev  = model.prev_ccs[presets::SCROLL_CC as usize];
        model.preset_scroll_accum += cur - prev;
        let step = 10.0 / 127.0;
        let n = model.presets.list.len();
        while model.preset_scroll_accum >= step {
            model.preset_scroll_accum -= step;
            model.preset_idx = (model.preset_idx + 1) % n;
        }
        while model.preset_scroll_accum <= -step {
            model.preset_scroll_accum += step;
            model.preset_idx = (model.preset_idx + n - 1) % n;
        }
    }

    model.prev_ccs = midi_snapshot.ccs;

    if !midi_snapshot.recent_events.is_empty() {
        model.last_midi_t = Instant::now();
        if !model.midi_note_seen {
            log_info!("MIDI notes: OK");
            model.midi_note_seen = true;
        }
    }

    // Sketch switches fade through black.
    match model.pending_sketch {
        Some(idx) => {
            model.fade = (model.fade + dt / FADE_OUT_SECS).min(1.0);
            if model.fade >= 1.0 {
                model.pending_sketch = None;
                model.switch_sketch_now(idx);
            }
        }
        None => model.fade = (model.fade - dt / FADE_IN_SECS).max(0.0),
    }

    let source = if model.input == InputSource::Audio { music::Source::Audio } else { music::Source::Midi };
    midi_snapshot.music = model.music.step(
        source,
        &midi_snapshot.recent_events,
        &midi_snapshot.notes,
        &onsets,
        loudness,
        dt,
    );
    model.music_hud = (midi_snapshot.music.pulse, midi_snapshot.music.bpm);
    model.beats += midi_snapshot.music.on_beat() as u64;

    // The panel and HUD show the knobs as set; the sketch sees them glide.
    model.publish_status(&midi_snapshot);
    let k = 1.0 - (-model.glide_rate * dt).exp();
    model.glide_rate = (model.glide_rate + GLIDE_RECOVER * dt).min(GLIDE_RATE);
    for (g, &raw) in model.glide_ccs.iter_mut().zip(&midi_snapshot.ccs) {
        *g = glide(*g, raw, k);
    }
    model.glide_bend = glide(model.glide_bend, midi_snapshot.pitch_bend, k);
    midi_snapshot.ccs = model.glide_ccs;
    midi_snapshot.pitch_bend = model.glide_bend;
    model.active.update(&midi_snapshot, dt);
}

/// One glide step from `value` toward `target`; lands exactly once close.
fn glide(value: f32, target: f32, k: f32) -> f32 {
    let next = value + (target - value) * k;
    if (target - next).abs() < 1e-4 { target } else { next }
}

/// HUD lines describing the note source: [A] toggles, [E] cycles engines, [-]/[=] gate.
fn input_hud(model: &Model) -> Vec<(String, Srgb<u8>)> {
    let mut lines = Vec::new();
    match (&model.audio, model.input) {
        (Some(a), InputSource::Audio) => {
            let s = a.state.lock().unwrap();
            let engine = audio::ENGINES[s.engine];
            match &s.engine_error {
                Some(_) => lines.push((format!("AUDIO {engine} unavailable"), RED)),
                None => lines.push((format!("AUDIO {engine} ~{:.0}ms", s.latency_ms), CYAN)),
            }
            let busy = if s.load > 0.8 { " BUSY" } else { "" };
            lines.push((format!("{:.0}dB gate {:.0} cpu {:.0}%{busy}", s.level_db, a.gate_db(), s.load * 100.0), DIMGRAY));
            let held: Vec<String> = (0..128u8).filter(|&n| s.notes[n as usize].on).map(note_name).collect();
            if !held.is_empty() {
                lines.push((held.join(" "), WHITE));
            }
        }
        _ => {
            let err = if model.audio_error.is_some() { "  (audio failed)" } else { "" };
            lines.push((format!("MIDI in{err}"), if err.is_empty() { DIMGRAY } else { RED }));
        }
    }
    // A bar that swells on each beat, and the tempo once it's locked.
    let (pulse, bpm) = model.music_hud;
    let bar = "|".repeat((pulse * 12.0).round() as usize);
    let tempo = if bpm > 0.0 { format!("{bpm:.0} bpm") } else { "beat".to_string() };
    lines.push((format!("{tempo} {bar}"), if pulse > 0.5 { WHITE } else { DIMGRAY }));
    lines
}

fn view(app: &App, model: &Model, frame: Frame) {
    let draw = app.draw();
    let win = app.window_rect();

    {
        let dqp = frame.device_queue_pair();
        let mut encoder = frame.command_encoder();
        model.active.render_offscreen(dqp.device(), dqp.queue(), &mut *encoder, win);
    }

    draw.background().color(BLACK);
    model.active.view(&draw, win);
    draw.to_frame(app, &frame).unwrap();

    // Sketches that implement raw_render() draw here via their own wgpu pipeline.
    {
        let dqp = frame.device_queue_pair();
        let mut encoder = frame.command_encoder();
        let target = frame.texture_view();
        model.active.raw_render(dqp.device(), dqp.queue(), &mut *encoder, &**target, win);
    }

    // The switch fade and the HUD go over everything the sketch drew.
    let draw = Draw::new();
    if model.fade > 0.0 {
        let f = model.fade;
        draw.rect().wh(win.wh()).color(srgba(0.0, 0.0, 0.0, f * f * (3.0 - 2.0 * f)));
    }

    if model.show_hud {
        let fps = app.fps();
        let name = model.active.name();
        let midi_active = model.last_midi_t.elapsed().as_millis() < 500;

        let dot_color = if midi_active { GREEN } else { DIMGRAY };
        let hud_x = win.left() + 10.0;
        let hud_y = win.top() - 14.0;

        draw.text(&format!("{name}   {fps:.0} fps"))
            .color(WHITE)
            .font_size(14)
            .x_y(hud_x + 90.0, hud_y)
            .w_h(180.0, 20.0);

        draw.ellipse()
            .x_y(hud_x + 185.0, hud_y)
            .radius(5.0)
            .color(dot_color);

        let mut next_y = hud_y - 20.0;

        for (line, color) in input_hud(model) {
            draw.text(&line)
                .color(color)
                .font_size(12)
                .x_y(hud_x + 95.0, next_y)
                .w_h(200.0, 16.0);
            next_y -= 16.0;
        }

        if let Some(info) = model.active.hud_info() {
            draw.text(&info)
                .color(GRAY)
                .font_size(13)
                .x_y(hud_x + 90.0, next_y)
                .w_h(180.0, 20.0);
            next_y -= 18.0;
        }

        for param in model.active.params() {
            let val = param.read_from(&model.prev_ccs);
            draw.text(&format!("CC{:02} {:<10} {:.2}", param.cc, param.name, val))
                .color(DIMGRAY)
                .font_size(12)
                .x_y(hud_x + 95.0, next_y)
                .w_h(200.0, 16.0);
            next_y -= 16.0;
        }

        // Preset browser: show the currently highlighted preset.
        if !model.presets.list.is_empty() {
            let n = model.presets.list.len();
            let name = &model.presets.list[model.preset_idx].name;
            draw.text(&format!("> {} ({}/{})", name, model.preset_idx + 1, n))
                .color(YELLOW)
                .font_size(12)
                .x_y(hud_x + 95.0, next_y)
                .w_h(200.0, 16.0);
            next_y -= 16.0;
        }

        if let Some(p) = &model.panel {
            draw.text(&format!("[W] panel  {}", p.url.trim_start_matches("http://")))
                .color(DIMGRAY)
                .font_size(12)
                .x_y(hud_x + 95.0, next_y)
                .w_h(200.0, 16.0);
            next_y -= 16.0;
        }

        // Naming prompt (shown at bottom of HUD when saving).
        if let PresetMode::Naming { ref buf, .. } = model.preset_mode {
            draw.text(&format!("Save as: {}_", buf))
                .color(CYAN)
                .font_size(12)
                .x_y(hud_x + 95.0, next_y)
                .w_h(200.0, 16.0);
        }
    } else if let PresetMode::Naming { ref buf, .. } = model.preset_mode {
        // Show naming prompt even when the HUD is hidden.
        let hud_x = win.left() + 10.0;
        let hud_y = win.top() - 14.0;
        draw.text(&format!("Save as: {}_", buf))
            .color(CYAN)
            .font_size(14)
            .x_y(hud_x + 95.0, hud_y)
            .w_h(200.0, 20.0);
    }

    draw.to_frame(app, &frame).unwrap();
}
