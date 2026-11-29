//! ukai desktop app. The `ukai` binary only calls [`run`]; the library is
//! what benches reach the components through.

mod agent_pane;
mod alert;
mod app;
mod browser_pane;
mod child_view;
mod clipboard;
mod crash;
mod diff_pane;
mod diff_view;
mod flows;
mod follow;
mod gateways;
mod icons;
mod knowledge;
mod layout;
mod markdown;
mod metrics_pane;
mod palette;
mod persist;
mod ports;
mod projects;
mod remote_reports;
mod report_pane;
mod schedules;
mod secretary;
mod shortcuts;
mod sidebar;
mod terminal_pane;
mod text_field;
mod voice;

/// What `benches/` measure; not an API.
#[doc(hidden)]
pub mod bench {
    pub use crate::layout::{KEPT_TABS, PlacedPanes, use_kept_panes};
    pub use crate::markdown::Markdown;

    /// A transcript's entries as an agent pane draws them, under
    /// [`use_app`].
    pub use crate::agent_pane::Entries;

    /// Provides the app's state, empty, which [`Entries`] reads.
    pub fn use_app() {
        dioxus::prelude::use_context_provider(|| {
            crate::projects::AppSignals::new(
                ukai_core::state::AppState::default(),
                std::collections::HashMap::new(),
            )
        });
    }
}

use std::path::{Path, PathBuf};

use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use tracing_subscriber::EnvFilter;

use crate::projects::Paths;

/// Everything `main` resolves before the UI starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Startup {
    pub paths: Paths,
    pub state: ukai_core::state::AppState,
    /// Project to open (and select) on top of the saved ones.
    pub open: Option<PathBuf>,
}

/// Start the app: read the saved state and open the window.
pub fn run() {
    // Before any thread starts, or the local offset cannot be read.
    schedules::read_local_offset();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let env = |name: &str| std::env::var(name).ok();
    let state_dir = ukai_config::state_dir(env);
    crash::install(state_dir.clone());
    let paths = Paths {
        user_config: ukai_config::config_dir(env).map(|d| d.join(ukai_config::USER_FILE_NAME)),
        state_file: state_dir.map(|d| d.join("state.json")),
    };
    let state = persist::load(paths.state_file.as_deref());

    // `ukai PROJECT_DIR` opens that directory; with no argument, the nearest
    // ancestor of the working directory with a ukai.toml (if any).
    let open = std::env::args_os().nth(1).map(PathBuf::from).or_else(|| {
        let cwd = std::env::current_dir().ok()?;
        cwd.ancestors()
            .find(|dir| dir.join(ukai_config::FILE_NAME).is_file())
            .map(Path::to_owned)
    });

    let window = WindowBuilder::new()
        .with_title("ukai")
        .with_inner_size(LogicalSize::new(1280.0, 800.0));
    dioxus::LaunchBuilder::desktop()
        .with_cfg(Config::new().with_window(window).with_menu(menu()))
        .with_context(Startup { paths, state, open })
        .launch(app::App);
}

/// macOS routes cut, copy, paste, undo, and select all to the web view through
/// the Edit menu, so without one the clipboard keys do nothing. The menu
/// leaves out Close Window: cmd+w closes a pane. Elsewhere the web view
/// handles those keys itself and the window has no menu bar.
#[cfg(target_os = "macos")]
fn menu() -> Option<dioxus::desktop::muda::Menu> {
    use dioxus::desktop::muda::{Menu, PredefinedMenuItem, Submenu};

    let build = || -> Result<Menu, dioxus::desktop::muda::Error> {
        let app = Submenu::with_items(
            "ukai",
            true,
            &[
                &PredefinedMenuItem::about(None, None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::hide(None),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::quit(None),
            ],
        )?;
        let edit = Submenu::with_items(
            "Edit",
            true,
            &[
                &PredefinedMenuItem::undo(None),
                &PredefinedMenuItem::redo(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::cut(None),
                &PredefinedMenuItem::copy(None),
                &PredefinedMenuItem::paste(None),
                &PredefinedMenuItem::select_all(None),
            ],
        )?;
        let window = Submenu::with_items(
            "Window",
            true,
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::fullscreen(None),
            ],
        )?;
        Menu::with_items(&[&app, &edit, &window])
    };
    build()
        .inspect_err(|error| tracing::warn!("no menu, so no clipboard keys: {error}"))
        .ok()
}

#[cfg(not(target_os = "macos"))]
fn menu() -> Option<dioxus::desktop::muda::Menu> {
    None
}
