//! The browser version's entry point. The page around it (`web/`) owns the
//! MIDI devices, the panel's frame and the buttons.

use std::future::Future;

use nannou::prelude::*;
use nannou::winit::dpi::LogicalSize;
use wasm_bindgen::prelude::*;

use crate::{init, update, window, Model};

#[wasm_bindgen(module = "/web/host.js")]
extern "C" {
    /// The GPU's texture size limit, or 0 without WebGL2.
    fn max_texture_size() -> u32;
    /// Width and height for the canvas in CSS pixels.
    fn viewport() -> Vec<f32>;
    /// The sketch named in the page's address (`?sketch=mandala`), or "".
    fn sketch_from_address() -> String;
    pub fn toggle_panel();
    fn app_ready();
}

pub fn run() {
    console_error_panic_hook::set_once();
    // The page explains what's missing.
    if max_texture_size() == 0 {
        return;
    }
    wasm_bindgen_futures::spawn_local(async {
        nannou::app::Builder::new_async(model)
            .backends(wgpu::Backends::GL)
            .update(update)
            .run_async()
            .await;
    });
}

fn model<'a>(app: &'a App) -> Box<dyn Future<Output = Model> + 'a> {
    Box::new(async move {
        // WebGL2 offers less than nannou asks for by default.
        let limits = wgpu::Limits {
            max_texture_dimension_2d: max_texture_size(),
            ..wgpu::Limits::downlevel_webgl2_defaults()
        };
        let desc = wgpu::DeviceDescriptor { label: None, features: wgpu::Features::empty(), limits };
        window(app).device_descriptor(desc).build_async().await.expect("couldn't create the canvas");
        let args = Some(sketch_from_address()).filter(|s| !s.is_empty());
        let model = init(args.into_iter().collect());
        app_ready();
        model
    })
}

/// Keeps the canvas as large as the page gives it; winit doesn't.
pub fn fit_canvas(app: &App) {
    let [w, h] = viewport()[..] else { return };
    let win = app.main_window();
    let max = max_texture_size() as f32 / win.scale_factor();
    let (w, h) = (w.min(max).max(1.0), h.min(max).max(1.0));
    let rect = win.rect();
    if (rect.w() - w).abs() >= 1.0 || (rect.h() - h).abs() >= 1.0 {
        win.winit_window().set_inner_size(LogicalSize::new(w, h));
    }
}
