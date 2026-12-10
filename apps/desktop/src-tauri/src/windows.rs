//! The two windows: the frameless Spotlight panel and a regular Settings window.
//! Both are created hidden at startup and only ever shown/hidden afterwards,
//! so the hotkey opens Spotlight instantly.

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
use tauri::webview::ScrollBarStyle;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

pub const SPOTLIGHT: &str = "spotlight";
pub const SETTINGS: &str = "settings";

/// Sent to the Spotlight webview every time it's shown, so it refreshes.
pub const EVENT_SPOTLIGHT_SHOWN: &str = "spotlight-shown";
/// Sent to the Settings webview every time it's shown, so it refreshes.
pub const EVENT_SETTINGS_SHOWN: &str = "settings-shown";
/// Sent to all webviews when pairing or preferences change.
pub const EVENT_STATUS_CHANGED: &str = "status-changed";
/// Sent to an open Spotlight when the relay reports a change to the history.
pub const EVENT_CLIPS_CHANGED: &str = "clips-changed";
/// To Settings, with the slot: one of the space's invites was taken.
pub const EVENT_INVITE_USED: &str = "invite-used";
/// One of a space's links was downloaded, used up, expired or taken back.
pub const EVENT_LINKS_CHANGED: &str = "links-changed";
/// To Spotlight, with a message: something started elsewhere (the tray) failed.
pub const EVENT_ERROR: &str = "error";

/// Which windows are showing, as this app last showed or hid them. Not the
/// windows' own `is_visible`: on Linux a show or hide takes effect a moment
/// later, so asking right after one gets the old answer.
#[derive(Default)]
struct Showing {
    spotlight: AtomicBool,
    settings: AtomicBool,
}

fn showing(app: &AppHandle, label: &str, now: bool) {
    let showing = app.state::<Showing>();
    let flag = match label {
        SPOTLIGHT => &showing.spotlight,
        _ => &showing.settings,
    };
    flag.store(now, Ordering::SeqCst);
}

/// Whether Spotlight is showing, as this app last showed or hid it.
pub fn spotlight_showing(app: &AppHandle) -> bool {
    app.try_state::<Showing>()
        .is_some_and(|s| s.spotlight.load(Ordering::SeqCst))
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    app.manage(Showing::default());
    let spotlight =
        WebviewWindowBuilder::new(app, SPOTLIGHT, WebviewUrl::App("spotlight.html".into()))
            .title("YACS")
            .inner_size(680.0, 440.0)
            .resizable(false)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible_on_all_workspaces(true)
            .shadow(true)
            .visible(false)
            .center()
            .general_autofill_enabled(false);
    // macOS draws the rounded panel itself on a transparent window; Windows 11
    // rounds undecorated windows with a shadow on its own.
    #[cfg(target_os = "macos")]
    let spotlight = spotlight.transparent(true);
    // Windows 11's thin scrollbars that show on hover, not the classic ones
    // with arrows. Both windows share a data directory, so both use it.
    #[cfg(windows)]
    let spotlight = spotlight.scroll_bar_style(ScrollBarStyle::FluentOverlay);
    let spotlight = spotlight.build()?;
    #[cfg(windows)]
    {
        disable_browser_keys(&spotlight);
        set_frame(&spotlight, spotlight.theme().unwrap_or(tauri::Theme::Light));
    }

    let handle = app.clone();
    #[cfg(windows)]
    let window = spotlight.clone();
    spotlight.on_window_event(move |event| match event {
        WindowEvent::Focused(false) => hide_spotlight(&handle),
        // Alt+F4 only hides too: a closed Spotlight wouldn't open again, and
        // `Showing` would still count it as open.
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            hide_spotlight(&handle);
        }
        #[cfg(windows)]
        WindowEvent::ThemeChanged(theme) => set_frame(&window, *theme),
        _ => {}
    });

    let settings =
        WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App("settings.html".into()))
            .title("YACS Settings")
            .inner_size(520.0, 700.0)
            .min_inner_size(440.0, 520.0)
            .visible(false)
            .center()
            .general_autofill_enabled(false);
    #[cfg(windows)]
    let settings = settings.scroll_bar_style(ScrollBarStyle::FluentOverlay);
    let settings = settings.build()?;
    #[cfg(windows)]
    {
        disable_browser_keys(&settings);
        set_frame(&settings, settings.theme().unwrap_or(tauri::Theme::Light));
    }

    let handle = app.clone();
    #[cfg(windows)]
    let window = settings.clone();
    settings.on_window_event(move |event| match event {
        // Closing only hides: YACS keeps running in the tray.
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            hide_settings(&handle);
        }
        #[cfg(windows)]
        WindowEvent::ThemeChanged(theme) => set_frame(&window, *theme),
        _ => {}
    });
    Ok(())
}

/// WebView2 keeps Edge's shortcuts on: F5 and Ctrl+R reload the window,
/// Ctrl+P prints it, Ctrl+F searches it, F7 turns on caret browsing. Editing
/// shortcuts (copy, paste, undo) aren't affected.
#[cfg(windows)]
fn disable_browser_keys(window: &tauri::WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Controller, ICoreWebView2Settings3,
    };
    use windows_core::Interface;

    unsafe fn disable(controller: &ICoreWebView2Controller) -> windows_core::Result<()> {
        unsafe {
            controller
                .CoreWebView2()?
                .Settings()?
                .cast::<ICoreWebView2Settings3>()?
                .SetAreBrowserAcceleratorKeysEnabled(false)
        }
    }

    let result = window.with_webview(|webview| {
        if let Err(e) = unsafe { disable(&webview.controller()) } {
            tracing::warn!(error = %e, "can't turn off browser shortcuts");
        }
    });
    if let Err(e) = result {
        tracing::warn!(error = %e, "can't turn off browser shortcuts");
    }
}

/// With "Show accent colour on title bars and window borders" on, Windows 11
/// draws window borders, and Settings' title bar, in the accent colour. They're
/// drawn in the theme instead: the border in `--border` (so Spotlight skips its
/// own), the title bar in `--bg` and `--text`, like the page under it. The
/// window's background is the page's too, for the moment a resize shows it.
#[cfg(windows)]
fn set_frame(window: &tauri::WebviewWindow, theme: tauri::Theme) {
    use tauri::window::Color;
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DwmSetWindowAttribute,
    };
    let dark = theme == tauri::Theme::Dark;
    // Spotlight's panel is `--surface`, Settings' page `--bg`.
    let background = match (window.label() == SPOTLIGHT, dark) {
        (true, true) => Color(0x21, 0x1f, 0x28, 0xff),
        (true, false) => Color(0xff, 0xff, 0xff, 0xff),
        (false, true) => Color(0x17, 0x16, 0x1c, 0xff),
        (false, false) => Color(0xf6, 0xf6, 0xf8, 0xff),
    };
    if let Err(e) = window.set_background_color(Some(background)) {
        tracing::warn!(error = %e, "can't set the window background");
    }
    // COLORREF is 0x00BBGGRR.
    let (border, caption, text): (u32, u32, u32) = if dark {
        // #35323f, #17161c, #eceaf2
        (0x003f_3235, 0x001c_1617, 0x00f2_eaec)
    } else {
        // #e3e1ea, #f6f6f8, #1c1b22
        (0x00ea_e1e3, 0x00f8_f6f6, 0x0022_1b1c)
    };
    let Ok(hwnd) = window.hwnd() else { return };
    // Each fails harmlessly before Windows 11, which has none of them, and
    // the caption ones do nothing on the undecorated Spotlight.
    for (attribute, color) in [
        (DWMWA_BORDER_COLOR, border),
        (DWMWA_CAPTION_COLOR, caption),
        (DWMWA_TEXT_COLOR, text),
    ] {
        unsafe {
            DwmSetWindowAttribute(
                hwnd.0,
                attribute as _,
                (&raw const color).cast(),
                size_of::<u32>() as u32,
            );
        }
    }
}

pub fn toggle_spotlight(app: &AppHandle) {
    let Some(w) = app.get_webview_window(SPOTLIGHT) else {
        return;
    };
    if w.is_visible().unwrap_or(false) {
        hide_spotlight(app);
    } else {
        show_spotlight(app);
    }
}

fn show_spotlight(app: &AppHandle) {
    let Some(w) = app.get_webview_window(SPOTLIGHT) else {
        return;
    };
    crate::commands::reread_spaces(app);
    unhide_app(app);
    let _ = w.center();
    let _ = w.show();
    showing(app, SPOTLIGHT, true);
    let _ = w.set_focus();
    // One YACS window at a time: Spotlight replaces Settings, as Settings
    // replaces Spotlight. Hidden after Spotlight has focus, so focus never
    // goes back to the previous app in between.
    if let Some(settings) = app.get_webview_window(SETTINGS) {
        let _ = settings.hide();
    }
    showing(app, SETTINGS, false);
    let _ = app.emit_to(SPOTLIGHT, EVENT_SPOTLIGHT_SHOWN, ());
    crate::live::resume(app);
    crate::update::check_in_background(app);
}

/// Shows Spotlight (if it isn't showing) with an error from elsewhere, so a
/// tray action that failed doesn't fail silently.
pub fn show_error(app: &AppHandle, message: String) {
    // Never a toggle: on Linux a show or hide shows up late, and a toggle
    // could take a Spotlight that's showing up for hidden.
    if !spotlight_open(app) {
        show_spotlight(app);
    }
    // After `EVENT_SPOTLIGHT_SHOWN`, which clears the notice.
    let _ = app.emit_to(SPOTLIGHT, EVENT_ERROR, message);
}

pub fn hide_spotlight(app: &AppHandle) {
    let Some(w) = app.get_webview_window(SPOTLIGHT) else {
        return;
    };
    if w.is_visible().unwrap_or(false) {
        let _ = w.hide();
        showing(app, SPOTLIGHT, false);
        crate::live::pause_if_hidden(app);
        return_focus(app);
    }
}

pub fn show_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(SETTINGS) {
        // Show Settings before hiding Spotlight, so focus isn't handed back
        // to the previous app in between.
        crate::commands::reread_spaces(app);
        unhide_app(app);
        let _ = w.unminimize();
        let _ = w.show();
        showing(app, SETTINGS, true);
        let _ = w.set_focus();
        let _ = app.emit_to(SETTINGS, EVENT_SETTINGS_SHOWN, ());
        crate::live::resume(app);
        crate::update::check_in_background(app);
    }
    hide_spotlight(app);
}

pub fn hide_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(SETTINGS) {
        let _ = w.hide();
    }
    showing(app, SETTINGS, false);
    crate::live::pause_if_hidden(app);
    // In case it closed while recording a shortcut.
    crate::commands::resume_hotkey(app.clone(), app.state());
    return_focus(app);
}

/// Is Spotlight showing? Right after it's shown or hidden too (see `Showing`).
pub fn spotlight_open(app: &AppHandle) -> bool {
    app.state::<Showing>().spotlight.load(Ordering::SeqCst)
}

/// Is Settings showing?
pub fn settings_open(app: &AppHandle) -> bool {
    app.state::<Showing>().settings.load(Ordering::SeqCst)
}

/// Is Spotlight or Settings showing? The app only talks to the relay then.
pub fn any_open(app: &AppHandle) -> bool {
    let showing = app.state::<Showing>();
    showing.spotlight.load(Ordering::SeqCst) || showing.settings.load(Ordering::SeqCst)
}

/// Undo `return_focus`: windows of a hidden macOS app stay invisible even
/// after `show()`, so the app has to be unhidden first.
fn unhide_app(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.show();
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

/// On macOS, hiding a window of an accessory (menu bar) app leaves no app
/// focused. Hiding the app itself hands focus back to whatever was in front.
fn return_focus(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        if !any_open(app) {
            let _ = app.hide();
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}
