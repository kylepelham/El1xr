//! El1xr launcher: one window to set up and start GTA VI (Xbox Series build)
//! through VIctory, driving tools/lancer_victory.ps1 as the command line does.

mod ui;

use gpui::{App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};

fn main() {
    Application::new().run(|cx: &mut App| {
        // 1200 x 760, or less on a small display (it leaves room for the taskbar).
        let screen = cx.primary_display().map(|d| d.bounds().size);
        let (w, h) = screen.map_or((1200., 760.), |s| (f32::from(s.width) * 0.92, f32::from(s.height) * 0.9));
        let bounds = Bounds::centered(None, size(px(w.min(1200.)), px(h.min(760.))), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("El1xr".into()), appears_transparent: true, ..Default::default() }),
            window_min_size: Some(size(px(920.), px(580.))),
            app_id: Some("El1xr.Launcher".into()),
            ..Default::default()
        };
        let tab = start_tab();
        let made = cx.open_window(options, |_, cx| {
            cx.new(|cx| {
                let mut launcher = ui::Launcher::new(cx);
                launcher.start_at(tab);
                if std::env::args().any(|a| a == "--demo-starting") {
                    launcher.demo_start();
                }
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

/// `--tab home|setup|graphics|game|pc|source|advanced|help` opens on that view (screenshots in the docs).
fn start_tab() -> ui::Start {
    let args: Vec<String> = std::env::args().collect();
    let name = args.iter().position(|a| a == "--tab").and_then(|i| args.get(i + 1)).map(|s| s.to_ascii_lowercase());
    match name.as_deref() {
        Some("home") => ui::Start::Home,
        Some("setup") => ui::Start::FirstRun,
        Some("graphics") => ui::Start::Settings(ui::Section::Graphics),
        Some("game") => ui::Start::Settings(ui::Section::Game),
        Some("pc") => ui::Start::Settings(ui::Section::Pc),
        Some("source") => ui::Start::Settings(ui::Section::Source),
        Some("advanced") => ui::Start::Settings(ui::Section::Advanced),
        Some("help") => ui::Start::Settings(ui::Section::Help),
        _ => ui::Start::Default,
    }
}
