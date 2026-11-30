//! El1xr launcher: one window to set up and start GTA VI (Xbox Series build)
//! through VIctory, driving tools/lancer_victory.ps1 as the command line does.

mod ui;

use gpui::{App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};

fn main() {
    install_panic_hook();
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
                    launcher.demo_start(false);
                } else if std::env::args().any(|a| a == "--demo-prepare") {
                    launcher.demo_start(true);
                }
                launcher
            })
        });
        if let Err(e) = made {
            fail(&format!("El1xr could not open its window: {e:#}\n\nUpdate your graphics driver, then try again."));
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

/// A line in `%APPDATA%\El1xr\logs\launcher.log` and an error box: the app has no console.
fn fail(text: &str) {
    let dir = el1xr_launcher::config::app_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = format!("{stamp} El1xr {}: {}\r\n", el1xr_launcher::install::version(), text.replace('\n', " "));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("launcher.log")) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
    el1xr_launcher::probe::error_box(text);
}

/// A panic (the release build aborts on one) is written down and shown before the app ends.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        fail(&format!("El1xr stopped on an error{place}: {what}\n\nThe log is in %APPDATA%\\El1xr\\logs\\launcher.log."));
    }));
}
