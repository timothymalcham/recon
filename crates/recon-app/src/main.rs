//! Recon: a map of a codebase, drawn from a local index.
//!
//! `recon-app [folder] [--db <index file>]`. With no folder it opens the one
//! that was open last, and failing that asks for one.

mod about;
mod canvas;
mod cards;
mod changed;
mod chat;
mod drawer;
mod engine;
mod entered;
mod flow;
mod geom;
mod guide;
mod lanes;
mod pen;
mod prose;
mod saved;
mod scene;
mod script;
mod notes;
mod order;
mod session;
mod settings;
mod surface;
mod syntax;
mod theme;
mod timeline;
mod tree;
mod view;
mod way;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui::{App, AppContext as _, Bounds, Context, KeyBinding, Menu, MenuItem, TaskExt as _, Window, WindowBounds, WindowOptions, actions, px, size};

use crate::canvas::MapView;

actions!(recon, [Quit, Hide, OpenFolder, CloseWindow, Minimize, ShowSettings]);

/// Runs something on the window's view, if the window is there. It runs
/// once whatever is under way has finished: a shortcut arrives while the
/// window is handling the key, and the window cannot be reached from inside that.
fn with_view(cx: &mut App, run: impl FnOnce(&mut MapView, &mut Window, &mut Context<MapView>) + 'static) {
    cx.defer(move |cx| {
        if let Some(window) = cx.windows().into_iter().find_map(|w| w.downcast::<MapView>()) {
            let _ = window.update(cx, run);
        }
    });
}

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
            // The Finder passes a process serial number to an app it starts.
            _ if arg.starts_with("-psn_") => {}
            _ => folder = Some(PathBuf::from(arg)),
        }
    }
    let script = script::Script::from_env();
    // A folder dropped on the app, or picked from its recent items, arrives
    // from the system, possibly before there is a window to show it in.
    let asked: Arc<Mutex<Vec<PathBuf>>> = Arc::default();

    let app = gpui_platform::application();
    app.on_open_urls({
        let asked = asked.clone();
        move |urls| {
            if let Ok(mut list) = asked.lock() {
                list.extend(urls.iter().filter_map(|url| settings::folder_of_url(url)));
            }
        }
    });
    app.run(move |cx: &mut App| {
        if let Err(e) = pen::load_fonts(cx) {
            eprintln!("the app's own fonts could not be loaded: {e:#}");
        }
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("cmd-o", OpenFolder, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("cmd-,", ShowSettings, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &OpenFolder, cx| with_view(cx, |view, window, cx| view.choose_folder(window, cx)));
        cx.on_action(|_: &CloseWindow, cx| with_view(cx, |_, window, _| window.remove_window()));
        cx.on_action(|_: &Minimize, cx| with_view(cx, |_, window, _| window.minimize_window()));
        cx.on_action(|_: &ShowSettings, cx| {
            with_view(cx, |view, _, cx| {
                view.toggle_settings();
                cx.notify();
            })
        });
        cx.set_menus([
            Menu::new("Recon").items([
                MenuItem::action("Settings\u{2026}", ShowSettings),
                MenuItem::separator(),
                MenuItem::action("Hide Recon", Hide),
                MenuItem::separator(),
                MenuItem::action("Quit Recon", Quit),
            ]),
            Menu::new("File").items([MenuItem::action("Open Folder\u{2026}", OpenFolder), MenuItem::separator(), MenuItem::action("Close Window", CloseWindow)]),
            Menu::new("Window").items([MenuItem::action("Minimize", Minimize)]),
        ]);

        let scripted = script.is_some();
        // A script can ask for a window of its own size: RECON_WINDOW=960x640.
        let own_size = std::env::var("RECON_WINDOW").ok().filter(|_| scripted).and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
        });
        let (w, h) = own_size.unwrap_or((1440.0, 900.0));
        let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
        // With nothing named, the folder that was open last comes back. A
        // script starts from what it was given and nothing else.
        let folder = folder.or_else(|| if scripted { None } else { settings::last_folder() });
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(880.0), px(560.0))),
                // GPUI draws an inactive window at 30 fps by default. Measurements
                // must not depend on which app has focus, so a script turns that off.
                inactive_frame_interval: if scripted { None } else { WindowOptions::default().inactive_frame_interval },
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut view = MapView::new(script, window, cx);
                    // The colours follow the system's light or dark appearance, now and when it changes.
                    let light = |window: &Window| matches!(window.appearance(), gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight);
                    view.system_look(light(window));
                    cx.observe_window_appearance(window, move |view: &mut MapView, window, cx| {
                        view.system_look(light(window));
                        cx.notify();
                    })
                    .detach();
                    view.asked_to_open = asked;
                    let waiting = view.asked_to_open.lock().map(|list| !list.is_empty()).unwrap_or(false);
                    match &folder {
                        // What the system asked for is opened at the first poll.
                        _ if waiting => {}
                        Some(folder) => view.open_repo(folder, db.clone(), window, cx),
                        None => view.choose_folder(window, cx),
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
