use std::{collections::HashMap, env, fs, path::PathBuf};

use anyhow::{Context, Result};
use wm_common::{
  InvokeCommand, KeybindingConfig, MatchType, ParsedConfig,
  WindowMatchConfig, WindowRuleConfig, WindowRuleEvent, WorkspaceConfig,
};

use crate::{
  models::{Monitor, WindowContainer, Workspace},
  traits::{CommonGetters, WindowGetters},
};

/// Resource string for the sample config file.
const SAMPLE_CONFIG: &str =
  include_str!("../../../resources/assets/sample-config.yaml");

/// Companion status bar options, checked in launch priority order:
/// ZeFork -> Zebar -> none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionBar {
  ZeFork,
  Zebar,
}

impl CompanionBar {
  #[must_use]
  pub const fn command_name(self) -> &'static str {
    match self {
      Self::ZeFork => "zefork",
      Self::Zebar => "zebar",
    }
  }

  #[must_use]
  pub const fn exe_name(self) -> &'static str {
    match self {
      Self::ZeFork => "zefork.exe",
      Self::Zebar => "zebar.exe",
    }
  }
}

/// Detected companion bar and the command string to launch it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedCompanionBar {
  pub kind: CompanionBar,
  pub launch_command: String,
}

const ZEFORK_STARTUP_LINE: &str =
  "  startup_commands: ['shell-exec zefork']";
const ZEFORK_SHUTDOWN_LINE: &str =
  "  shutdown_commands: ['shell-exec taskkill /IM zefork.exe /F']";
const ZEFORK_TOP_GAP_LINE: &str = "    top: '60px'";

/// Lines of the sample config replaced when neither ZeFork nor Zebar is
/// installed. The top gap leaves room for the status bar.
const NO_BAR_SAMPLE_LINES: [(&str, &str); 3] = [
  (ZEFORK_STARTUP_LINE, "  startup_commands: []"),
  (ZEFORK_SHUTDOWN_LINE, "  shutdown_commands: []"),
  (ZEFORK_TOP_GAP_LINE, "    top: '20px'"),
];

/// Lines of the sample config replaced when only legacy Zebar is
/// installed.
const ZEBAR_SAMPLE_LINES: [(&str, &str); 2] = [
  (
    ZEFORK_STARTUP_LINE,
    "  startup_commands: ['shell-exec zebar']",
  ),
  (
    ZEFORK_SHUTDOWN_LINE,
    "  shutdown_commands: ['shell-exec taskkill /IM zebar.exe /F']",
  ),
];

/// Detects the preferred available companion bar in strict order:
/// 1. ZeFork (`PATH` or default install path)
/// 2. Zebar (`PATH` or default install path)
/// 3. None
#[must_use]
pub fn detect_companion_bar() -> Option<DetectedCompanionBar> {
  let path_dirs: Vec<PathBuf> = env::var_os("PATH")
    .map_or_default(|paths| env::split_paths(&paths).collect());

  let (zefork_defaults, zebar_defaults) = if cfg!(target_os = "windows") {
    env::var_os("ProgramFiles").map_or_else(
      || (Vec::new(), Vec::new()),
      |pf| {
        let pf = PathBuf::from(pf);
        (
          vec![pf.join("ZeFork").join("zefork.exe")],
          vec![pf.join("glzr.io").join("Zebar").join("zebar.exe")],
        )
      },
    )
  } else {
    (
      vec![PathBuf::from("/Applications/ZeFork.app")],
      vec![PathBuf::from("/Applications/Zebar.app")],
    )
  };

  detect_companion_bar_from(&path_dirs, &zefork_defaults, &zebar_defaults)
}

fn detect_companion_bar_from(
  path_dirs: &[PathBuf],
  zefork_defaults: &[PathBuf],
  zebar_defaults: &[PathBuf],
) -> Option<DetectedCompanionBar> {
  for (kind, defaults) in [
    (CompanionBar::ZeFork, zefork_defaults),
    (CompanionBar::Zebar, zebar_defaults),
  ] {
    let exe_name = if cfg!(target_os = "windows") {
      kind.exe_name()
    } else {
      kind.command_name()
    };

    if path_dirs.iter().any(|dir| dir.join(exe_name).is_file()) {
      return Some(DetectedCompanionBar {
        kind,
        launch_command: kind.command_name().to_string(),
      });
    }

    if let Some(default_path) = defaults.iter().find(|path| path.exists())
    {
      let launch_command = if cfg!(target_os = "windows") {
        default_path.display().to_string()
      } else {
        kind.command_name().to_string()
      };
      return Some(DetectedCompanionBar {
        kind,
        launch_command,
      });
    }
  }

  None
}

fn is_companion_bar_launch(command: &[String]) -> bool {
  command.len() == 1
    && matches!(
      command[0].to_ascii_lowercase().as_str(),
      "zefork" | "zefork.exe" | "zebar" | "zebar.exe"
    )
}

fn is_companion_bar_taskkill(command: &[String]) -> bool {
  command.len() == 4
    && command[0].eq_ignore_ascii_case("taskkill")
    && command[1].eq_ignore_ascii_case("/im")
    && (command[2].eq_ignore_ascii_case("zefork.exe")
      || command[2].eq_ignore_ascii_case("zebar.exe"))
    && command[3].eq_ignore_ascii_case("/f")
}

/// Rewrites bare companion-bar launch and `taskkill` commands to match
/// the preferred available bar (`ZeFork` -> `Zebar` -> dropped when none
/// is installed). Leaves all other commands untouched.
#[must_use]
pub fn resolve_companion_bar_commands(
  commands: &[InvokeCommand],
  detected: Option<&DetectedCompanionBar>,
) -> Vec<InvokeCommand> {
  commands
    .iter()
    .filter_map(|cmd| match cmd {
      InvokeCommand::ShellExec {
        hide_window,
        command,
      } if is_companion_bar_launch(command) => {
        detected.map(|bar| InvokeCommand::ShellExec {
          hide_window: *hide_window,
          command: vec![bar.launch_command.clone()],
        })
      }
      InvokeCommand::ShellExec {
        hide_window,
        command,
      } if is_companion_bar_taskkill(command) => {
        detected.map(|bar| InvokeCommand::ShellExec {
          hide_window: *hide_window,
          command: vec![
            "taskkill".to_string(),
            "/IM".to_string(),
            bar.kind.exe_name().to_string(),
            "/F".to_string(),
          ],
        })
      }
      _ => Some(cmd.clone()),
    })
    .collect()
}

#[derive(Debug)]
pub struct UserConfig {
  /// Path to the user config file.
  pub path: PathBuf,

  /// Parsed user config value.
  pub value: ParsedConfig,

  /// Unparsed user config string.
  pub value_str: String,

  /// Hashmap of window rule event types (e.g. `WindowRuleEvent::Manage`)
  /// and the corresponding window rules of that type.
  window_rules_by_event: HashMap<WindowRuleEvent, Vec<WindowRuleConfig>>,
}

impl UserConfig {
  /// Creates a `UserConfig` from a parsed config in tests.
  #[cfg(test)]
  pub fn from_parsed_for_test(value: ParsedConfig) -> Self {
    let window_rules_by_event = Self::window_rules_by_event(&value);
    Self {
      path: PathBuf::from("test-config.yaml"),
      value,
      value_str: String::new(),
      window_rules_by_event,
    }
  }

  /// Creates an instance of `UserConfig`. Reads and validates the user
  /// config from the given path.
  ///
  /// Creates a new config file from sample if it doesn't exist.
  pub fn new(config_path: Option<PathBuf>) -> anyhow::Result<Self> {
    let home_dir =
      home::home_dir().context("Unable to get home directory.")?;
    let preferred_config = home_dir.join(".glazefork/config.yaml");
    let legacy_config = home_dir.join(".glzr/glazewm/config.yaml");
    let default_config_path =
      if !preferred_config.exists() && legacy_config.exists() {
        legacy_config
      } else {
        preferred_config
      };

    let config_path = config_path
      .or_else(|| {
        env::var("GLAZEFORK_CONFIG_PATH")
          .or_else(|_| env::var("GLAZEWM_CONFIG_PATH"))
          .ok()
          .map(PathBuf::from)
      })
      .unwrap_or(default_config_path);

    let (config_value, config_str) = Self::read(&config_path)?;

    let window_rules_by_event = Self::window_rules_by_event(&config_value);

    Ok(Self {
      path: config_path,
      value: config_value,
      value_str: config_str,
      window_rules_by_event,
    })
  }

  /// Reads and validates the user config from the given path.
  ///
  /// Creates a new config file from sample if it doesn't exist.
  fn read(
    config_path: &PathBuf,
  ) -> anyhow::Result<(ParsedConfig, String)> {
    if !config_path.exists() {
      Self::create_sample(config_path)?;
    }

    let loaded = crate::config_files::load(config_path)?;
    Ok((loaded.value, loaded.value_str))
  }

  /// Initializes a new config file from the sample config resource.
  fn create_sample(config_path: &PathBuf) -> Result<()> {
    let parent_dir =
      config_path.parent().context("Invalid config path.")?;

    fs::create_dir_all(parent_dir).with_context(|| {
      format!("Unable to create directory {}.", config_path.display())
    })?;

    let sample_config =
      Self::sample_config(detect_companion_bar().map(|bar| bar.kind));

    fs::write(config_path, sample_config).with_context(|| {
      format!("Unable to write to {}.", config_path.display())
    })?;

    Ok(())
  }

  /// Gets the sample config tailored to the highest-priority available
  /// companion bar (`ZeFork` -> `Zebar` -> none).
  ///
  /// Companion bars are opt-in installs, so none should be launched (or
  /// have space reserved for it) unless available.
  fn sample_config(companion_bar: Option<CompanionBar>) -> String {
    match companion_bar {
      Some(CompanionBar::ZeFork) => SAMPLE_CONFIG.to_string(),
      Some(CompanionBar::Zebar) => ZEBAR_SAMPLE_LINES.iter().fold(
        SAMPLE_CONFIG.to_string(),
        |config, (bar_line, replacement)| {
          config.replacen(bar_line, replacement, 1)
        },
      ),
      None => NO_BAR_SAMPLE_LINES.iter().fold(
        SAMPLE_CONFIG.to_string(),
        |config, (bar_line, replacement)| {
          config.replacen(bar_line, replacement, 1)
        },
      ),
    }
  }

  pub fn reload(&mut self) -> anyhow::Result<()> {
    let (config_value, config_str) = Self::read(&self.path)?;

    self.window_rules_by_event =
      Self::window_rules_by_event(&config_value);
    self.value = config_value;
    self.value_str = config_str;

    Ok(())
  }

  fn default_window_rules(
    config_value: &ParsedConfig,
  ) -> Vec<WindowRuleConfig> {
    let mut window_rules = Vec::new();

    let floating_defaults =
      &config_value.window_behavior.state_defaults.floating;

    // Default float rules.
    window_rules.push(WindowRuleConfig {
      commands: vec![InvokeCommand::SetFloating {
        centered: Some(floating_defaults.centered),
        shown_on_top: Some(floating_defaults.shown_on_top),
        x_pos: None,
        y_pos: None,
        width: None,
        height: None,
      }],
      match_window: vec![
        WindowMatchConfig {
          window_class: Some(MatchType::Equals { equals:
          // W10/W11 system dialog shown when moving and deleting files.
          "OperationStatusWindow".to_string(),
        }),
          ..WindowMatchConfig::default()
        },
        WindowMatchConfig {
          window_class: Some(MatchType::Equals { equals:
          // W10/W11 system dialogs (e.g. File Explorer save/open dialog).
          "#32770".to_string(),
        }),
          ..WindowMatchConfig::default()
        },
      ],
      on: vec![WindowRuleEvent::Manage],
      run_once: true,
    });

    // Default ignore rules.
    window_rules.push(WindowRuleConfig {
      commands: vec![InvokeCommand::Ignore],
      match_window: vec![
        WindowMatchConfig {
          window_process: Some(MatchType::Equals {
            equals: "SearchApp".to_string(),
          }),
          ..WindowMatchConfig::default()
        },
        WindowMatchConfig {
          window_process: Some(MatchType::Equals {
            equals: "SearchHost".to_string(),
          }),
          ..WindowMatchConfig::default()
        },
        WindowMatchConfig {
          window_process: Some(MatchType::Equals {
            equals: "ShellExperienceHost".to_string(),
          }),
          ..WindowMatchConfig::default()
        },
        WindowMatchConfig {
          window_process: Some(MatchType::Equals {
            // W10/11 start menu.
            equals: "StartMenuExperienceHost".to_string(),
          }),
          ..WindowMatchConfig::default()
        },
        WindowMatchConfig {
          window_process: Some(MatchType::Equals {
            // W10/11 screen snipping tool.
            equals: "ScreenClippingHost".to_string(),
          }),
          ..WindowMatchConfig::default()
        },
        WindowMatchConfig {
          window_process: Some(MatchType::Equals {
            // W11 lock screen.
            equals: "LockApp".to_string(),
          }),
          ..WindowMatchConfig::default()
        },
      ],
      on: vec![WindowRuleEvent::Manage],
      run_once: true,
    });

    window_rules
  }

  fn window_rules_by_event(
    config_value: &ParsedConfig,
  ) -> HashMap<WindowRuleEvent, Vec<WindowRuleConfig>> {
    let mut window_rules_by_event = HashMap::new();

    // Combine user-defined window rules with the default ones.
    let default_window_rules = Self::default_window_rules(config_value);
    let all_window_rules = config_value
      .window_rules
      .iter()
      .chain(default_window_rules.iter());

    for window_rule in all_window_rules {
      for event_type in &window_rule.on {
        window_rules_by_event
          .entry(event_type.clone())
          .or_insert_with(Vec::new)
          .push(window_rule.clone());
      }
    }

    window_rules_by_event
  }

  /// Window rules that should be applied to the window when the given
  /// event occurs.
  pub fn pending_window_rules(
    &self,
    window: &WindowContainer,
    event: &WindowRuleEvent,
  ) -> Vec<WindowRuleConfig> {
    let window_title = window.native_properties().title;
    #[cfg(target_os = "windows")]
    let window_class = window.native_properties().class_name;
    let window_process = window.native_properties().process_name;

    let pending_window_rules = self
      .window_rules_by_event
      .get(event)
      .unwrap_or(&Vec::new())
      .iter()
      .filter(|rule| {
        // Skip if window has already ran the rule.
        if window.done_window_rules().contains(rule) {
          return false;
        }

        // Check if the window matches the rule.
        rule.match_window.iter().any(|match_config| {
          let is_process_match = match_config
            .window_process
            .as_ref()
            .is_none_or(|match_type| {
              // TODO: Temp fix for matching ZeFork/Zebar on both
              // platforms with the same process name. Consider using
              // lowercase for every `equals` match type.
              if window_process == "ZeFork" {
                match_type.is_match("ZeFork")
                  || match_type.is_match("zefork")
              } else if window_process == "Zebar" {
                match_type.is_match("Zebar")
                  || match_type.is_match("zebar")
              } else {
                match_type.is_match(&window_process)
              }
            });

          let is_class_match = {
            #[cfg(target_os = "windows")]
            {
              match_config.window_class.as_ref().is_none_or(|match_type| {
                match_type.is_match(&window_class)
              })
            }
            #[cfg(not(target_os = "windows"))]
            {
              match_config.window_class.is_none()
            }
          };

          let is_title_match = match_config
            .window_title
            .as_ref()
            .is_none_or(|match_type| match_type.is_match(&window_title));

          is_process_match && is_class_match && is_title_match
        })
      })
      .cloned()
      .collect::<Vec<_>>();

    pending_window_rules
  }

  pub fn inactive_workspace_configs(
    &self,
    active_workspaces: &[Workspace],
  ) -> Vec<&WorkspaceConfig> {
    self
      .value
      .workspaces
      .iter()
      .filter(|config| {
        !active_workspaces
          .iter()
          .any(|workspace| workspace.config().name == config.name)
      })
      .collect()
  }

  pub fn workspace_config_for_monitor(
    &self,
    monitor: &Monitor,
    active_workspaces: &[Workspace],
  ) -> Option<&WorkspaceConfig> {
    let inactive_configs =
      self.inactive_workspace_configs(active_workspaces);

    inactive_configs.into_iter().find(|&config| {
      config
        .bind_to_monitor
        .as_ref()
        .is_some_and(|monitor_index| {
          monitor.index() == *monitor_index as usize
        })
    })
  }

  /// Gets the first inactive workspace config, prioritizing configs that
  /// don't have a monitor binding.
  pub fn next_inactive_workspace_config(
    &self,
    active_workspaces: &[Workspace],
  ) -> Option<&WorkspaceConfig> {
    let inactive_configs =
      self.inactive_workspace_configs(active_workspaces);

    inactive_configs
      .iter()
      .find(|config| config.bind_to_monitor.is_none())
      .or(inactive_configs.first())
      .copied()
  }

  pub fn workspace_config_index(
    &self,
    workspace_name: &str,
  ) -> Option<usize> {
    self
      .value
      .workspaces
      .iter()
      .position(|config| config.name == workspace_name)
  }

  pub fn sort_workspaces(&self, workspaces: &mut [Workspace]) {
    workspaces.sort_by_key(|workspace| {
      if workspace.is_special() {
        return (3u8, 0, 0u64, String::new());
      }
      let name = workspace.config().name;
      match self.workspace_config_index(&name) {
        Some(index) => (0u8, index, 0u64, String::new()),
        None => match name.parse::<u64>() {
          Ok(num) => (1u8, 0, num, String::new()),
          Err(_) => (2u8, 0, 0, name),
        },
      }
    });
  }

  /// Synthesizes the `WorkspaceConfig` for the configured special
  /// scratchpad workspace.
  #[must_use]
  pub fn special_workspace_config(&self) -> WorkspaceConfig {
    WorkspaceConfig {
      name: self.value.special_workspace.name.clone(),
      display_name: self.value.special_workspace.display_name.clone(),
      bind_to_monitor: None,
      keep_alive: false,
      tiling_layout: self.value.special_workspace.tiling_layout.clone(),
    }
  }

  /// Synthesizes a non-persistent config for a dynamic workspace.
  #[must_use]
  pub fn dynamic_workspace_config(&self, name: &str) -> WorkspaceConfig {
    let _ = self;
    WorkspaceConfig {
      name: name.to_string(),
      display_name: None,
      bind_to_monitor: None,
      keep_alive: false,
      tiling_layout: None,
    }
  }

  /// Returns the lowest unused positive integer name not in configured or
  /// active workspaces.
  #[must_use]
  pub fn next_dynamic_workspace_name(
    &self,
    active_workspaces: &[Workspace],
  ) -> String {
    #[allow(clippy::maybe_infinite_iter)]
    (1u64..)
      .map(|n| n.to_string())
      .find(|candidate| {
        !self.value.workspaces.iter().any(|c| c.name == *candidate)
          && !active_workspaces
            .iter()
            .any(|ws| ws.config().name == *candidate)
      })
      .expect("unbounded range always yields an unused name")
  }

  /// Keybinding configs that should be active for the current binding mode
  /// and pause state.
  ///
  /// When paused, only the configs with `InvokeCommand::WmTogglePause` are
  /// returned so that unpausing remains possible.
  pub fn active_keybinding_configs(
    &self,
    binding_modes: &[wm_common::BindingModeConfig],
    is_paused: bool,
  ) -> impl Iterator<Item = KeybindingConfig> {
    let source_configs = if let Some(first_mode) = binding_modes.first() {
      &first_mode.keybindings
    } else {
      &self.value.keybindings
    }
    .clone();

    source_configs.into_iter().filter(move |kb| {
      if is_paused {
        kb.commands
          .contains(&wm_common::InvokeCommand::WmTogglePause)
      } else {
        true
      }
    })
  }
}

#[cfg(test)]
mod tests {
  use std::fs;

  use wm_common::{InvokeCommand, ParsedConfig};

  use super::{
    detect_companion_bar_from, resolve_companion_bar_commands,
    CompanionBar, DetectedCompanionBar, UserConfig, NO_BAR_SAMPLE_LINES,
    SAMPLE_CONFIG, ZEBAR_SAMPLE_LINES,
  };

  #[test]
  fn sample_config_has_each_zefork_line_once() {
    for (bar_line, _) in NO_BAR_SAMPLE_LINES {
      assert_eq!(SAMPLE_CONFIG.matches(bar_line).count(), 1, "{bar_line}");
    }
    for (bar_line, _) in ZEBAR_SAMPLE_LINES {
      assert_eq!(SAMPLE_CONFIG.matches(bar_line).count(), 1, "{bar_line}");
    }
  }

  #[test]
  fn sample_config_without_companion_bar_is_valid() {
    let config = UserConfig::sample_config(None);

    assert!(config.contains("startup_commands: []"));
    assert!(config.contains("shutdown_commands: []"));
    assert!(!config.contains("top: '60px'"));
    assert!(serde_yaml::from_str::<ParsedConfig>(&config).is_ok());
  }

  #[test]
  fn sample_config_with_zefork_is_unchanged() {
    assert_eq!(
      UserConfig::sample_config(Some(CompanionBar::ZeFork)),
      SAMPLE_CONFIG
    );
  }

  #[test]
  fn sample_config_with_zebar_uses_zebar_and_keeps_top_gap() {
    let config = UserConfig::sample_config(Some(CompanionBar::Zebar));

    assert!(config.contains("startup_commands: ['shell-exec zebar']"));
    assert!(config.contains(
      "shutdown_commands: ['shell-exec taskkill /IM zebar.exe /F']"
    ));
    assert!(config.contains("top: '60px'"));
    assert!(serde_yaml::from_str::<ParsedConfig>(&config).is_ok());
  }

  #[test]
  fn detect_companion_bar_prioritizes_zefork_over_zebar_even_off_path() {
    let root = std::env::temp_dir()
      .join(format!("glazefork-bar-detect-{}", uuid::Uuid::new_v4()));
    let path_dir = root.join("path");
    let zefork_dir = root.join("ZeFork");
    let zebar_dir = root.join("Zebar");
    fs::create_dir_all(&path_dir).unwrap();
    fs::create_dir_all(&zefork_dir).unwrap();
    fs::create_dir_all(&zebar_dir).unwrap();

    let exe_zefork = if cfg!(target_os = "windows") {
      "zefork.exe"
    } else {
      "zefork"
    };
    let exe_zebar = if cfg!(target_os = "windows") {
      "zebar.exe"
    } else {
      "zebar"
    };

    let default_zefork = zefork_dir.join(exe_zefork);
    let default_zebar = zebar_dir.join(exe_zebar);
    let path_zebar = path_dir.join(exe_zebar);

    // Neither installed -> None.
    assert_eq!(
      detect_companion_bar_from(
        std::slice::from_ref(&path_dir),
        std::slice::from_ref(&default_zefork),
        std::slice::from_ref(&default_zebar),
      ),
      None
    );

    // Only Zebar installed (on PATH) -> Zebar.
    fs::write(&path_zebar, b"").unwrap();
    assert_eq!(
      detect_companion_bar_from(
        std::slice::from_ref(&path_dir),
        std::slice::from_ref(&default_zefork),
        std::slice::from_ref(&default_zebar),
      ),
      Some(DetectedCompanionBar {
        kind: CompanionBar::Zebar,
        launch_command: "zebar".to_string(),
      })
    );

    // ZeFork installed only in default dir while Zebar is on PATH ->
    // ZeFork wins.
    fs::write(&default_zefork, b"").unwrap();
    let expected_launch = if cfg!(target_os = "windows") {
      default_zefork.display().to_string()
    } else {
      "zefork".to_string()
    };
    assert_eq!(
      detect_companion_bar_from(
        std::slice::from_ref(&path_dir),
        std::slice::from_ref(&default_zefork),
        std::slice::from_ref(&default_zebar),
      ),
      Some(DetectedCompanionBar {
        kind: CompanionBar::ZeFork,
        launch_command: expected_launch,
      })
    );

    let _ = fs::remove_dir_all(root);
  }

  #[test]
  fn resolve_companion_bar_commands_follows_priority_order() {
    let launch_zefork = InvokeCommand::ShellExec {
      hide_window: false,
      command: vec!["zefork".to_string()],
    };
    let launch_zebar = InvokeCommand::ShellExec {
      hide_window: false,
      command: vec!["zebar".to_string()],
    };
    let kill_zefork = InvokeCommand::ShellExec {
      hide_window: false,
      command: vec![
        "taskkill".to_string(),
        "/IM".to_string(),
        "zefork.exe".to_string(),
        "/F".to_string(),
      ],
    };
    let kill_zebar = InvokeCommand::ShellExec {
      hide_window: false,
      command: vec![
        "taskkill".to_string(),
        "/IM".to_string(),
        "zebar.exe".to_string(),
        "/F".to_string(),
      ],
    };
    let custom = InvokeCommand::ShellExec {
      hide_window: true,
      command: vec!["pythonw.exe".to_string(), "script.py".to_string()],
    };

    let zefork = DetectedCompanionBar {
      kind: CompanionBar::ZeFork,
      launch_command: "zefork".to_string(),
    };
    let zebar = DetectedCompanionBar {
      kind: CompanionBar::Zebar,
      launch_command: r"C:\Program Files\glzr.io\Zebar\zebar.exe"
        .to_string(),
    };

    // ZeFork preferred even when config references Zebar.
    assert_eq!(
      resolve_companion_bar_commands(
        &[launch_zebar.clone(), kill_zebar.clone(), custom.clone()],
        Some(&zefork),
      ),
      vec![launch_zefork.clone(), kill_zefork.clone(), custom.clone()]
    );

    // Falls back to Zebar when ZeFork is unavailable.
    assert_eq!(
      resolve_companion_bar_commands(
        &[launch_zefork.clone(), kill_zefork.clone(), custom.clone()],
        Some(&zebar),
      ),
      vec![
        InvokeCommand::ShellExec {
          hide_window: false,
          command: vec![zebar.launch_command.clone()],
        },
        kill_zebar.clone(),
        custom.clone(),
      ]
    );

    // Drops bar launch/kill cleanly when neither is installed.
    assert_eq!(
      resolve_companion_bar_commands(
        &[launch_zefork, kill_zebar, custom.clone()],
        None,
      ),
      vec![custom]
    );
  }

  #[test]
  fn dynamic_workspace_names_skip_configured_and_active() {
    let mut config = UserConfig::from_parsed_for_test(
      serde_yaml::from_str::<ParsedConfig>(
        "workspaces:\n  - name: '1'\n  - name: '2'\n",
      )
      .unwrap(),
    );
    config.value.general.dynamic_workspaces = true;

    assert_eq!(config.next_dynamic_workspace_name(&[]), "3");

    let ws3 = crate::models::Workspace::mock()
      .name("3".to_string())
      .call();
    assert_eq!(config.next_dynamic_workspace_name(&[ws3]), "4");
  }

  #[test]
  fn sort_workspaces_orders_configured_then_numeric_dynamic() {
    let config = UserConfig::from_parsed_for_test(
      serde_yaml::from_str::<ParsedConfig>(
        "workspaces:\n  - name: '2'\n  - name: '1'\n",
      )
      .unwrap(),
    );
    let mut workspaces = vec![
      crate::models::Workspace::mock()
        .name("10".to_string())
        .call(),
      crate::models::Workspace::mock()
        .name("1".to_string())
        .call(),
      crate::models::Workspace::mock()
        .name("3".to_string())
        .call(),
      crate::models::Workspace::mock()
        .name("2".to_string())
        .call(),
      crate::models::Workspace::mock()
        .name("scratch".to_string())
        .call(),
    ];
    config.sort_workspaces(&mut workspaces);
    let names: Vec<_> =
      workspaces.iter().map(|w| w.config().name).collect();
    assert_eq!(names, vec!["2", "1", "3", "10", "scratch"]);
  }
}
