//! System-clipboard write that works regardless of which app holds focus.
//!
//! The WebView's `navigator.clipboard.writeText` rejects when our window isn't
//! focused — which is exactly the case when a global hotkey (e.g. Alt+Shift+O to
//! copy a one-time code) fires while another application is in the foreground.
//! Writing from the OS side via `arboard` sidesteps that restriction.
//!
//! Copied values are cleared after `CLEAR_AFTER`, and on Windows they are kept
//! out of clipboard history (Win+V) and cloud clipboard sync.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const CLEAR_AFTER: Duration = Duration::from_secs(30);

/// Bumped on every copy, so only the most recent copy's timer clears.
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn write(text: &str) -> Result<(), arboard::Error> {
    let mut cb = arboard::Clipboard::new()?;
    #[cfg(windows)]
    {
        use arboard::SetExtWindows;
        cb.set().exclude_from_monitoring().text(text)
    }
    #[cfg(not(windows))]
    {
        cb.set_text(text)
    }
}

/// Copy `text` to the system clipboard, then clear it after 30 seconds unless
/// something else was copied in the meantime.
#[tauri::command]
pub fn set_clipboard(text: String) -> Result<(), String> {
    write(&text).map_err(|e| e.to_string())?;
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;

    std::thread::spawn(move || {
        std::thread::sleep(CLEAR_AFTER);
        if GENERATION.load(Ordering::SeqCst) != generation {
            return; // a newer copy owns the clipboard timer
        }
        if let Ok(mut cb) = arboard::Clipboard::new() {
            // Only clear if the clipboard still holds our value — don't wipe
            // something the user copied from another app.
            if cb.get_text().ok().as_deref() == Some(text.as_str()) {
                let _ = cb.clear();
            }
        }
    });
    Ok(())
}
