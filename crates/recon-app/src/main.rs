//! Recon: a map of a codebase, drawn from a local index.
//!
//! `recon-app [folder] [--db <index file>]`. With no folder it asks for one.

mod canvas;
mod chat;
mod drawer;
mod engine;
mod flow;
mod geom;
mod guide;
mod layout;
mod pen;
mod saved;
mod scene;
mod script;
mod theme;

use std::path::PathBuf;

use gpui::{App, AppContext as _, Bounds, PathPromptOptions, TaskExt as _, WindowBounds, WindowOptions, px, size};

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut folder, mut db): (Option<PathBuf>, Option<PathBuf>) = (None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = args.next().map(PathBuf::from),
            "-h" | "--help" => {
                println!("recon-app [folder] [--db <index file>]");
                return;
            }
            _ => folder = Some(PathBuf::from(arg)),
        }
    }
    let script = script::Script::from_env();

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
        let scripted = script.is_some();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // GPUI draws an inactive window at 30 fps by default. Measurements
                // must not depend on which app has focus, so a script turns that off.
                inactive_frame_interval: if scripted { None } else { WindowOptions::default().inactive_frame_interval },
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut view = canvas::MapView::new(script, window, cx);
                    match &folder {
                        Some(folder) => view.open_repo(folder, db.clone(), window, cx),
                        None => {
                            let picked = cx.prompt_for_paths(PathPromptOptions {
                                files: false,
                                directories: true,
                                multiple: false,
                                prompt: Some("Map this folder".into()),
                            });
                            cx.spawn_in(window, async move |this, cx| {
                                if let Ok(Ok(Some(paths))) = picked.await
                                    && let Some(path) = paths.first()
                                {
                                    let _ = this.update_in(cx, |view, window, cx| view.open_repo(path, None, window, cx));
                                }
                            })
                            .detach();
                        }
                    }
                    view
                })
            },
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
