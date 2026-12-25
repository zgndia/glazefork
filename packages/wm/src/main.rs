// The `windows` or `console` subsystem (default is `console`) determines
// whether a console window is spawned on launch, if not already ran
// through a console. The following prevents this additional console window
// in release mode.
#![cfg_attr(
  all(not(debug_assertions), target_os = "windows"),
  windows_subsystem = "windows"
)]
#![warn(clippy::all, clippy::pedantic)]
#![feature(iterator_try_collect)]

#[cfg(target_os = "macos")]
use std::io::IsTerminal;
use std::{env, path::PathBuf, process, time::Duration};

use anyhow::{Context, Error};
use tokio::{process::Command, signal};
use tracing::Level;
use tracing_subscriber::{
  fmt::{self, writer::MakeWriterExt},
  layer::SubscriberExt,
};
use wm_common::{AppCommand, InvokeCommand, Verbosity, WmEvent};
#[cfg(target_os = "macos")]
use wm_platform::DispatcherExtMacOs;
use wm_platform::{
  Dispatcher, DisplayListener, EventLoop, GrabListener,
  KeybindingListener, MouseEventKind, MouseListener, PlatformEvent,
  SingleInstance, WindowListener,
};

use crate::{
  ipc_server::IpcServer, sys_tray::SystemTray, user_config::UserConfig,
  wm::WindowManager,
};

mod animations;
mod commands;
mod config_files;
mod events;
mod focus_requests;
mod grab;
mod ipc_server;
mod models;
mod pending_sync;
mod sys_tray;
mod traits;
mod user_config;
mod wm;
mod wm_state;

#[cfg(test)]
mod test_utils;

/// Main entry point for the application.
///
/// Conditionally starts the WM or runs a CLI command based on the given
/// subcommand.
fn main() -> anyhow::Result<()> {
  let args = std::env::args().collect::<Vec<_>>();
  let app_command = AppCommand::parse_with_default(&args);

  if let AppCommand::Start {
    config_path,
    verbosity,
  } = app_command
  {
    // Before any window exists: prevent Windows from substituting
    // hit-testable "Not Responding" ghost windows for proxy overlays.
    wm_platform::disable_window_ghosting();

    let rt = tokio::runtime::Runtime::new()?;
    let (event_loop, dispatcher) = EventLoop::new()?;

    let task_handle = std::thread::spawn(move || {
      rt.block_on(async {
        let start_res =
          start_wm(config_path, verbosity, &dispatcher).await;

        if let Err(err) = &start_res {
          // If unable to start the WM, the error is fatal and a message
          // dialog is shown.
          tracing::error!("{:?}", err);
          dispatcher.show_error_dialog("Fatal error", &err.to_string());
        }

        if let Err(err) = dispatcher.stop_event_loop() {
          // Forcefully exit the process to ensure the event loop is
          // stopped.
          tracing::error!("Failed to stop event loop gracefully: {}", err);
          process::exit(1);
        }

        start_res
      })
    });

    // Run event loop (blocks until shutdown). This must be on the main
    // thread for macOS compatibility.
    event_loop.run()?;

    // Wait for clean exit of the WM.
    task_handle.join().unwrap()
  } else {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(wm_cli::start(args))
  }
}

#[allow(clippy::too_many_lines)]
async fn start_wm(
  config_path: Option<PathBuf>,
  verbosity: Verbosity,
  dispatcher: &Dispatcher,
) -> anyhow::Result<()> {
  setup_logging(&verbosity)?;

  // Ensure that only one instance of the WM is running.
  let _single_instance = SingleInstance::new()?;

  #[cfg(target_os = "macos")]
  {
    if !dispatcher.has_ax_permission(true) {
      anyhow::bail!(
        "Accessibility permissions are not granted. In System Preferences, \
         go to Privacy & Security > Accessibility and enable GlazeFork."
      );
    }
  }

  // Parse and validate user config.
  let mut config = UserConfig::new(config_path)?;

  // Add application icon to system tray.
  let mut tray = SystemTray::new(&config.path, dispatcher.clone())?;

  // Uncloak windows a previous crashed run left cloaked (before they are
  // populated), then journal cloaked windows for the next crash.
  let cloak_journal_path =
    default_data_dir()?.join("cloaked_windows.json");
  let restored =
    wm_platform::recover_stranded_windows(&cloak_journal_path);
  if restored > 0 {
    tracing::warn!(
      "Restored {restored} window(s) left cloaked by a previous crash."
    );
  }
  wm_platform::enable_cloak_journal(cloak_journal_path);

  let mut wm = WindowManager::new(&mut config, dispatcher.clone())?;

  #[cfg(target_os = "windows")]
  let (move_finished_tx, mut move_finished_rx) =
    tokio::sync::mpsc::unbounded_channel();
  #[cfg(target_os = "windows")]
  wm.state.animations.set_move_finished_tx(move_finished_tx);

  #[cfg(target_os = "windows")]
  let mut border_manager = if config.value.borders.enabled {
    match wm_platform::BorderManager::start(config.value.borders.clone()) {
      Ok(manager) => Some(manager),
      Err(err) => {
        tracing::warn!("Failed to start native borders: {err}");
        None
      }
    }
  } else {
    None
  };

  let mut ipc_server = IpcServer::start().await?;

  // On Windows, start watcher process for restoring hidden windows on
  // crash. macOS' hidden windows are always accessible.
  #[cfg(target_os = "windows")]
  if let Err(err) = start_watcher_process() {
    tracing::warn!(
      "Failed to start watcher process: {err}{}",
      cfg!(debug_assertions)
        .then_some(".\n Run `cargo build -p wm-watcher` to build it.")
        .unwrap_or_default()
    );
  }

  // On macOS, update the current process' PATH variable so that
  // `shell-exec` can resolve programs defined in the shell's PATH. Skip if
  // running via a terminal.
  #[cfg(target_os = "macos")]
  if !std::io::stdin().is_terminal() {
    update_path_env();
  }

  // Start listening for platform events after populating initial state.
  let mut window_listener = WindowListener::new(dispatcher)?;
  let mut display_listener = DisplayListener::new(dispatcher)?;
  let mut mouse_listener = MouseListener::new(
    if config.value.general.focus_follows_cursor {
      &[MouseEventKind::Move, MouseEventKind::LeftButtonUp]
    } else {
      &[MouseEventKind::LeftButtonUp]
    },
    dispatcher,
  )?;
  let mut keybinding_listener = KeybindingListener::new(
    &config
      .active_keybinding_configs(&[], false)
      .flat_map(|kb| kb.bindings)
      .collect::<Vec<_>>(),
    dispatcher,
  )?;

  // Run user's startup commands, resolving companion bar commands in
  // priority order: ZeFork -> Zebar -> none.
  let startup_commands =
    crate::user_config::resolve_companion_bar_commands(
      &config.value.general.startup_commands,
      crate::user_config::detect_companion_bar().as_ref(),
    );
  if let Err(err) =
    wm.process_commands(&startup_commands, None, &mut config)
  {
    tracing::error!("{:?}", err);
    dispatcher.show_error_dialog("Non-fatal error", &err.to_string());
  }

  let mut grab_listener = GrabListener::new();
  grab_listener.configure(grab::settings(&config));
  grab_listener.arm(!wm.state.is_paused);
  if let Err(err) =
    grab::sync_listener(&grab_listener, &mut wm.state, &config)
  {
    tracing::warn!("Failed to sync grab listener: {err:?}");
  }

  // Create an interval for periodically cleaning up invalid windows.
  let mut cleanup_interval = tokio::time::interval(Duration::from_secs(5));
  cleanup_interval
    .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

  loop {
    let res = tokio::select! {
      _ = signal::ctrl_c() => {
        tracing::info!("Received SIGINT signal.");
        break;
      },
      Some(()) = wm.exit_rx.recv() => {
        tracing::info!("Exiting through WM command.");
        break;
      },
      Some(()) = tray.exit_rx.recv() => {
        tracing::info!("Exiting through system tray.");
        break;
      },
      Some(event) = mouse_listener.next_event() => {
        tracing::debug!("Received mouse event: {:?}", event);
        wm.process_event(PlatformEvent::Mouse(event), &mut config)
      },
      Some(event) = grab_listener.next_event() => {
        tracing::debug!("Received grab event: {:?}", event);
        let res = grab::handle_grab_event(
          event,
          &grab_listener,
          &mut wm.state,
          &config,
        );
        if res.is_ok()
          && !wm.state.is_paused
          && wm.state.pending_sync.has_changes()
        {
          crate::commands::general::platform_sync(&mut wm.state, &config)
        } else {
          res
        }
      },
      Some(event) = window_listener.next_event() => {
        tracing::debug!("Received window event: {:?}", event);
        wm.process_event(PlatformEvent::Window(event), &mut config)
      },
      #[cfg(target_os = "windows")]
      Some(window_id) = move_finished_rx.recv() => {
        wm.handle_move_animation_finished(window_id, &config)
      },
      Some(()) = display_listener.next_event() => {
        tracing::debug!("Received display settings changed event.");
        wm.process_event(PlatformEvent::DisplaySettingsChanged, &mut config)
      },
      Some(event) = keybinding_listener.next_event() => {
        tracing::debug!("Received keyboard event: {:?}", event);
        wm.process_event(PlatformEvent::Keybinding(event), &mut config)
      }
      _ = cleanup_interval.tick() => {
        if wm.state.is_paused {
          Ok(())
        } else {
          wm.state.cleanup_invalid_windows()
        }
      },
      Some((
        message,
        response_tx,
        disconnection_tx
      )) = ipc_server.message_rx.recv() => {
        tracing::info!("Received IPC message: {:?}", message);

        if let Err(err) = ipc_server.process_message(
          message,
          &response_tx,
          &disconnection_tx,
          &mut wm,
          &mut config,
        ) {
          tracing::error!("{:?}", err);
        }

        Ok(())
      },
      Some(wm_event) = wm.event_rx.recv() => {
        tracing::debug!("Received WM event: {:?}", wm_event);

        // Disable mouse listener when the WM is paused.
        if let WmEvent::PauseChanged { is_paused } = wm_event {
          let _ = mouse_listener.enable(!is_paused);
          grab_listener.arm(!is_paused);
        }

        if matches!(wm_event, WmEvent::UserConfigChanged { .. }) {
          grab_listener.configure(grab::settings(&config));
          #[cfg(target_os = "windows")]
          match (&mut border_manager, config.value.borders.enabled) {
            (Some(manager), true) => {
              if let Err(err) =
                manager.reload(config.value.borders.clone())
              {
                tracing::warn!("Failed to reload native borders: {err}");
              }
            }
            (Some(manager), false) => {
              manager.stop();
              border_manager = None;
            }
            (None, true) => {
              match wm_platform::BorderManager::start(
                config.value.borders.clone(),
              ) {
                Ok(manager) => border_manager = Some(manager),
                Err(err) => {
                  tracing::warn!("Failed to start native borders: {err}");
                }
              }
            }
            (None, false) => {}
          }
        }

        // Update keybinding and mouse listeners on config changes.
        if matches!(
          wm_event,
          WmEvent::UserConfigChanged { .. }
            | WmEvent::BindingModesChanged { .. }
            | WmEvent::PauseChanged { .. }
        ) {
          keybinding_listener.update(
            &config
              .active_keybinding_configs(&wm.state.binding_modes, false)
              .flat_map(|kb| kb.bindings)
              .collect::<Vec<_>>(),
          );

          mouse_listener.set_enabled_events(
            if config.value.general.focus_follows_cursor {
              &[MouseEventKind::Move, MouseEventKind::LeftButtonUp]
            } else {
              &[MouseEventKind::LeftButtonUp]
            },
          )?;
        }

        if let Err(err) = ipc_server.process_event(wm_event) {
          tracing::error!("{:?}", err);
        }

        Ok(())
      },
      Some(()) = tray.config_reload_rx.recv() => {
        wm.process_commands(
          &vec![InvokeCommand::WmReloadConfig],
          None,
          &mut config,
        ).map(|_| ())
      },
    };

    if let Err(err) = res {
      tracing::error!("{:?}", err);
      dispatcher.show_error_dialog("Non-fatal error", &err.to_string());
    }

    if let Err(err) =
      grab::sync_listener(&grab_listener, &mut wm.state, &config)
    {
      tracing::warn!("Failed to sync grab listener: {err:?}");
    }
    if !wm.state.is_paused && wm.state.pending_sync.has_changes() {
      if let Err(err) =
        crate::commands::general::platform_sync(&mut wm.state, &config)
      {
        tracing::error!("{:?}", err);
        dispatcher.show_error_dialog("Non-fatal error", &err.to_string());
      }
    }
  }

  tracing::info!("Window manager shutting down.");
  #[cfg(target_os = "windows")]
  if let Some(mut manager) = border_manager.take() {
    manager.stop();
  }
  wm.cleanup(&mut config, &mut ipc_server);
  wm_platform::clear_cloak_journal();

  Ok(())
}

/// Resolves the default GlazeFork data/config directory.
///
/// Prefers `~/.glazefork`, falling back to legacy `~/.glzr/glazewm` when
/// it already exists and `~/.glazefork` does not.
fn default_data_dir() -> anyhow::Result<std::path::PathBuf> {
  let home_dir =
    home::home_dir().context("Unable to get home directory.")?;
  let preferred = home_dir.join(".glazefork");
  let legacy = home_dir.join(".glzr/glazewm");
  if !preferred.exists() && legacy.exists() {
    Ok(legacy)
  } else {
    Ok(preferred)
  }
}

/// Initialize logging with the specified verbosity level.
///
/// Error logs are saved to `<data_dir>/errors.log` (`~/.glazefork` or
/// legacy `~/.glzr/glazewm`).
fn setup_logging(verbosity: &Verbosity) -> anyhow::Result<()> {
  let error_log_dir = default_data_dir()?;

  let error_writer =
    tracing_appender::rolling::never(error_log_dir, "errors.log");

  let subscriber = tracing_subscriber::registry()
    .with(
      // Output to stdout with specified verbosity level.
      fmt::Layer::new()
        .with_writer(std::io::stdout.with_max_level(verbosity.level())),
    )
    .with(
      // Output to error log file.
      fmt::Layer::new()
        .with_writer(error_writer.with_max_level(Level::ERROR)),
    );

  tracing::subscriber::set_global_default(subscriber)?;

  tracing::info!(
    "Starting WM with log level {:?}.",
    verbosity.level().to_string()
  );

  Ok(())
}

/// Launches watcher binary (Windows-only). This is a separate process that
/// is responsible for restoring hidden windows in case the main WM process
/// crashes.
///
/// This assumes the watcher binary exists in the same directory as the
/// WM binary.
#[allow(unused)]
fn start_watcher_process() -> anyhow::Result<tokio::process::Child, Error>
{
  let watcher_path = env::current_exe()?
    .parent()
    .context("Failed to resolve path to the watcher process.")?
    .join("glazefork-watcher");

  Command::new(&watcher_path)
    .spawn()
    .context("Failed to start watcher process.")
}

/// Updates the current process' PATH by querying the login shell.
///
/// Apps launched outside a terminal (Spotlight, Finder, login items)
/// inherit a PATH that only contains `/usr/bin:/bin:/usr/sbin:/sbin`. This
/// causes `shell-exec` to fail for binaries that aren't in the system
/// PATH.
#[cfg(target_os = "macos")]
fn update_path_env() {
  let shell =
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());

  // Use `-l` and `-i` (login + interactive) so that both profile and rc
  // files are sourced.
  let path_var = match std::process::Command::new(&shell)
    .args(["-lic", "printf '%s' \"$PATH\""])
    .output()
  {
    Ok(output) if output.status.success() => {
      String::from_utf8(output.stdout)
        .ok()
        .filter(|path| !path.is_empty())
    }
    _ => None,
  };

  if let Some(path) = path_var {
    std::env::set_var("PATH", path);
  } else {
    tracing::warn!(
      "Failed to query login shell for PATH. Keeping existing PATH."
    );
  }
}
