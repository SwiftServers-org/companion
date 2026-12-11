#![cfg_attr(windows, windows_subsystem = "windows")]
//! SwiftServers Companion: edit your server's files from the desktop, live with anyone who has
//! them open in the panel.

mod api;
mod companion;
mod config;
mod console;
#[cfg(feature = "demo")]
mod demo;
mod editor;
mod field;
mod highlight;
mod live;
mod mcp;
mod reload;
mod skript;
mod suggest;
mod ui;
mod update;

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, actions,
    point, prelude::*, px, size,
};

actions!(app, [Quit, Hide, HideOthers, ShowAll]);

fn main() {
    // Quiet unless RUST_LOG is set, e.g. `RUST_LOG=info` when something doesn't work.
    env_logger::init();
    // rustls deprecated its ring provider in favour of aws-lc-rs, which is much harder to
    // cross-compile for Windows. ring is still fine for a TLS client.
    #[cfg(windows)]
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    // `--check-connection` makes one request to the panel and writes the result to a file, since
    // there's no console to print to on Windows. Handy when someone can't sign in.
    if std::env::args().any(|arg| arg == "--check-connection") {
        let outcome = match api::start_sign_in(config::DEFAULT_PANEL) {
            Ok(_) => "ok: the panel answered\n".to_owned(),
            Err(error) => format!("failed: {error}\n"),
        };
        let _ = std::fs::write("companion-check.txt", outcome);
        return;
    }
    // `--mcp` runs the app as an MCP server over stdio, with no window, so an AI app can use the
    // panel's files and console. It uses the API key the app saved, so the app has to be signed
    // in first.
    if std::env::args().any(|arg| arg == "--mcp") {
        mcp::run();
    }
    gpui_platform::application()
        .with_assets(ui::Assets)
        .run(|cx: &mut App| {
            // Geist and Geist Mono (OFL), the same fonts the panel uses.
            let fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
                include_bytes!("../assets/fonts/Geist-Regular.ttf")
                    .as_slice()
                    .into(),
                include_bytes!("../assets/fonts/Geist-Medium.ttf")
                    .as_slice()
                    .into(),
                include_bytes!("../assets/fonts/Geist-SemiBold.ttf")
                    .as_slice()
                    .into(),
                include_bytes!("../assets/fonts/GeistMono-Regular.ttf")
                    .as_slice()
                    .into(),
                include_bytes!("../assets/fonts/GeistMono-Bold.ttf")
                    .as_slice()
                    .into(),
                include_bytes!("../assets/fonts/GeistMono-Italic.ttf")
                    .as_slice()
                    .into(),
            ];
            let _ = cx.text_system().add_fonts(fonts);
            cx.bind_keys(editor::key_bindings());
            // `editor::bind` turns Cmd into Ctrl off the Mac.
            cx.bind_keys(
                [
                    editor::bind("cmd-s", companion::Save, None),
                    editor::bind("cmd-shift-s", companion::ReloadScript, None),
                    editor::bind("cmd-w", companion::CloseFile, None),
                    editor::bind("cmd-n", companion::NewFile, None),
                    editor::bind("cmd-alt-n", companion::NewFolder, None),
                    editor::bind("cmd-shift-c", companion::ShowConsole, None),
                    // VS Code's terminal toggle is Ctrl+` everywhere.
                    Some(KeyBinding::new("ctrl-`", companion::ToggleConsole, None)),
                ]
                .into_iter()
                .flatten(),
            );
            #[cfg(target_os = "macos")]
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-h", Hide, None),
                KeyBinding::new("cmd-alt-h", HideOthers, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_action(|_: &Hide, cx| cx.hide());
            cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
            cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
            // macOS menu bar. GPUI shows the shortcuts next to each item.
            let menu = |name: &str, items: Vec<MenuItem>| Menu {
                name: name.to_owned().into(),
                items,
                disabled: false,
            };
            cx.set_menus(vec![
                menu(
                    "SwiftServers Companion",
                    vec![
                        MenuItem::action("Hide SwiftServers Companion", Hide),
                        MenuItem::action("Hide Others", HideOthers),
                        MenuItem::action("Show All", ShowAll),
                        MenuItem::separator(),
                        MenuItem::action("Check for Updates…", companion::CheckForUpdates),
                        MenuItem::separator(),
                        MenuItem::action("Sign Out", companion::SignOut),
                        MenuItem::separator(),
                        MenuItem::action("Quit SwiftServers Companion", Quit),
                    ],
                ),
                menu(
                    "File",
                    vec![
                        MenuItem::action("New File", companion::NewFile),
                        MenuItem::action("New Folder", companion::NewFolder),
                        MenuItem::separator(),
                        MenuItem::action("Save", companion::Save),
                        MenuItem::action("Reload Script", companion::ReloadScript),
                        MenuItem::action("Close File", companion::CloseFile),
                    ],
                ),
                menu(
                    "Edit",
                    vec![
                        MenuItem::action("Undo", editor::Undo),
                        MenuItem::action("Redo", editor::Redo),
                        MenuItem::separator(),
                        MenuItem::action("Cut", editor::Cut),
                        MenuItem::action("Copy", editor::Copy),
                        MenuItem::action("Paste", editor::Paste),
                        MenuItem::action("Select All", editor::SelectAll),
                        MenuItem::separator(),
                        MenuItem::action("Find", editor::Find),
                        MenuItem::action("Find Next", editor::FindNext),
                        MenuItem::action("Find Previous", editor::FindPrevious),
                        MenuItem::separator(),
                        MenuItem::action("Toggle Comment", editor::ToggleComment),
                        MenuItem::action("Move Line Up", editor::MoveLineUp),
                        MenuItem::action("Move Line Down", editor::MoveLineDown),
                        MenuItem::action("Delete Line", editor::DeleteLine),
                    ],
                ),
                menu(
                    "View",
                    vec![
                        MenuItem::action("Server Console", companion::ShowConsole),
                        MenuItem::action("Console Under the Editor", companion::ToggleConsole),
                        MenuItem::separator(),
                        MenuItem::action("Show Suggestions", editor::TriggerSuggest),
                        MenuItem::action("Ask AI for a Suggestion", editor::TriggerAi),
                    ],
                ),
            ]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // The app draws its own title bar on macOS (under the traffic lights) and on
                    // Windows, where GPUI never gives a window the system caption. Linux keeps the
                    // window manager's.
                    titlebar: Some(TitlebarOptions {
                        title: Some("SwiftServers Companion".into()),
                        appears_transparent: !cfg!(target_os = "linux"),
                        traffic_light_position: Some(point(px(18.), px(19.))),
                    }),
                    window_min_size: Some(size(px(760.), px(480.))),
                    // Matches StartupWMClass in the Linux .desktop file, so docks group the window
                    // under the app's icon.
                    app_id: Some("swift-companion".into()),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| companion::Companion::new(window, cx)),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
