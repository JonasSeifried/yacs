//! YACS desktop: a tray app with a global hotkey that opens a Spotlight-style
//! panel for sending and receiving clips.

mod cli;
mod clipboard;
mod clips;
mod codes;
mod commands;
mod fullscreen;
mod hotkey;
mod live;
mod pairing;
mod prefetch;
mod settings;
mod spaces;
mod state;
#[cfg(test)]
mod test_support;
mod transfers;
mod tray;
mod unseen;
mod update;
mod windows;

use tauri::{Manager, RunEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_global_shortcut::ShortcutState;
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

const TOGGLE_ARG: &str = "--toggle";
/// Passed by the launch-at-login entry. Only that launch starts quietly in the
/// tray; opening YACS by hand shows Settings.
const AUTOSTART_ARG: &str = "--autostart";

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("yacs_desktop_lib=info")),
        )
        .init();

    tauri::Builder::default()
        // Must come first. A second launch is forwarded here and exits:
        // `yacs-desktop --toggle` toggles Spotlight (for desktops where global
        // hotkeys are blocked, e.g. Wayland: bind the command there instead),
        // any other launch brings up Settings.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|a| a == TOGGLE_ARG) {
                windows::toggle_spotlight(app);
            } else {
                windows::show_settings(app);
            }
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    // Not over a game: Spotlight would take its focus. Closing
                    // Spotlight always works.
                    let ignore = app
                        .state::<AppState>()
                        .settings()
                        .ignore_hotkey_in_fullscreen;
                    if ignore && !windows::spotlight_open(app) && fullscreen::app_in_front() {
                        tracing::debug!("hotkey ignored: a full-screen app is in front");
                        return;
                    }
                    windows::toggle_spotlight(app);
                })
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_ARG]),
        ))
        .setup(|app| {
            // Menu bar app: no Dock icon, no Cmd+Tab entry.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let at_login = std::env::args_os().any(|a| a == AUTOSTART_ARG);
            // Rewrite the login entry, so one made before `AUTOSTART_ARG`
            // (or for an app that has since moved) launches it the same way.
            let autolaunch = app.autolaunch();
            if autolaunch.is_enabled().unwrap_or(false)
                && let Err(e) = autolaunch.enable()
            {
                tracing::warn!(error = %e, "can't refresh launch at login");
            }

            let state = AppState::load(&app.path().app_config_dir()?);
            let hotkey = state.settings().hotkey.clone();
            let in_space = state.client().is_some();
            app.manage(state);
            app.manage(update::Updates::default());
            app.manage(live::Live::default());
            app.manage(transfers::Transfers::default());
            app.manage(prefetch::Prefetches::default());
            // Before Spotlight can list (and fetch) anything.
            prefetch::clear(app.handle());
            app.manage(codes::Codes::default());

            windows::create(app.handle())?;
            tray::create(app.handle())?;
            if let Err(e) = hotkey::register(app.handle(), &hotkey) {
                tracing::warn!(error = %e, "hotkey not registered");
                *app.state::<AppState>()
                    .hotkey_error
                    .lock()
                    .expect("lock poisoned") = Some(e);
            }
            let updated = update::just_updated(app.handle());
            if !in_space || !at_login || updated {
                windows::show_settings(app.handle());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::status,
            commands::create_space,
            commands::join_space,
            commands::switch_space,
            commands::rename_space,
            commands::leave_space,
            commands::reset_space,
            commands::watch_invites,
            commands::unseen_spaces,
            commands::save_preferences,
            commands::server_config,
            commands::space_limits,
            commands::premium_status,
            commands::upgrade_space,
            commands::downgrade_space,
            commands::list_clips,
            commands::get_clip,
            commands::clip_image,
            commands::copy_clip,
            commands::copy_clips,
            commands::save_clip_image,
            commands::reveal_file,
            commands::send_clipboard,
            commands::transfer_status,
            commands::cancel_transfer,
            commands::delete_clip,
            commands::set_default_ttl,
            commands::invite,
            commands::revoke_invite,
            commands::share_clip,
            commands::list_links,
            commands::revoke_link,
            commands::copy_link,
            commands::start_code,
            commands::stop_code,
            commands::install_cli,
            commands::uninstall_cli,
            commands::check_update,
            commands::install_update,
            commands::hide_spotlight,
            commands::open_settings,
            commands::hide_settings,
            commands::pause_hotkey,
            commands::resume_hotkey,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build YACS")
        .run(|app, event| {
            // Only macOS uses it, for Reopen.
            #[cfg(not(target_os = "macos"))]
            let _ = app;
            match event {
                // Hiding the last window must not quit a tray app; only "Quit" does.
                RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
                // Opening YACS from Finder or Spotlight while it's already running.
                #[cfg(target_os = "macos")]
                RunEvent::Reopen { .. } => windows::show_settings(app),
                _ => {}
            }
        });
}
