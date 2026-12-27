//! Thin Tauri command wrappers around [`App`].

use std::sync::Arc;

use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::accounts::discovery::DiscoveryResult;
use crate::error::{AppError, Result};
use crate::model::*;
use crate::service::{
    AccountView, AddedAccount, App, AppSettings, FlagKind, FolderList, NewAccountInput, OAuthStatus,
};
use crate::store::list::Place;
use crate::undo::Undone;

type AppState<'a> = State<'a, Arc<App>>;

fn opener(app: &AppHandle) -> impl FnOnce(&str) -> Result<()> + '_ {
    move |url: &str| {
        app.opener()
            .open_url(url, None::<&str>)
            .map_err(|e| AppError::Other(format!("could not open the browser: {e}")))
    }
}

#[tauri::command]
pub async fn list_accounts(state: AppState<'_>) -> Result<Vec<AccountView>> {
    let app = state.inner().clone();
    blocking(move || app.list_accounts()).await
}

#[tauri::command]
pub async fn discover(state: AppState<'_>, email: String) -> Result<DiscoveryResult> {
    Ok(state.discover(&email).await)
}

#[tauri::command]
pub fn oauth_status(state: AppState<'_>) -> OAuthStatus {
    state.oauth_status()
}

#[tauri::command]
pub async fn add_account(
    app: AppHandle,
    state: AppState<'_>,
    input: NewAccountInput,
) -> Result<AddedAccount> {
    state.add_account(input, opener(&app)).await
}

#[tauri::command]
pub async fn reauth_account(
    app: AppHandle,
    state: AppState<'_>,
    account_id: String,
    password: Option<String>,
) -> Result<()> {
    state.reauth_account(&account_id, password, opener(&app)).await
}

#[tauri::command]
pub fn cancel_oauth(state: AppState<'_>) {
    state.cancel_oauth()
}

#[tauri::command]
pub async fn update_account(
    state: AppState<'_>,
    account_id: String,
    display_name: String,
    color: String,
) -> Result<()> {
    let app = state.inner().clone();
    blocking(move || app.update_account(&account_id, &display_name, &color)).await
}

#[tauri::command]
pub async fn remove_account(state: AppState<'_>, account_id: String) -> Result<()> {
    let app = state.inner().clone();
    blocking(move || app.remove_account(&account_id)).await
}

#[tauri::command]
pub async fn list_folders(app: AppHandle, state: AppState<'_>, threads: bool) -> Result<FolderList> {
    // Also true on the first call after start, when the saved setting differs from the default.
    // The tooltip sends no event, so this cannot loop back into a refresh.
    if state.set_threads(threads) {
        crate::tray::schedule_tooltip(&app);
    }
    let app = state.inner().clone();
    blocking(move || app.list_folders(threads)).await
}

#[tauri::command]
pub async fn list_messages(
    state: AppState<'_>,
    view: View,
    after: Option<Place>,
    offset: u32,
    limit: u32,
    threads: bool,
) -> Result<MessagePage> {
    // The rows before `after` count already.
    let offset = if after.is_some() { 0 } else { offset };
    let app = state.inner().clone();
    blocking(move || app.list_messages_after(&view, after, offset, limit, threads)).await
}

#[tauri::command]
pub async fn open_folder(state: AppState<'_>, folder_id: i64) -> Result<()> {
    let app = state.inner().clone();
    blocking(move || app.open_folder(folder_id)).await
}

#[tauri::command]
pub fn sync_now(state: AppState<'_>, account_id: Option<String>) {
    state.sync_now(account_id.as_deref())
}

/// Searches every account on its server too; the hits then show up in the search view.
#[tauri::command]
pub async fn search_server(state: AppState<'_>, query: String) -> Result<usize> {
    state.search_server(&query).await
}

#[tauri::command]
pub async fn load_older(state: AppState<'_>, folder_id: i64) -> Result<bool> {
    state.load_older(folder_id).await
}

#[tauri::command]
pub async fn get_message(state: AppState<'_>, id: i64) -> Result<MessageDetail> {
    state.get_message(id).await
}

/// Light or dark as set in Windows. The webview only knows the theme the window was given.
#[tauri::command]
pub fn system_theme() -> &'static str {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        let light = winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"));
        if light.is_ok_and(|v| v == 0) {
            return "dark";
        }
    }
    #[cfg(target_os = "macos")]
    {
        // The key only exists in dark mode.
        let dark = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "Dark");
        if dark {
            return "dark";
        }
    }
    "light"
}

#[tauri::command]
pub async fn get_thread(state: AppState<'_>, id: i64) -> Result<Vec<MessageSummary>> {
    let app = state.inner().clone();
    blocking(move || app.get_thread(id)).await
}

#[tauri::command]
pub async fn set_flags(
    state: AppState<'_>,
    ids: Vec<i64>,
    flag: FlagKind,
    value: bool,
    view: Option<View>,
) -> Result<Option<u32>> {
    let app = state.inner().clone();
    blocking(move || app.set_flags(&ids, flag, value, view.as_ref())).await
}

#[tauri::command]
pub async fn move_messages(
    state: AppState<'_>,
    ids: Vec<i64>,
    target_folder_id: i64,
    threads: bool,
) -> Result<Option<u32>> {
    let app = state.inner().clone();
    blocking(move || app.move_messages(&ids, target_folder_id, threads)).await
}

#[tauri::command]
pub async fn delete_messages(state: AppState<'_>, ids: Vec<i64>, threads: bool) -> Result<Option<u32>> {
    let app = state.inner().clone();
    blocking(move || app.delete_messages(&ids, threads)).await
}

#[tauri::command]
pub async fn archive_messages(state: AppState<'_>, ids: Vec<i64>, threads: bool) -> Result<Option<u32>> {
    let app = state.inner().clone();
    blocking(move || app.archive_messages(&ids, threads)).await
}

#[tauri::command]
pub async fn mark_junk(state: AppState<'_>, ids: Vec<i64>, junk: bool, threads: bool) -> Result<Option<u32>> {
    let app = state.inner().clone();
    blocking(move || app.mark_junk(&ids, junk, threads)).await
}

/// Takes back what `set_flags`, `move_messages` and the like did.
#[tauri::command]
pub async fn undo(state: AppState<'_>, action: u32) -> Result<Undone> {
    let app = state.inner().clone();
    blocking(move || app.undo(action)).await
}

#[tauri::command]
pub async fn create_archive_folder(state: AppState<'_>, account_id: String) -> Result<()> {
    state.create_archive_folder(&account_id).await
}

#[tauri::command]
pub async fn allow_remote_content(state: AppState<'_>, sender: String) -> Result<()> {
    let app = state.inner().clone();
    blocking(move || app.allow_remote_content(&sender)).await
}

#[tauri::command]
pub async fn list_subscriptions(state: AppState<'_>) -> Result<Vec<Subscription>> {
    let app = state.inner().clone();
    blocking(move || app.list_subscriptions()).await
}

#[tauri::command]
pub async fn unsubscribe(
    app: AppHandle,
    state: AppState<'_>,
    message_id: i64,
    page: bool,
) -> Result<crate::unsubscribe::Method> {
    state.unsubscribe(message_id, page, opener(&app)).await
}

#[tauri::command]
pub async fn export_pdf(
    app: AppHandle,
    state: AppState<'_>,
    message_id: i64,
    path: String,
    allow_remote: bool,
) -> Result<()> {
    let msg = state.get_message(message_id).await?;
    crate::pdf::export(
        &app,
        crate::pdf::document(&msg, allow_remote),
        std::path::Path::new(&path),
    )
    .await
}

/// Runs work on files or the database off the main thread, where a synchronous command would run
/// it: a file on an offline network share can take a while, a database write waits for the sync,
/// and the window would freeze meanwhile.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| AppError::Other(e.to_string()))?
}

#[tauri::command]
pub async fn open_attachment(app: AppHandle, state: AppState<'_>, message_id: i64, index: u32) -> Result<()> {
    let svc = state.inner().clone();
    blocking(move || open_file(&app, &svc.attachment_temp_file(message_id, index)?)).await
}

fn open_file(app: &AppHandle, path: &std::path::Path) -> Result<()> {
    crate::service::check_openable(path)?;
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| AppError::Other(e.to_string()))
}

/// Saves an attachment to the Downloads folder without a dialog.
#[tauri::command]
pub async fn download_attachment(state: AppState<'_>, message_id: i64, index: u32) -> Result<Download> {
    let dir = dirs::download_dir().ok_or_else(|| AppError::Other("no Downloads folder".into()))?;
    let app = state.inner().clone();
    blocking(move || app.download_attachment(message_id, index, &dir)).await
}

/// Checks every file of the list on disk; one on an offline network share can take a while.
#[tauri::command]
pub async fn list_downloads(state: AppState<'_>) -> Result<Vec<Download>> {
    let app = state.inner().clone();
    blocking(move || app.list_downloads()).await
}

#[tauri::command]
pub async fn remove_download(state: AppState<'_>, id: i64) -> Result<()> {
    let app = state.inner().clone();
    blocking(move || app.remove_download(id)).await
}

#[tauri::command]
pub async fn clear_downloads(state: AppState<'_>) -> Result<()> {
    let app = state.inner().clone();
    blocking(move || app.clear_downloads()).await
}

#[tauri::command]
pub async fn open_download(app: AppHandle, state: AppState<'_>, id: i64) -> Result<()> {
    let svc = state.inner().clone();
    blocking(move || open_file(&app, &svc.download_file(id)?)).await
}

/// Opens Explorer with the downloaded file selected.
#[tauri::command]
pub async fn reveal_download(app: AppHandle, state: AppState<'_>, id: i64) -> Result<()> {
    let svc = state.inner().clone();
    blocking(move || {
        app.opener()
            .reveal_item_in_dir(svc.download_file(id)?)
            .map_err(|e| AppError::Other(e.to_string()))
    })
    .await
}

/// Drags an attachment out of the window as a file, from a copy in the temp folder.
#[tauri::command]
pub async fn drag_attachment(
    window: tauri::Window,
    state: AppState<'_>,
    message_id: i64,
    index: u32,
) -> Result<()> {
    let svc = state.inner().clone();
    let path = blocking(move || svc.attachment_temp_file(message_id, index)).await?;
    drag_out(window, path).await
}

/// Drags a downloaded file out of the window.
#[tauri::command]
pub async fn drag_download(window: tauri::Window, state: AppState<'_>, id: i64) -> Result<()> {
    let svc = state.inner().clone();
    let path = blocking(move || svc.download_file(id)).await?;
    drag_out(window, path).await
}

/// Whether the shell can take `path` for a drag. The drag crate canonicalizes the path, keeps the
/// `\\?\` form whenever it can't drop it safely (network paths, paths over 260 units, odd names)
/// and unwraps what `ILCreateFromPathW` makes of it, which is nothing for `\\?\` paths: the panic
/// would end the whole app (`panic = "abort"`). These are the cases where it drops the prefix.
#[cfg(windows)]
fn shell_can_drag(path: &std::path::Path) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    const DEVICES: [&str; 22] = [
        "AUX", "NUL", "PRN", "CON", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let units = |s: &OsStr| s.encode_wide().count();
    let plain_name = |name: &OsStr| {
        let Some(n) = name.to_str() else {
            return false;
        };
        let stem = std::path::Path::new(n)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .trim_end_matches(['.', ' ']);
        !n.is_empty()
            && units(name) <= 255
            && !n.ends_with(['.', ' '])
            && !n.bytes().any(|c| c < 32 || br#"<>:"/\|?*"#.contains(&c))
            && !DEVICES.iter().any(|d| stem.eq_ignore_ascii_case(d))
    };
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return false;
    };
    let mut parts = canonical.components();
    matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)))
        && parts.all(|part| match part {
            Component::RootDir => true,
            Component::Normal(name) => plain_name(name),
            _ => false,
        })
        && units(canonical.as_os_str()) <= 260
}

/// Whether the main mouse button is held, which is the right one for people who swapped them.
#[cfg(windows)]
fn mouse_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        GetAsyncKeyState(button.0.into()) < 0
    }
}

/// Runs a native drag of `path` until it is dropped or cancelled. Only ever copies, so dropping
/// a download into another folder leaves it in Downloads. The page names a message or a download,
/// never a path, so it can't drag out any other file.
#[cfg(windows)]
async fn drag_out(window: tauri::Window, path: std::path::PathBuf) -> Result<()> {
    const PREVIEW: &[u8] = include_bytes!("../assets/drag-file.png");
    let path = blocking(move || {
        if shell_can_drag(&path) {
            Ok(path)
        } else {
            Err(AppError::Other(format!(
                "{} can't be dragged from there (a network folder or a very long path)",
                path.display()
            )))
        }
    })
    .await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            // Copying a large attachment takes a moment, and the button may be up by now. The
            // drag would then drop the file at once, on whatever is under the mouse.
            if !mouse_button_down() {
                let _ = tx.send(Ok(()));
                return;
            }
            let result = drag::start_drag(
                &target,
                drag::DragItem::Files(vec![path]),
                drag::Image::Raw(PREVIEW.to_vec()),
                |_, _| {},
                drag::Options::default(),
            );
            let _ = tx.send(result);
        })
        .map_err(|e| AppError::Other(e.to_string()))?;
    rx.await
        .map_err(|e| AppError::Other(e.to_string()))?
        .map_err(|e| AppError::Other(format!("could not drag the file: {e}")))
}

#[cfg(not(windows))]
async fn drag_out(_window: tauri::Window, _path: std::path::PathBuf) -> Result<()> {
    Err(AppError::Other(
        "dragging files out is only built for Windows".into(),
    ))
}

#[tauri::command]
pub async fn send_message(state: AppState<'_>, draft: Draft) -> Result<()> {
    state.send(draft).await
}

#[tauri::command]
pub async fn save_draft(state: AppState<'_>, draft: Draft) -> Result<i64> {
    let app = state.inner().clone();
    blocking(move || app.save_draft(&draft)).await
}

#[tauri::command]
pub async fn list_drafts(state: AppState<'_>) -> Result<Vec<Draft>> {
    let app = state.inner().clone();
    blocking(move || app.list_drafts()).await
}

#[tauri::command]
pub async fn get_draft(state: AppState<'_>, id: i64) -> Result<Draft> {
    let app = state.inner().clone();
    blocking(move || app.get_draft(id)).await
}

#[tauri::command]
pub async fn delete_draft(state: AppState<'_>, id: i64) -> Result<()> {
    let app = state.inner().clone();
    blocking(move || app.delete_draft(id)).await
}

#[tauri::command]
pub async fn suggest_contacts(state: AppState<'_>, prefix: String) -> Result<Vec<Address>> {
    let app = state.inner().clone();
    blocking(move || app.suggest_contacts(&prefix)).await
}

/// The page reports where it drew the maximize button, so the snap layout overlay can sit on it.
#[tauri::command]
pub fn set_maximize_rect(app: AppHandle, rect: Option<crate::titlebar::ButtonRect>) -> Result<()> {
    app.run_on_main_thread(move || crate::titlebar::set_rect(rect))
        .map_err(|e| AppError::Other(e.to_string()))
}

#[tauri::command]
pub fn get_app_settings(state: AppState<'_>) -> Result<AppSettings> {
    state.app_settings()
}

#[tauri::command]
pub fn set_close_to_tray(state: AppState<'_>, value: bool) -> Result<()> {
    state.set_close_to_tray(value)
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, state: AppState<'_>, value: bool) -> Result<()> {
    state.set_autostart(value)?;
    crate::apply_autostart(&app, value);
    Ok(())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultMailStatus {
    supported: bool,
    is_default: bool,
    ask: bool,
}

#[tauri::command]
pub fn default_mail_status(state: AppState<'_>) -> Result<DefaultMailStatus> {
    Ok(DefaultMailStatus {
        supported: crate::default_mail::supported(),
        is_default: crate::default_mail::is_default(),
        ask: state.ask_default_mail()?,
    })
}

#[tauri::command]
pub fn set_default_mail_ask(state: AppState<'_>, value: bool) -> Result<()> {
    state.set_ask_default_mail(value)
}

#[tauri::command]
pub fn open_default_apps(app: AppHandle) -> Result<()> {
    app.opener()
        .open_url(crate::default_mail::settings_uri(), None::<&str>)
        .map_err(|e| AppError::Other(format!("could not open the Windows settings: {e}")))
}

#[tauri::command]
pub fn take_mailto(pending: State<'_, crate::PendingMailto>) -> Option<crate::default_mail::Mailto> {
    pending.0.lock().unwrap().take()
}

#[tauri::command]
pub fn update_status(app: AppHandle) -> crate::update::UpdateStatus {
    crate::update::status(&app)
}

#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> Result<Option<crate::update::UpdateInfo>> {
    crate::update::check(&app).await
}

#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<()> {
    crate::update::install(&app).await
}

/// The frontend sends the tray texts in its language, on start and when the language changes.
#[tauri::command]
pub fn set_tray_texts(app: AppHandle, texts: crate::tray::TrayTexts) {
    crate::tray::set_texts(&app, texts)
}

type McpState<'a> = State<'a, Arc<crate::mcp::Mcp>>;

#[tauri::command]
pub async fn mcp_status(mcp: McpState<'_>) -> Result<crate::mcp::McpStatus> {
    Ok(mcp.status().await)
}

#[tauri::command]
pub async fn set_mcp_enabled(mcp: McpState<'_>, value: bool) -> Result<crate::mcp::McpStatus> {
    mcp.set_enabled(value).await?;
    Ok(mcp.status().await)
}

#[tauri::command]
pub async fn set_mcp_port(mcp: McpState<'_>, port: u16) -> Result<crate::mcp::McpStatus> {
    mcp.set_port(port).await?;
    Ok(mcp.status().await)
}

/// Only on the user's request in the settings, to copy it by hand.
#[tauri::command]
pub fn mcp_reveal_key(mcp: McpState<'_>) -> Result<String> {
    mcp.key()
}

#[tauri::command]
pub async fn mcp_rotate_key(mcp: McpState<'_>) -> Result<crate::mcp::McpStatus> {
    mcp.rotate_key()?;
    Ok(mcp.status().await)
}

#[tauri::command]
pub async fn mcp_connect_claude(mcp: McpState<'_>) -> Result<()> {
    mcp.connect_claude().await
}

#[tauri::command]
pub async fn mcp_connect_claude_desktop(mcp: McpState<'_>) -> Result<()> {
    mcp.connect_claude_desktop().await
}

#[tauri::command]
pub fn mcp_command_line(mcp: McpState<'_>) -> Result<String> {
    mcp.claude_command_line()
}
