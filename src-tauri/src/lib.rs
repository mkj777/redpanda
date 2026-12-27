pub mod accounts;
mod commands;
pub mod core;
mod default_mail;
pub mod error;
pub mod mcp;
pub mod mime;
pub mod model;
mod pdf;
mod remote_images;
pub mod send;
pub mod service;
pub mod store;
pub mod sync;
mod titlebar;
pub(crate) mod tray;
pub mod undo;
pub mod unsubscribe;
mod update;

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_window_state::StateFlags;

use crate::accounts::oauth::OAuthConfig;
use crate::accounts::secrets::Secrets;
use crate::core::{Core, EventSink};
use crate::service::App;
use crate::store::Db;

struct TauriEvents(AppHandle);

impl EventSink for TauriEvents {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        if let Err(e) = self.0.emit(event, payload) {
            tracing::warn!("could not emit {event}: {e}");
        }
        match event {
            "mail:changed" => tray::schedule_tooltip(&self.0),
            "mcp:changed" => tray::set_mcp_checked(&self.0),
            _ => {}
        }
    }
}

/// The window is undecorated on purpose, a saved state from before must not bring the frame
/// back. Visibility is left to the start, so an autostart stays in the notification area.
pub(crate) fn window_state_flags() -> StateFlags {
    StateFlags::all() - StateFlags::DECORATIONS - StateFlags::VISIBLE
}

/// A local address of the app itself (`tauri.localhost`, the dev server), as opposed to a link.
fn is_app_url(url: &tauri::Url) -> bool {
    matches!(url.host_str(), Some(h) if h == "localhost" || h.ends_with(".localhost"))
}

/// WebKit runs no event listener inside the mail's frame, which may run no scripts, so a click
/// on a link there never reaches the page's handler as it does in WebView2: the frame starts
/// loading the address instead. Such loads go to the browser, or to the composer for `mailto:`,
/// and are stopped.
fn external_links<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("external-links")
        .on_navigation(|webview, url| match url.scheme() {
            "http" | "https" if !is_app_url(url) => {
                use tauri_plugin_opener::OpenerExt;
                if let Err(e) = webview.app_handle().opener().open_url(url.as_str(), None::<&str>) {
                    tracing::warn!("could not open a link: {e}");
                }
                false
            }
            "mailto" => {
                if let Some(m) = default_mail::from_args([url.as_str()]) {
                    let _ = webview.app_handle().emit("ui:mailto", m);
                }
                false
            }
            _ => true,
        })
        .build()
}

pub(crate) struct PendingMailto(pub std::sync::Mutex<Option<default_mail::Mailto>>);

/// Names a second redpanda for tests and measurements, see [`profile`].
const PROFILE_ENV: &str = "REDPANDA_PROFILE";

/// A redpanda started with `REDPANDA_PROFILE=name` runs beside the installed one and shares
/// nothing with it: its identifier gets the name as an extra part, which moves the database,
/// logs, window state, webview data and the single instance lock. Its encryption key lies in a
/// file next to its database instead of the keyring, and it never registers with Windows.
pub(crate) fn profile() -> Option<&'static str> {
    static PROFILE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PROFILE
        .get_or_init(|| profile_name(&std::env::var(PROFILE_ENV).ok()?))
        .as_deref()
}

/// The name ends up in a folder name, so only plain ones count. Any other still means a test, and
/// falling back to the installed redpanda's data would be the worst answer.
fn profile_name(value: &str) -> Option<String> {
    let name: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    match (value.is_empty(), name.is_empty()) {
        (true, _) => None,
        (_, true) => Some("test".into()),
        _ => Some(name),
    }
}

/// Passed by the Windows autostart entry.
const AUTOSTART_ARG: &str = "--autostart";
/// Passed by the bridge for Claude Desktop when it starts redpanda.
pub(crate) const BACKGROUND_ARG: &str = "--background";

/// A start with Windows or for Claude Desktop stays in the notification area.
fn starts_hidden(args: &[String]) -> bool {
    args.iter().any(|a| a == AUTOSTART_ARG || a == BACKGROUND_ARG)
}

/// The encryption key of a [`profile`].
pub const PROFILE_KEY_FILE: &str = "profile.key";

pub(crate) const DB_FILES: [&str; 3] = ["redpanda.db", "redpanda.db-wal", "redpanda.db-shm"];

/// Versions before 0.1.0 kept the database in `%LOCALAPPDATA%\redpanda`, which is also where the
/// installer puts the program. Moves it once into the app's own data folder.
fn move_legacy_db(old: &Path, new: &Path) -> std::io::Result<()> {
    if new.join(DB_FILES[0]).exists() || !old.join(DB_FILES[0]).exists() {
        return Ok(());
    }
    std::fs::create_dir_all(new)?;
    for name in DB_FILES {
        let from = old.join(name);
        if from.exists() {
            std::fs::rename(&from, new.join(name))?;
        }
    }
    tracing::info!("moved the database to the app data folder");
    Ok(())
}

/// Keeps the Windows autostart entry in line with the setting. Debug builds never register
/// themselves.
pub(crate) fn apply_autostart(app: &AppHandle, on: bool) {
    if cfg!(debug_assertions) || profile().is_some() {
        return;
    }
    let launcher = app.autolaunch();
    let result = match (on, launcher.is_enabled().unwrap_or(false)) {
        // Enabling again also updates the path after a reinstall.
        (true, _) => launcher.enable(),
        (false, true) => launcher.disable(),
        (false, false) => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!("could not update the autostart entry: {e}");
    }
}

/// Days of log files kept, one file per day.
const LOG_DAYS: usize = 7;

/// Logs to stdout (development) and to a daily file in `logs` next to the database, in local
/// time. The lines carry account ids, folder names and errors, never mail content or secrets.
fn log_file(dir: &Path) -> Option<tracing_appender::rolling::RollingFileAppender> {
    use tracing_appender::rolling::{Builder, Rotation};
    Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix("redpanda")
        .filename_suffix("log")
        .max_log_files(LOG_DAYS)
        .build(dir)
        .ok()
}

fn init_logging(identifier: &str) {
    use tracing_subscriber::fmt::time::ChronoLocal;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = tracing_subscriber::EnvFilter::try_from_env("REDPANDA_LOG")
        .unwrap_or_else(|_| "redpanda_lib=info".into());
    // The same folder Tauri resolves as the app's local data folder.
    let file = dirs::data_local_dir().and_then(|d| log_file(&d.join(identifier).join("logs")));
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_timer(ChronoLocal::rfc_3339()))
        .with(file.map(|w| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_timer(ChronoLocal::rfc_3339())
                .with_writer(w)
        }))
        .init();

    // Release builds abort on a panic; this keeps its message in the log file.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}");
        default_hook(info);
    }));
}

pub fn run() {
    let mut context = tauri::generate_context!();
    if let Some(name) = profile() {
        let identifier = &mut context.config_mut().identifier;
        *identifier = format!("{identifier}.{name}");
    }
    // Claude Desktop starts redpanda this way to reach the running app, see mcp::bridge.
    if std::env::args().any(|a| a == mcp::bridge::ARG) {
        std::process::exit(mcp::bridge::run(&context.config().identifier));
    }
    init_logging(&context.config().identifier);

    tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol(remote_images::SCHEME, |_ctx, request, responder| {
            tauri::async_runtime::spawn(async move {
                responder.respond(remote_images::serve(request).await);
            });
        })
        // First, so a second start only brings the running window back and never opens the
        // database a second time.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if !starts_hidden(&args) {
                tray::show_main(app);
            }
            if let Some(m) = default_mail::from_args(&args) {
                let _ = app.emit("ui:mailto", m);
            }
        }))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_state_flags())
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(external_links())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_ARG]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let dir = app.path().app_local_data_dir()?;
            let legacy = dirs::data_local_dir().filter(|_| profile().is_none());
            if let Some(old) = legacy.map(|d| d.join("redpanda")) {
                move_legacy_db(&old, &dir)?;
            }
            let db = Db::open(&dir.join(DB_FILES[0]))?;
            let secrets = match profile() {
                None => Secrets::load_or_create()?,
                Some(_) => Secrets::load_or_create_file(&dir.join(PROFILE_KEY_FILE))?,
            };
            let events = Arc::new(TauriEvents(app.handle().clone()));
            let core = Arc::new(Core::new(db, secrets, OAuthConfig::load(), events));
            let state = Arc::new(App::new(core));
            // Workers use tokio::spawn, so start them inside Tauri's runtime.
            tauri::async_runtime::block_on(async { state.sync.start_all() })?;
            let refresh = state.clone();
            std::thread::spawn(move || {
                if let Err(e) = refresh.refresh_stored_html() {
                    tracing::warn!("could not refresh stored mail HTML: {e}");
                }
                if let Err(e) = refresh.refresh_previews() {
                    tracing::warn!("could not refresh previews: {e}");
                }
            });
            let mcp = mcp::Mcp::new(state.clone());
            app.manage(state);
            app.manage(mcp.clone());
            // Only listens when the user switched it on in the settings.
            tauri::async_runtime::spawn(async move { mcp.start().await });
            if let Some(window) = app.get_webview_window("main") {
                titlebar::install(app.handle(), &window);
            }
            tray::install(app.handle())?;
            let settings = app.state::<Arc<App>>().app_settings()?;
            apply_autostart(app.handle(), settings.autostart);
            // The installer starts the new version with the arguments of the old one, so a
            // redpanda started with Windows would come back hidden after an update.
            let after_update = app
                .state::<Arc<App>>()
                .started_after_update(&app.package_info().version.to_string())
                .unwrap_or(false);
            // Hidden in the config, so a start with Windows never flashes the window.
            if after_update || !starts_hidden(&std::env::args().collect::<Vec<_>>()) {
                tray::show_main(app.handle());
            } else if let Some(window) = app.get_webview_window("main") {
                tray::save_memory(&window, true);
            }
            // A mailto: link that started redpanda, picked up by the window once it is ready.
            app.manage(PendingMailto(std::sync::Mutex::new(default_mail::from_args(
                std::env::args(),
            ))));
            if default_mail::supported() {
                if let Err(e) = default_mail::register() {
                    tracing::warn!("could not register as a mail app: {e}");
                }
            }
            app.manage(update::Updates::default());
            update::spawn_checks(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => titlebar::place(),
            WindowEvent::CloseRequested { api, .. } => {
                let app = window.app_handle();
                let to_tray = app
                    .try_state::<Arc<App>>()
                    .and_then(|s| s.app_settings().ok())
                    .is_none_or(|s| s.close_to_tray);
                if to_tray {
                    api.prevent_close();
                    tray::hide_main(app);
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_accounts,
            commands::discover,
            commands::oauth_status,
            commands::add_account,
            commands::reauth_account,
            commands::cancel_oauth,
            commands::update_account,
            commands::remove_account,
            commands::list_folders,
            commands::list_messages,
            commands::open_folder,
            commands::sync_now,
            commands::load_older,
            commands::search_server,
            commands::get_message,
            commands::get_thread,
            commands::set_flags,
            commands::system_theme,
            commands::move_messages,
            commands::delete_messages,
            commands::archive_messages,
            commands::mark_junk,
            commands::undo,
            commands::create_archive_folder,
            commands::allow_remote_content,
            commands::list_subscriptions,
            commands::unsubscribe,
            commands::open_attachment,
            commands::download_attachment,
            commands::list_downloads,
            commands::remove_download,
            commands::clear_downloads,
            commands::open_download,
            commands::reveal_download,
            commands::drag_attachment,
            commands::drag_download,
            commands::export_pdf,
            commands::send_message,
            commands::save_draft,
            commands::list_drafts,
            commands::get_draft,
            commands::delete_draft,
            commands::suggest_contacts,
            commands::set_maximize_rect,
            commands::get_app_settings,
            commands::set_close_to_tray,
            commands::set_autostart,
            commands::default_mail_status,
            commands::set_default_mail_ask,
            commands::open_default_apps,
            commands::take_mailto,
            commands::update_status,
            commands::check_for_update,
            commands::install_update,
            commands::set_tray_texts,
            commands::mcp_status,
            commands::set_mcp_enabled,
            commands::set_mcp_port,
            commands::mcp_reveal_key,
            commands::mcp_rotate_key,
            commands::mcp_connect_claude,
            commands::mcp_connect_claude_desktop,
            commands::mcp_command_line,
        ])
        .build(context)
        .expect("error while building redpanda")
        .run(|_app, _event| {
            // A click on the Dock icon brings the window back from the menu bar.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                tray::show_main(_app);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_file_is_created_per_day() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("redpanda-logs-{}", uuid::Uuid::new_v4()));
        let mut file = log_file(&dir).expect("appender");
        writeln!(file, "hello").unwrap();
        file.flush().unwrap();
        let today = chrono::Utc::now().format("%Y-%m-%d");
        let written = std::fs::read_to_string(dir.join(format!("redpanda.{today}.log"))).unwrap();
        assert_eq!(
            written,
            "hello
"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn profile_names_are_plain() {
        assert_eq!(profile_name(""), None);
        assert_eq!(profile_name("bench").as_deref(), Some("bench"));
        assert_eq!(profile_name(r"..\..\x").as_deref(), Some("x"));
        assert_eq!(profile_name("..").as_deref(), Some("test"));
    }

    #[test]
    fn legacy_database_moves_once() {
        let root = std::env::temp_dir().join(format!("redpanda-move-{}", uuid::Uuid::new_v4()));
        let (old, new) = (root.join("redpanda"), root.join("io.github.mkj777.redpanda"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("redpanda.db"), "db").unwrap();
        std::fs::write(old.join("redpanda.db-wal"), "wal").unwrap();
        std::fs::write(old.join("redpanda.exe"), "program").unwrap();

        move_legacy_db(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("redpanda.db")).unwrap(), "db");
        assert_eq!(
            std::fs::read_to_string(new.join("redpanda.db-wal")).unwrap(),
            "wal"
        );
        assert!(!old.join("redpanda.db").exists());
        assert!(old.join("redpanda.exe").exists(), "only database files move");

        // A database that is already in place is never replaced.
        std::fs::write(old.join("redpanda.db"), "stale").unwrap();
        move_legacy_db(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("redpanda.db")).unwrap(), "db");
        std::fs::remove_dir_all(root).unwrap();
    }
}
