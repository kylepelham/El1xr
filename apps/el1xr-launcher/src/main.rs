//! El1xr launcher: one window to set up and start GTA VI (Xbox Series build)
//! through VIctory, driving tools/lancer_victory.ps1 as the command line does.

mod ui;

use gpui::{App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};

fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1040.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("El1xr".into()), ..Default::default() }),
            window_min_size: Some(size(px(860.), px(560.))),
            app_id: Some("El1xr.Launcher".into()),
            ..Default::default()
        };
        let tab = start_tab();
        let made = cx.open_window(options, |_, cx| {
            cx.new(|cx| {
                let mut launcher = ui::Launcher::new(cx);
                launcher.tab = tab;
                launcher
            })
        });
        if made.is_err() {
            cx.quit();
            return;
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

/// `--tab graphics|advanced|setup|help` opens on that page (for screenshots in the docs).
fn start_tab() -> ui::Tab {
    let args: Vec<String> = std::env::args().collect();
    let name = args.iter().position(|a| a == "--tab").and_then(|i| args.get(i + 1)).map(|s| s.to_ascii_lowercase());
    match name.as_deref() {
        Some("graphics") => ui::Tab::Graphics,
        Some("advanced") => ui::Tab::Advanced,
        Some("setup") => ui::Tab::Setup,
        Some("help") => ui::Tab::Help,
        _ => ui::Tab::Play,
    }
}
