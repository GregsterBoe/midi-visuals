//! Lowers a heavy shader's resolution on GPUs that can't keep up with it.

/// Slower than this (about 40 fps) counts as not keeping up.
const SLOW_FRAME: f32 = 1.0 / 40.0;
/// Frame times are averaged over this long before deciding.
const WINDOW_SECS: f32 = 1.5;
const STEP: f32 = 0.75;
const MIN_SCALE: f32 = 0.4;
/// A step has to shorten frames by this much to be kept.
const WORTH_IT: f32 = 0.92;

/// A resolution scale that steps down while frames are slow. If a step
/// doesn't help, the GPU wasn't the limit (a 30 Hz display, a power-saving
/// browser, a busy CPU), so the step is undone and the scale stays put.
pub struct Quality {
    scale: f32,
    elapsed: f32,
    frames: u32,
    /// The scale and mean frame time before the last step.
    before: Option<(f32, f32)>,
    /// The first window is skipped: it holds shader compiling and loading.
    warm: bool,
    settled: bool,
}

impl Quality {
    pub fn new() -> Self {
        Self { scale: 1.0, elapsed: 0.0, frames: 0, before: None, warm: false, settled: false }
    }

    pub fn scale(&self) -> f32 { self.scale }

    pub fn step(&mut self, dt: f32) {
        if self.settled { return; }
        self.elapsed += dt;
        self.frames += 1;
        if self.elapsed < WINDOW_SECS { return; }
        let mean = self.elapsed / self.frames as f32;
        (self.elapsed, self.frames) = (0.0, 0);
        if !std::mem::replace(&mut self.warm, true) { return; }

        if let Some((scale, was)) = self.before.take() {
            // Very long frames arrive clamped, so they can't be compared.
            if was < 0.2 && mean > was * WORTH_IT {
                self.scale = scale;
                self.settled = true;
                return;
            }
        }
        if mean > SLOW_FRAME && self.scale > MIN_SCALE {
            self.before = Some((self.scale, mean));
            self.scale = (self.scale * STEP).max(MIN_SCALE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs 30 s with frame times given by the scale.
    fn run(frame: impl Fn(f32) -> f32) -> f32 {
        let mut q = Quality::new();
        let mut t = 0.0;
        while t < 30.0 {
            let dt = frame(q.scale());
            q.step(dt);
            t += dt;
        }
        q.scale()
    }

    #[test]
    fn full_resolution_when_fast() {
        assert_eq!(run(|_| 1.0 / 60.0), 1.0);
    }

    #[test]
    fn steps_down_until_fast_enough() {
        let s = run(|s| 0.040 * s * s);
        assert!(s < 1.0 && 0.040 * s * s <= SLOW_FRAME, "{s}");
    }

    #[test]
    fn stays_sharp_when_the_gpu_is_not_the_limit() {
        assert_eq!(run(|_| 1.0 / 30.0), 1.0);
    }

    #[test]
    fn never_below_the_minimum() {
        assert_eq!(run(|s| 0.5 * s * s), MIN_SCALE);
    }
}
