# Optimization Notes

Reference for future sketches. Written after a deep dive into Nannou 0.19 internals
while optimizing the particles sketch (Phase 7, step 1).

---

## Nannou Draw API — What It Actually Does

Understanding the cost model of `draw.*` calls is the foundation for all
rendering decisions.

- Every `draw.ellipse()`, `draw.rect()`, etc. **tessellates on the CPU** each
  frame. A circle is tessellated into roughly 64 triangles by default. For a
  single shape this is negligible; for thousands it dominates.
- Nannou's draw system is **retained-mode**: primitives accumulate in an
  intermediary mesh and are flushed to the GPU when `draw.to_frame()` is called.
  Multiple `draw.*` calls do not automatically become one GPU draw call.
- `draw.mesh().indexed_colored(points, indices)` bypasses Nannou's tessellator
  entirely — you supply raw vertices and indices and Nannou forwards them to the
  GPU as-is. This is the escape hatch for high object counts.

---

## General Optimization Patterns

### 1. Batch geometry with `draw.mesh()` for any sketch with many objects

Replace N individual `draw.ellipse()` / `draw.rect()` calls with one
`draw.mesh().indexed_colored()` call that contains all geometry.

```rust
// Instead of:
for obj in &self.objects {
    draw.ellipse().xy(obj.pos).radius(r).color(obj.color);
}

// Do:
draw.mesh().indexed_colored(
    self.mesh_verts.iter().copied(),
    self.mesh_idx.iter().copied(),
);
```

Break-even is roughly a few hundred objects; beyond that the gap widens fast.

**Nannou mesh API specifics (don't guess, these burned time):**
- `points` items must be `(P, C)` where `P: Into<Point3>` — that is `Vec3`,
  **not** `Vec2`. Use `vec3(x, y, 0.0)` for 2D positions.
- `indices` items are `usize`, not `u32`.
- `C: IntoLinSrgba<f32>` — `Hsla`, `Hsl`, `Hsva`, `LinSrgba`, `Srgba` all work.
  `Hsl` and `Hsla` are `Copy`, so `.iter().copied()` works on stored buffers.

### 2. Use quads instead of circles for small particles

A quad (square billboard) is 4 vertices + 6 indices = 2 triangles.
Nannou's tessellated circle is ~64 triangles. At radius ≤ 5 px the difference
is invisible on screen. The vertex count reduction is 16×.

For larger shapes where roundness matters, consider a 6- or 8-sided polygon
(hexagon/octagon) — still 4–8× cheaper than the default circle tessellation.

### 3. Pre-allocate mesh buffers on the struct; reuse every frame

Allocating a fresh `Vec` with 40 000 entries every frame at 60 fps means
the allocator sees ~2.4 million items/sec. Even with a fast allocator this
is measurable overhead and generates GC pressure in profiles.

```rust
pub struct MySketch {
    objects: Vec<Object>,
    mesh_verts: Vec<(Vec3, Hsla)>,  // pre-allocated, cleared each frame
    mesh_idx: Vec<usize>,
}

impl MySketch {
    pub fn new() -> Self {
        Self {
            objects: Vec::new(),
            mesh_verts: Vec::with_capacity(MAX_OBJECTS * 4),
            mesh_idx: Vec::with_capacity(MAX_OBJECTS * 6),
        }
    }
}
```

`Vec::clear()` drops elements but keeps the backing allocation. After the
first frame that fills the buffers to their peak, no further allocation occurs.

### 4. Build geometry in `update()`, not `view()`

The `Sketch` trait's `view()` takes `&self` (immutable). Building geometry
there would require `RefCell` for buffer reuse, or a fresh allocation every
frame. Instead, populate the buffers at the end of `update()` which has
`&mut self`:

```rust
fn update(&mut self, midi: &MidiState, dt: f32) {
    // ... physics, spawn, retain ...
    self.build_mesh();  // repopulate mesh_verts and mesh_idx
}

fn view(&self, draw: &Draw, _win: Rect) {
    if self.mesh_verts.is_empty() { return; }
    draw.mesh().indexed_colored(
        self.mesh_verts.iter().copied(),
        self.mesh_idx.iter().copied(),
    );
}
```

### 5. Cap unbounded collections properly

A per-event spawn loop that only checks the cap before each event can exceed
the cap if multiple events arrive in one frame. Use `saturating_sub` + `min`:

```rust
for _ in midi.note_on_events() {
    let remaining = CAP.saturating_sub(self.objects.len());
    if remaining > 0 {
        self.spawn(spawn_count.min(remaining), ...);
    }
}
```

### 6. Prefer `retain()` for dead-object removal

`Vec::retain()` is a single in-place pass with no extra allocation.
Alternatives like `drain_filter` or rebuilding the vec have worse cache
behaviour or need a temporary buffer.

```rust
self.particles.retain(|p| p.lifetime > 0.0);
```

### 7. Avoid holding the MIDI mutex across slow work

The MIDI callback runs on its own thread and tries to lock the same mutex.
Lock, copy/drain what you need, drop immediately, then do work:

```rust
let snapshot = {
    let mut s = model.midi_state.lock().unwrap();
    let events: Vec<_> = s.recent_events.drain(..).collect();
    MidiState { ccs: s.ccs, notes: s.notes, recent_events: events.into() }
    // lock drops here
};
model.active.update(&snapshot, dt);
```

---

## Per-Sketch Optimization Summary

### `particles`

**Bottleneck removed:** Nannou's per-particle `draw.ellipse()` tessellating
~64 triangles each on the CPU, submitted as N separate draw primitives.

**What was done:**
- Replaced per-particle `draw.ellipse()` with a single
  `draw.mesh().indexed_colored()` call that covers all particles at once.
- Each particle is now a 4-vertex quad (2 triangles) — 16× fewer vertices
  per particle vs. the default circle tessellation.
- `mesh_verts: Vec<(Vec3, Hsla)>` and `mesh_idx: Vec<usize>` live on the
  struct, pre-allocated at `10_000 × 4` and `10_000 × 6` capacity.
- Buffers are rebuilt at the end of `update()` via `build_mesh()` (which has
  `&mut self`), so `view()` only reads — no allocation, no `RefCell` needed.

**Remaining ceiling:** At very high counts (approaching 100k), the CPU-side
`build_mesh()` loop itself becomes the bottleneck. That is the trigger for
Phase 7 step 2 (instanced rendering via a custom `wgpu` pipeline).

---

### `droplets`

**Pass 1 — per-call tessellation** *(~10 FPS → 60 FPS at 400 droplets)*

**Bottleneck removed:** `view()` submitted up to 7,500 `draw.rect()` calls (one per visible
trail cell at 800×600 / 8 px) plus 400 `draw.ellipse()` + 400 `draw.line()` calls per frame.
Every call tessellates on the CPU. At 400 droplets this collapsed to ~10 FPS.

**What was done:**
- Added mesh buffers: `trail_verts/trail_idx` (trail cells) and `drop_verts/drop_idx`
  (droplet tails + heads). Pre-allocated at startup.
- `build_trail_mesh()` + `build_drop_mesh()` emit quads into the two buffers.
  - Each trail cell → 1 quad (4 verts + 6 indices).
  - Each droplet tail → 1 thin quad along the movement vector (skip if stationary).
  - Each droplet head → 1 quad (2 triangles vs ~64 for `draw.ellipse()`).
- `view()` replaced with two `draw.mesh().indexed_colored()` calls.
- Tail quad uses `vec2(-dir.y, dir.x).normalize() * 0.5` for the perpendicular
  half-width — avoids `.perp()` which is not available in the Nannou 0.19 / glam version.

**Pass 2 — trail rebuild cost + color conversion** *(60 FPS → 30 FPS once trail saturates → fixed)*

**Two bottlenecks removed:**

**A. Per-vertex sRGB→linear gamma conversion in `draw.mesh().indexed_colored()`.**
The mesh API trait bound is `C: IntoLinSrgba<f32>`. With `Srgba<f32>` as the stored
color, every vertex triggers a gamma decode (`pow(2.4)`) per RGB channel. At ~30,000
trail vertices × 3 channels × 60 fps, this is ~5.4 M expensive float ops per second.
Fix: changed vertex color type to `LinSrgba<f32>`. `IntoLinSrgba<f32>` for `LinSrgba`
is a no-op copy — zero conversion cost. Colors appear slightly brighter (HSL values
are now treated as linear rather than sRGB), which is visually acceptable for a
music visualizer.

**B. Trail mesh rebuilt from scratch every frame.**
As the trail saturates (~7,500 cells at 800×600 / 8 px), rebuild_trail_mesh emits
~30,000 vertices and ~45,000 indices each frame even though the trail changes slowly.
Fix: split into `build_trail_mesh()` (called every `TRAIL_REBUILD_INTERVAL = 3` frames)
and `build_drop_mesh()` (called every frame). Reduces trail rebuild rate from 60/s to
20/s at 60 fps. The 3-frame lag (~50 ms) is below human perception for a slowly-fading field.

**Ordering with two draw calls:** trail vertices are placed at `z = -1.0`; drop
vertices remain at `z = 0.0`. Nannou sorts draw primitives by z-value, so trail
always sorts before drops — deterministic without merging into one mesh. (The previous
combined-mesh approach was needed only because both calls used the same z = 0.0.)

**Pass 3 — instanced rendering via raw wgpu pipeline** *(replaces Nannou draw API entirely)*

**Motivation:** Pass 1–2 still build geometry on the CPU and hand it to Nannou's draw
system, which re-tessellates and submits N primitives. With instanced rendering the GPU
replicates a single template quad for every instance, eliminating both the CPU mesh-build
and Nannou's internal batching overhead.

**What was done:**

- Replaced `draw.mesh().indexed_colored()` with a hand-written wgpu render pipeline.
  Nannou's `Sketch::view()` becomes a no-op; rendering moves to a new `Sketch::raw_render()`
  method called from `main.rs` after `draw.to_frame()`.

- **Template quad**: 4 vertices at `(-1,1)²`, indices `[0,1,2, 0,2,3]` — uploaded once,
  never changes.

- **Instance buffer**: one 40-byte record per visible quad, uploaded via
  `queue.write_buffer()` each frame:

  ```
  offset  0 — center:  [f32; 2]   world-space center
  offset  8 — axes:    [f32; 4]   [right.xy, up.xy] — encodes orientation + half-extents
  offset 24 — color:   [f32; 4]   linear RGBA
  ```

  For an **axis-aligned square** of half-size `h`: `right=(h,0)`, `up=(0,h)`.
  For an **oriented tail quad**: `right=half_dir` (half the frame displacement),
  `up=perp*0.5` (perpendicular half-width). The same pipeline handles both — only
  the instance data differs.

- **Vertex shader (WGSL)**:
  ```wgsl
  let world = center + local.x * axes.xy + local.y * axes.zw;
  let ndc   = world / (globals.win_size * 0.5);
  ```
  One uniform buffer holds the window size; no MVP matrices needed for 2D.

- **Two `draw_indexed(0..6, 0, range)` calls** per frame: trail instance range first,
  drop instance range second — painter's algorithm with no z values.

- **Lazy init with auto-resize**: `DropletWgpu` is stored as
  `RefCell<Option<DropletWgpu>>` so it can be created on the first `raw_render()` call
  (when a `&wgpu::Device` is available) and recreated at double capacity if the instance
  count ever exceeds the buffer. This pattern keeps wgpu resources self-contained inside
  the sketch with no changes to the `model()` startup flow.

**Nannou-specific gotchas (don't guess, these cost time):**

- `Frame::TEXTURE_FORMAT` is `Rgba16Float` — Nannou renders to an intermediary linear
  HDR texture, not directly to the swap chain. The pipeline's `fragment.targets[0].format`
  must match this, not `Bgra8UnormSrgb`.
- `Frame::DEFAULT_MSAA_SAMPLES` is `4`. The window uses 4× MSAA by default. The pipeline
  `multisample.count` must equal `4` or the render pass panics on a sample-count mismatch.
  Nannou resolves the MSAA texture to non-MSAA after `view()` returns, so our render pass
  targets the 4× MSAA texture and sets `resolve_target: None` (Nannou handles the resolve).
- `frame.texture_view()` returns `&nannou::wgpu::TextureView`, a wrapper that
  `Deref`s to `wgpu::TextureViewHandle` (the raw wgpu type). The render pass descriptor
  needs the raw handle: pass `&**frame.texture_view()` from `main.rs`.
- `LoadOp::Load` is required — our pass draws on top of what Nannou's draw already wrote
  (background + HUD). `LoadOp::Clear` would wipe it.
- `device.create_buffer_init()` requires the `DeviceExt` trait; it is available via
  `use nannou::prelude::*` (`nannou` re-exports `wgpu::util::DeviceExt`).
- `bytemuck::cast_slice::<f32, u8>(&vec)` is the correct way to convert a `Vec<f32>`
  instance buffer to bytes for `queue.write_buffer()`. Add `bytemuck = "1"` to
  `Cargo.toml` (it is already a transitive dependency so no download is needed).

**Remaining ceiling:** the CPU still iterates all cells and droplets each frame to
populate the instance `Vec<f32>`. At very high counts (100k+ instances), this loop
becomes the bottleneck — the trigger for a compute-shader physics pass.

---

### `cardano`

**Pass 1 — CPU trail rebuild cost** *(was the original bottleneck)*

**Bottleneck:** At high trail (500 frames) × 4 collections × 16 circles the sketch pushed ~288k vertices and ~710k indices per frame. Three compounding costs:

1. **Per-vertex HSL→linear conversion** — Nannou's `draw.mesh()` path called `into_lin_srgba()` on every stored `Hsla` vertex (center + N_SIDES=8 perimeter verts all shared the same color). At ~29k circles per frame: ~266k conversions.
2. **Redundant trig** — `sin`/`cos` for each polygon offset recalculated for every dot: 8 × 2 × ~29k = ~470k trig ops per frame.
3. **Triple-nested heap allocation** — `VecDeque<Vec<Vec<Vec2>>>` allocated one inner Vec per collection per frame. At 60 fps with 4 collections: 240 extra heap allocs/sec plus poor cache locality.

**What was done (now superseded by Pass 2):**
- `LinSrgba` vertex colors, HSL computed once per dot via `hsl_to_lin()`.
- `cos_table` / `sin_table` precomputed once per frame.
- Flattened trail to `VecDeque<Vec<Vec2>>` (one allocation per frame).
- `INDEX_OFFSETS` const array replaces the inner fan loop.
- Angular recording threshold: trail frame recorded only every `RECORD_STEP = 0.02` outer-orbit radians — sparse at low speed.
- Speed-adaptive trail cap + temporal decimation in `build_mesh()`.

---

**Pass 2 — GPU framebuffer accumulation** *(current implementation)*

**Problem with Pass 1:** Even after the CPU-side reductions, performance scaled with trail length × dot count. At trail = 500 and 64 dots: `build_mesh()` still processed up to 32 000 dots per frame and emitted ~288k vertices. The fundamental issue was that the trail was stored as a history of positions and rebuilt into geometry every frame.

**Architecture switch — persistent GPU texture:**

The entire CPU trail (`VecDeque`, `build_mesh()`, lerp cache, angular recording, temporal decimation) was removed. The trail now lives as pixels in a persistent `wgpu::Texture` (`Rgba8Unorm`, window-sized) stored on the GPU. Each frame, three wgpu render passes update it:

| Pass | Blend | What it does |
|------|-------|--------------|
| OVER fade | `src_factor=One, dst_factor=OneMinusSrcAlpha` | Multiplies all RGB by `(1 − fade_alpha)` — exponential dim |
| Subtract | `ReverseSubtract` (dst − src) | Subtracts `1/255` per channel — snaps near-zero to exactly 0 |
| Dots | `OVER` (premultiplied) | Draws current orbit positions fresh at full brightness |

`view()` calls `draw.texture(&accum_texture)` to display it; `render_offscreen()` updates it just before, in the same frame.

**Why the subtract pass is necessary:**

With 8-bit `Rgba8Unorm` and `OVER` blend, the minimum non-zero value (`1/255 ≈ 0.004 linear`) never decrements further — `round((1 − fade_alpha) × 1.0) = 1` for any `fade_alpha < 0.5`. On an sRGB display, `0.004 linear` appears as ~7% grey. The subtract pass (`dst − 1/255`, clamped at 0) guarantees the floor is reached in finite time, after which the pixel is exactly `0` = black.

**Performance result:** The per-frame CPU cost is now constant regardless of trail length or dot count — only the current frame's dot positions are touched (≤ 576 vertices for the maximum configuration). Trail length from 1 to 1000 frames has zero CPU cost difference.

**Key wgpu/Nannou gotchas for this pattern (don't guess):**

- `wgpu::Texture` in nannou scope is `nannou_wgpu::Texture` — a wrapper that impls `ToTextureView` and is accepted by `draw.texture()`. It derefs to the raw wgpu handle.
- `wgpu::TextureView` is nannou's wrapper; `&*view` gives `&wgpu::TextureViewHandle` for render pass color attachments.
- `Operations { store: bool }` in wgpu 0.17.2 — `store` is a plain `bool`, not `StoreOp`.
- `BlendComponent::OVER` = `{ src: One, dst: OneMinusSrcAlpha, op: Add }` — premultiplied alpha. The dot fragment shader must output `vec4(col.rgb * col.a, col.a)`.
- Fade shader outputs `(0, 0, 0, fade_alpha)` — premultiplied black. Combined with OVER blend: `result_rgb = (1 − fade_alpha) × dst_rgb`.
- Subtract shader outputs `(1/255, 1/255, 1/255, 0)`. Blend: `ReverseSubtract` with `(One, One)` for color, `(Zero, One, Add)` for alpha (preserves alpha unchanged).
- `bytemuck = { version = "1", features = ["derive"] }` required for `#[derive(Pod, Zeroable)]` on custom vertex structs.
- Interior mutability via `RefCell<Option<GpuAccum>>` is needed because `raw_render()` takes `&self`.
- The accumulation texture is recreated on window resize; `gpu.cleared = false` triggers a one-shot `LoadOp::Clear` on the next frame.

*Add a new section under "Per-Sketch" for each sketch that receives a
non-trivial optimization pass.*

---

## Browser (WebGL2)

Main-thread CPU time per frame in Chromium, 900×600, release build, on a 2.1 GHz Xeon
(the GPU was emulated, so frame rates say nothing): cardano 2.2 ms, droplets 1.6, fireworks 1.7,
kaleidoscope 2.0, mandala 2.2–3.3 (most rings on a dom7), rings 1.4. A 60 fps frame has 16.7 ms.

- A uniform struct must be a multiple of 16 bytes, or creating the pipeline panics. Pad it.
- No compute shaders or storage buffers.
- `std::time` and `std::fs` panic or fail: use `web_time` and `storage`.
- Pipelines are compiled once and kept when the window resizes; only textures are recreated.
