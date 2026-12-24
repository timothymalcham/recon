//! Throwaway spike: can a custom GPUI canvas show about 200 text-bearing nodes with
//! smooth pan, animated zoom, expand-in-place and a camera tour, with clean text?
//!
//! `cargo run --release -p recon-canvas-spike`
//!
//! `SPIKE_AUTOPILOT=1` runs a scripted zoom sweep, tour, expand and pan for each text
//! strategy and prints frame statistics; `SPIKE_AUTOPILOT=quit` exits afterwards and
//! `SPIKE_LOG=<path>` also appends the statistics to a file.

mod canvas;
mod outline;
mod scene;

use gpui::{App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size};

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // GPUI draws an inactive window at 30 fps by default. Measurements must
                // not depend on which app has focus, so the autopilot turns that off.
                inactive_frame_interval: if std::env::var("SPIKE_AUTOPILOT").is_ok() {
                    None
                } else {
                    WindowOptions::default().inactive_frame_interval
                },
                ..Default::default()
            },
            |window, cx| cx.new(|cx| canvas::Spike::new(window, cx)),
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
