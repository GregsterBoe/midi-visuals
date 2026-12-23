// Opens the built browser version (dist/) in Chromium and plays a chord on
// every sketch. Fails if one crashes or doesn't react.
//   trunk build --release && node web/smoke.mjs      (needs `npm i playwright`)
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { createRequire } from "node:module";
const { chromium } = createRequire(import.meta.url)("playwright");

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".wasm": "application/wasm" };
// Served from a folder, as GitHub Pages does.
const BASE = "/midi-visuals/";
const server = createServer(async (req, res) => {
  const path = new URL(req.url, "http://x").pathname;
  const file = path === BASE ? "index.html" : normalize(path.slice(BASE.length));
  try {
    const body = await readFile(join("dist", file));
    res.writeHead(200, { "Content-Type": TYPES[extname(file)] ?? "application/octet-stream" }).end(body);
  } catch {
    res.writeHead(404).end();
  }
}).listen(0, "127.0.0.1");
await new Promise((r) => server.once("listening", r));

const browser = await chromium.launch({
  args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"],
});
const page = await browser.newPage({ viewport: { width: 640, height: 480 } });
page.setDefaultTimeout(30_000);
const errors = [];
page.on("console", (m) => m.type() === "error" && errors.push(m.text().slice(0, 1500)));
// winit leaves main() by throwing, which is not an error.
page.on("pageerror", (e) => /control flow/.test(e.message) || errors.push(e.message));

const state = () => page.evaluate(() => window.midiVisuals.state(0).status);
const command = (c) => page.evaluate((c) => window.midiVisuals.command(c), c);
const until = (what, test, arg) =>
  page.waitForFunction(test, arg, { polling: 100 }).catch(() => { throw new Error(`${what}\n${errors.join("\n")}`); });

let failed = false;
try {
  await page.goto(`http://127.0.0.1:${server.address().port}${BASE}`);
  await page.click("#start-demo");
  await page.click("#demo"); // off again: the test plays its own notes
  for (const [idx, name] of (await state()).sketches.entries()) {
    await command({ cmd: "sketch", idx });
    await until(`${name} didn't start`, (i) => window.midiVisuals.state(0).status.sketch === i, idx);
    const { beats } = await state();
    for (const note of [53, 57, 60]) await command({ cmd: "note", note, velocity: 0.9, on: true });
    await until(`${name} didn't react`, (b) => window.midiVisuals.state(0).status.beats > b, beats);
    await page.waitForTimeout(1500);
    for (const note of [53, 57, 60]) await command({ cmd: "note", note, velocity: 0, on: false });
    // Notes let go again proves the app still runs after drawing.
    await until(`${name} stopped`, () => window.midiVisuals.state(0).status.notes.length === 0);
    if (process.argv[2]) await page.screenshot({ path: join(process.argv[2], `${name}.png`) });
    console.log(`ok ${name}`);
  }
  if (errors.length) throw new Error(errors.join("\n"));
} catch (e) {
  console.error(e.message);
  failed = true;
}
await browser.close();
server.close();
process.exit(failed ? 1 : 0);
