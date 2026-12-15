mod attachments;
mod autotype;
mod clipboard;
mod favicon;
mod secret;
mod shell;
mod source;
#[cfg(windows)]
mod syslock;
mod vault;
mod webdav;

use autotype::AutotypeState;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, WebviewUrl, WebviewWindowBuilder,
};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

// Allow navigation only within the app's own pages (prod: tauri://localhost /
// https://tauri.localhost; dev: http://localhost:<port>). Everything else is
// blocked — the desktop equivalent of KeeWeb's Electron `will-navigate` guard,
// so a stray link or dropped file can't replace the SPA.
fn is_app_url(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" => true,
        "http" | "https" => matches!(url.host_str(), Some("localhost") | Some("tauri.localhost")),
        _ => false,
    }
}

// Bring the main window back into view (from the tray or minimized).
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

// Quit cleanly: destroy webview windows before exiting so WebView2 doesn't log
// a "Failed to unregister class Chrome_WidgetWin_0" teardown warning on Windows.
fn quit_app(app: &tauri::AppHandle) {
    for (_, w) in app.webview_windows() {
        let _ = w.destroy();
    }
    app.exit(0);
}

/// Non-fatal problems detected during startup (e.g. a global shortcut already
/// claimed by another app) — drained by the frontend and shown as dismissible
/// toasts once the UI is up. Collected at setup time because the WebView isn't
/// listening yet, so we can't emit to it directly.
#[derive(Default)]
struct StartupWarnings(std::sync::Mutex<Vec<String>>);

/// Return and clear the queued startup warnings (called once by the UI on load).
#[tauri::command]
fn take_startup_warnings(state: tauri::State<'_, StartupWarnings>) -> Vec<String> {
    std::mem::take(&mut state.0.lock().unwrap())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Ctrl+K = bring app forward; Alt+Shift+T (KeeWeb's default) and Ctrl+T both
    // trigger full auto-type; Alt+Shift+O copies the matched entry's OTP to the
    // clipboard.
    let ctrl_k = Shortcut::new(Some(Modifiers::CONTROL), Code::KeyK);
    let autotype_sc = Shortcut::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::KeyT);
    let autotype_ctrl_t = Shortcut::new(Some(Modifiers::CONTROL), Code::KeyT);
    let otp_copy_sc = Shortcut::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::KeyO);
    let (ctrl_k_h, autotype_h, autotype_ctrl_t_h, otp_copy_h) = (
        ctrl_k.clone(),
        autotype_sc.clone(),
        autotype_ctrl_t.clone(),
        otp_copy_sc.clone(),
    );

    tauri::Builder::default()
        // Must be registered first: launching the exe (or a shortcut) again while
        // KeeRust is already running exits the new process and brings the
        // existing window to the front instead (even when it's hidden in the tray).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    if shortcut == &ctrl_k_h {
                        show_main_window(app);
                    } else if shortcut == &autotype_h
                        || shortcut == &autotype_ctrl_t_h
                        || shortcut == &otp_copy_h
                    {
                        // Alt+Shift+O copies the OTP to the clipboard; the others
                        // type full credentials into the target app.
                        let otp = shortcut == &otp_copy_h;
                        // Capture the target window NOW, before we touch focus.
                        let (hwnd, title, url) = autotype::capture_foreground();
                        // Auto-type targets *other* applications. If KeeRust itself
                        // is the foreground window, ignore the hotkey so it never
                        // types into our own UI.
                        if autotype::is_own_window(app, hwnd) {
                            return;
                        }
                        let state = app.state::<AutotypeState>();
                        *state.target_hwnd.lock().unwrap() =
                            if hwnd != 0 { Some(hwnd) } else { None };
                        let _ =
                            app.emit("auto-type", autotype::AutoTypeTrigger { title, url, otp });
                    }
                })
                .build(),
        )
        .manage(AutotypeState::default())
        .manage(StartupWarnings::default())
        .setup(move |app| {
            // Create the main window in code (instead of tauri.conf) so we can
            // lock it down like KeeWeb does at the app level: disable the
            // WebView's built-in zoom hotkeys (Ctrl +/-/0 and Ctrl+wheel) and
            // refuse to navigate away from the app's own pages.
            let main_window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("KeeRust")
                .inner_size(1200.0, 800.0)
                .min_inner_size(800.0, 600.0)
                .zoom_hotkeys_enabled(false)
                // Let the WebView handle HTML5 drag-and-drop (e.g. dropping a
                // file onto the attachments table) instead of Tauri capturing it.
                .disable_drag_drop_handler()
                .on_navigation(is_app_url)
                .build()?;

            // Watch for OS session lock / sleep → emits "os-lock" to the frontend.
            #[cfg(windows)]
            syslock::watch(&main_window);
            #[cfg(not(windows))]
            let _ = &main_window;

            // Register global shortcuts best-effort: a shortcut already claimed by
            // another app is skipped (the app still launches) and its name is
            // queued so the UI can warn the user with a dismissible toast.
            let mut failed: Vec<&str> = Vec::new();
            for (sc, label) in [
                (ctrl_k, "Ctrl+K (show KeeRust)"),
                (autotype_sc, "Alt+Shift+T (auto-type)"),
                (autotype_ctrl_t, "Ctrl+T (auto-type)"),
                (otp_copy_sc, "Alt+Shift+O (copy one-time code)"),
            ] {
                if let Err(e) = app.global_shortcut().register(sc) {
                    eprintln!("Could not register {label}: {e}");
                    failed.push(label);
                }
            }
            if !failed.is_empty() {
                let msg = format!(
                    "Some keyboard shortcuts couldn't be registered (another app may \
                     already use them): {}.",
                    failed.join(", ")
                );
                app.state::<StartupWarnings>().0.lock().unwrap().push(msg);
            }

            // System tray: lets "close to tray" restore or quit the app.
            let open_i = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_i, &quit_i])?;

            let mut tray = TrayIconBuilder::with_id("main-tray")
                .tooltip("KeeRust")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main_window(app),
                    "quit" => quit_app(app),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    // Left-click the tray icon to restore the window.
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            source::get_vault_source,
            source::save_webdav_config,
            source::open_local_file,
            source::pick_key_file,
            source::get_key_file,
            source::clear_key_file,
            vault::open_database,
            vault::create_database,
            vault::rename_database,
            vault::change_master_password,
            vault::set_kdf_settings,
            vault::generate_key_file,
            vault::remove_key_file,
            vault::force_sync,
            vault::lock_vault,
            vault::delete_entry,
            vault::delete_group,
            vault::restore_entry,
            vault::delete_entry_permanent,
            vault::delete_entry_history,
            vault::revert_entry_history,
            vault::add_entry_attachment,
            vault::delete_entry_attachment,
            vault::save_entry,
            vault::save_group,
            vault::delete_custom_icons,
            vault::get_entry_xml,
            favicon::fetch_favicon,
            favicon::pick_icon_file,
            autotype::autotype_run,
            autotype::autotype_text,
            autotype::autotype_sequence,
            autotype::focus_main_window,
            clipboard::set_clipboard,
            take_startup_warnings,
            shell::open_external,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
