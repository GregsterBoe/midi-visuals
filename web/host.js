// The page around the visuals. The app (src/browser.rs) calls the exported
// functions; the page calls the app through `window.wasmBindings`, which Trunk
// sets before it fires `TrunkApplicationStarted`.

const $ = (id) => document.getElementById(id);
const app = () => window.wasmBindings;

// ── Called by the app ───────────────────────────────────────────────────────

let maxTexture;
export function max_texture_size() {
  if (maxTexture === undefined) {
    const gl = document.createElement("canvas").getContext("webgl2");
    maxTexture = gl ? gl.getParameter(gl.MAX_TEXTURE_SIZE) : 0;
    gl?.getExtension("WEBGL_lose_context")?.loseContext();
    if (!gl) $("start-text").textContent =
      "This browser can't show the visuals: they need WebGL2. Try a current Chrome, Edge or Firefox with hardware acceleration switched on.";
  }
  return maxTexture;
}

export function viewport() {
  return new Float32Array([window.innerWidth - panelWidth(), window.innerHeight]);
}

export function sketch_from_address() {
  return new URLSearchParams(location.search).get("sketch") ?? "";
}

export function toggle_panel() { showPanel($("panel-frame").hidden); }

export function app_ready() {
  // The exports may be published just after this call.
  const wait = setInterval(() => {
    if (!app()) return;
    clearInterval(wait);
    ready();
  }, 20);
}

// A crash leaves the last frame standing, so say what happened.
addEventListener("error", (e) => {
  if (!(e.error instanceof WebAssembly.RuntimeError)) return;
  demo.crashed();
  $("start").hidden = false;
  $("start-buttons").hidden = $("bar").hidden = true;
  $("start-text").textContent = "The visuals stopped because of an error. Reload the page to start again.";
  $("start-hint").textContent = "Details are in the browser's console (F12).";
});

// ── Panel ───────────────────────────────────────────────────────────────────

window.midiVisuals = {
  state: (since) => JSON.parse(app().panel_state(since)),
  command: (cmd) => app().panel_command(JSON.stringify(cmd)),
};

const panelWidth = () => $("panel-frame").hidden ? 0 : Math.min(460, window.innerWidth);

function showPanel(on) {
  const frame = $("panel-frame");
  if (on && !frame.src) frame.src = "panel.html";
  frame.hidden = !on;
  $("panel").setAttribute("aria-pressed", on);
  layout();
  if (!on) focusCanvas();
}

function layout() {
  document.documentElement.style.setProperty("--panel", panelWidth() + "px");
}
addEventListener("resize", layout);

// The shortcuts are the canvas's, so it needs the focus back after a click.
const focusCanvas = () => document.querySelector("canvas")?.focus();

// ── MIDI ────────────────────────────────────────────────────────────────────

let access = null;

async function connectMidi() {
  if (!navigator.requestMIDIAccess) {
    return "This browser has no MIDI support. Chrome, Edge and Firefox do.";
  }
  try {
    access ??= await navigator.requestMIDIAccess();
  } catch (_) {
    return "The browser didn't allow MIDI. You can change that in the site settings next to the address.";
  }
  access.onstatechange = bindInputs;
  return bindInputs() ? "" : "No MIDI device found. Plug one in and it connects by itself.";
}

/** Listens to every device, including ones plugged in later. Returns how many. */
function bindInputs() {
  const inputs = [...access.inputs.values()].filter((i) => i.state === "connected" && !/midi through/i.test(i.name));
  for (const i of inputs) i.onmidimessage = (e) => app().midi_message(e.data);
  const names = [...new Set(inputs.map((i) => i.name))];
  app().midi_ports(names.join(" + "));
  $("midi").textContent = names.length ? `MIDI: ${names.length === 1 ? names[0] : names.length + " devices"}` : "Connect MIDI";
  $("midi").title = names.join(", ") || "Connect MIDI devices";
  if (names.length) demo.stop();
  return names.length;
}

// ── Demo ────────────────────────────────────────────────────────────────────
// A few chords with a melody over them, sent in as if played on a keyboard.

const demo = {
  timer: null,
  step: 0,
  held: [],
  // C, Am, F, G7, Em, Am, Bdim, G7
  chords: [[48, 52, 55], [45, 48, 52], [41, 45, 48], [43, 47, 50, 53], [40, 43, 47], [45, 48, 52], [47, 50, 53], [43, 47, 50, 53]],
  start() {
    if (this.timer) return;
    this.step = 0;
    this.timer = setInterval(() => this.tick(), 300);
    $("demo").setAttribute("aria-pressed", "true");
    this.tick();
  },
  stop() {
    clearInterval(this.timer);
    this.timer = null;
    $("demo").setAttribute("aria-pressed", "false");
    this.release(() => true);
  },
  crashed() { clearInterval(this.timer); },
  play(note, velocity) {
    app().midi_message(new Uint8Array([0x90, note, velocity]));
    this.held.push(note);
  },
  release(which) {
    for (const n of this.held.filter(which)) app().midi_message(new Uint8Array([0x80, n, 0]));
    this.held = this.held.filter((n) => !which(n));
  },
  tick() {
    const chord = this.chords[Math.floor(this.step / 8) % this.chords.length];
    const beat = this.step % 8;
    this.release(beat === 0 ? () => true : (n) => n >= 60);
    if (beat === 0) for (const n of chord) this.play(n, 95);
    else if (beat % 2 === 0 || Math.random() < 0.35) {
      const n = chord[Math.floor(Math.random() * chord.length)];
      this.play(n + (Math.random() < 0.5 ? 24 : 36), 60 + Math.floor(Math.random() * 50));
    }
    this.step++;
  },
};

// ── Buttons ─────────────────────────────────────────────────────────────────

function ready() {
  $("start-text").textContent = "Visuals that react to what you play.";
  $("start-hint").textContent = "No keyboard? Open Controls for a piano you can click.";
  $("start-buttons").hidden = false;
  $("midi").textContent = "Connect MIDI";
  $("start-midi").focus();
}

function begin() {
  $("start").hidden = true;
  $("bar").hidden = false;
  focusCanvas();
}

$("start-midi").onclick = async () => {
  const problem = await connectMidi();
  if (problem) $("start-hint").textContent = problem;
  else begin();
};
$("start-demo").onclick = () => { begin(); demo.start(); };
$("midi").onclick = async () => {
  const problem = await connectMidi();
  if (problem) alert(problem);
  focusCanvas();
};
$("demo").onclick = () => { demo.timer ? demo.stop() : demo.start(); focusCanvas(); };
$("next").onclick = () => {
  const { status } = window.midiVisuals.state(Number.MAX_SAFE_INTEGER);
  window.midiVisuals.command({ cmd: "sketch", idx: status.sketch + 1 });
  focusCanvas();
};
$("panel").onclick = toggle_panel;
$("pop").onclick = () => { showPanel(false); window.open("panel.html", "midi-visuals-panel", "width=1100,height=850"); };
$("full").onclick = () => {
  if (document.fullscreenElement) document.exitFullscreen();
  else document.documentElement.requestFullscreen();
  focusCanvas();
};

// The buttons and the pointer fade away while nobody touches the mouse.
let idle;
function awake() {
  document.body.classList.remove("idle");
  clearTimeout(idle);
  idle = setTimeout(() => { if ($("start").hidden) document.body.classList.add("idle"); }, 3000);
}
for (const e of ["pointermove", "pointerdown"]) addEventListener(e, awake);
awake();
