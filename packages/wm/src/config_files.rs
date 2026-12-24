use std::{
  collections::HashMap,
  fs,
  path::{Path, PathBuf},
};

use anyhow::{bail, Context};
use serde_yaml::{Mapping, Value};
use wm_common::ParsedConfig;

/// Key of the main config file that lists the files read along with it.
const INCLUDE_KEY: &str = "include";

/// Key consumed externally by `auto_layout.py`, not by GlazeWM itself.
const WINDOW_LAYOUTS_KEY: &str = "window_layouts";

/// A config file's path and contents.
#[derive(Clone, Debug)]
pub struct ConfigFile {
  pub path: PathBuf,
  pub contents: String,
}

/// A user config read from one or more files.
#[derive(Debug)]
pub struct LoadedConfig {
  pub value: ParsedConfig,

  /// The main file's contents, or with `include`, the merged config as
  /// YAML.
  pub value_str: String,

  /// Dotted paths of the keys no setting reads, e.g. of settings since
  /// removed, which are ignored.
  pub unknown_keys: Vec<String>,
}

/// Reads the config at `main_path`, along with every file it lists under
/// `include`.
pub fn load(main_path: &Path) -> anyhow::Result<LoadedConfig> {
  let (files, documents) = read(main_path)?;
  let loaded = merge(&files, documents)?;
  if !loaded.unknown_keys.is_empty() {
    tracing::warn!(
      "Config keys ignored in {}: {}.",
      main_path.display(),
      loaded.unknown_keys.join(", ")
    );
  }

  Ok(loaded)
}

/// The config's files, the main one first, and each parsed.
fn read(
  main_path: &Path,
) -> anyhow::Result<(Vec<ConfigFile>, Vec<Mapping>)> {
  let main_file = read_file(main_path)?;
  let main_document = parse_document(&main_file)?;
  let include_paths = include_paths(&main_document, main_path)?;

  let mut files = vec![main_file];
  let mut documents = vec![main_document];
  for path in include_paths {
    let file = read_file(&path)?;
    documents.push(parse_document(&file)?);
    files.push(file);
  }

  Ok((files, documents))
}

/// [`merge`] for files not parsed yet.
#[cfg(test)]
pub fn combine(files: &[ConfigFile]) -> anyhow::Result<LoadedConfig> {
  let documents = files
    .iter()
    .map(parse_document)
    .collect::<anyhow::Result<Vec<_>>>()?;

  merge(files, documents)
}

/// Merges config files, parsed into `documents`, one each, into one
/// config. The first file is the main one, the only one that may set
/// `include`.
///
/// Sections are merged key by key, so one can be split across files. A
/// setting set in more than one file is an error naming both.
fn merge(
  files: &[ConfigFile],
  documents: Vec<Mapping>,
) -> anyhow::Result<LoadedConfig> {
  let main_dir = files
    .first()
    .context("No config file to read.")?
    .path
    .parent()
    .map_or_else(PathBuf::new, Path::to_path_buf);

  let mut merged = Mapping::new();
  let mut origins = HashMap::new();

  for (index, (file, mut document)) in
    files.iter().zip(documents).enumerate()
  {
    let name = display_name(&file.path, &main_dir);

    if document.remove(INCLUDE_KEY).is_some() && index != 0 {
      bail!(
        "`{INCLUDE_KEY}` is only read from the main config file, but \
         {name} sets it."
      );
    }

    merge_into(&mut merged, document, &name, "", &mut origins)?;
  }

  let mut unknown_keys = Vec::new();
  let mut note_unknown = |path: serde_ignored::Path| {
    let path = path.to_string();
    if path != INCLUDE_KEY
      && path != WINDOW_LAYOUTS_KEY
      && !path.starts_with("window_layouts.")
    {
      unknown_keys.push(path);
    }
  };

  // A lone file is parsed from its text, so that errors point at a line.
  let (value, value_str): (ParsedConfig, _) = if let [file] = files {
    let value = serde_ignored::deserialize(
      serde_yaml::Deserializer::from_str(&file.contents),
      &mut note_unknown,
    )
    .map_err(|err| {
      anyhow::anyhow!(
        "Invalid config in {}: {err}",
        display_name(&file.path, &main_dir)
      )
    })?;
    (value, file.contents.clone())
  } else {
    let value = serde_ignored::deserialize(
      Value::Mapping(merged.clone()),
      &mut note_unknown,
    )
    .map_err(|err| locate_error(files, &main_dir, &err))?;
    (value, serde_yaml::to_string(&merged)?)
  };

  let special_name = value.special_workspace.name.trim();
  if special_name.is_empty() {
    bail!("`special_workspace.name` cannot be empty.");
  }
  if value
    .workspaces
    .iter()
    .any(|workspace| workspace.name == special_name)
  {
    bail!(
      "`special_workspace.name` ('{special_name}') conflicts with a \
       configured workspace."
    );
  }

  if value.animations.refresh_rate == Some(0) {
    bail!("`animations.refresh_rate` must be greater than 0.");
  }

  Ok(LoadedConfig {
    value,
    value_str,
    unknown_keys,
  })
}

/// Paths listed under the main config's `include`, resolved against its
/// directory.
pub fn include_paths(
  main_document: &Mapping,
  main_path: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
  let Some(include) = main_document.get(INCLUDE_KEY) else {
    return Ok(Vec::new());
  };

  let entries = match include {
    Value::Null => return Ok(Vec::new()),
    Value::Sequence(entries) => entries,
    _ => bail!("`{INCLUDE_KEY}` must be a list of file paths."),
  };

  let main_dir = main_path.parent().unwrap_or_else(|| Path::new(""));
  let mut paths: Vec<PathBuf> = Vec::new();

  for entry in entries {
    let Value::String(entry) = entry else {
      bail!("`{INCLUDE_KEY}` must be a list of file paths.");
    };

    let path = main_dir.join(entry);

    if path == main_path {
      bail!("The main config file can't include itself.");
    }

    if paths.contains(&path) {
      bail!("`{entry}` is listed more than once under `{INCLUDE_KEY}`.");
    }

    paths.push(path);
  }

  Ok(paths)
}

fn read_file(path: &Path) -> anyhow::Result<ConfigFile> {
  let contents = fs::read_to_string(path).with_context(|| {
    format!("Unable to read config file {}.", path.display())
  })?;

  Ok(ConfigFile {
    path: path.to_path_buf(),
    contents,
  })
}

/// Parses a config file into its top-level mapping. An empty file is an
/// empty mapping.
pub fn parse_document(file: &ConfigFile) -> anyhow::Result<Mapping> {
  let value: Value =
    serde_yaml::from_str(&file.contents).with_context(|| {
      format!("Invalid YAML in {}.", file.path.display())
    })?;

  match value {
    Value::Mapping(mapping) => Ok(mapping),
    Value::Null => Ok(Mapping::new()),
    _ => bail!(
      "{} must contain config sections (e.g. `general:`).",
      file.path.display()
    ),
  }
}

/// Merges `source` into `target`, recording which file set each key.
fn merge_into(
  target: &mut Mapping,
  source: Mapping,
  file_name: &str,
  prefix: &str,
  origins: &mut HashMap<String, String>,
) -> anyhow::Result<()> {
  for (key, value) in source {
    let key_path = match &key {
      Value::String(key) if prefix.is_empty() => key.clone(),
      Value::String(key) => format!("{prefix}.{key}"),
      _ => bail!(
        "{file_name} has a key that isn't a string under `{prefix}`."
      ),
    };

    match (target.get_mut(&key), value) {
      (Some(Value::Mapping(existing)), Value::Mapping(incoming)) => {
        merge_into(existing, incoming, file_name, &key_path, origins)?;
      }
      (Some(_), _) => {
        let other = origin_of(&key_path, origins);
        bail!(
          "`{key_path}` is set in both {other} and {file_name}. Keep it in \
           one of them."
        );
      }
      (None, value) => {
        origins.insert(key_path, file_name.to_string());
        target.insert(key, value);
      }
    }
  }

  Ok(())
}

/// File that set `key_path`, or the closest of its parents that has one.
fn origin_of(key_path: &str, origins: &HashMap<String, String>) -> String {
  let mut path = key_path;

  loop {
    if let Some(file_name) = origins.get(path) {
      return file_name.clone();
    }

    match path.rfind('.') {
      Some(index) => path = &path[..index],
      None => return "another file".to_string(),
    }
  }
}

/// Attributes a failed parse of the merged config to the file at fault.
fn locate_error(
  files: &[ConfigFile],
  main_dir: &Path,
  merged_error: &serde_yaml::Error,
) -> anyhow::Error {
  for file in files {
    if let Err(err) = serde_yaml::from_str::<ParsedConfig>(&file.contents)
    {
      return anyhow::anyhow!(
        "Invalid config in {}: {err}",
        display_name(&file.path, main_dir)
      );
    }
  }

  anyhow::anyhow!("Invalid config: {merged_error}")
}

/// `path` relative to the main config's directory when inside it.
fn display_name(path: &Path, main_dir: &Path) -> String {
  path
    .strip_prefix(main_dir)
    .unwrap_or(path)
    .display()
    .to_string()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn file(name: &str, contents: &str) -> ConfigFile {
    ConfigFile {
      path: PathBuf::from("cfg").join(name),
      contents: contents.to_string(),
    }
  }

  #[test]
  fn combines_single_file_and_ignores_window_layouts() {
    let loaded = combine(&[file(
      "config.yaml",
      r"
include: []
general:
  focus_follows_cursor: true
  unknown_setting: 123
window_layouts:
  '1':
    direction: 'horizontal'
    rules: []
",
    )])
    .expect("combine");

    assert!(loaded.value.general.focus_follows_cursor);
    assert_eq!(
      loaded.unknown_keys,
      vec!["general.unknown_setting".to_string()]
    );
  }

  #[test]
  fn merges_sections_across_included_files() {
    let loaded = combine(&[
      file(
        "config.yaml",
        r"
include: ['extra.yaml']
general:
  focus_follows_cursor: true
",
      ),
      file(
        "extra.yaml",
        r"
general:
  toggle_workspace_on_refocus: true
gaps:
  inner_gap: '8px'
",
      ),
    ])
    .expect("combine");

    assert!(loaded.value.general.focus_follows_cursor);
    assert!(loaded.value.general.toggle_workspace_on_refocus);
    assert_eq!(loaded.unknown_keys, Vec::<String>::new());
  }

  #[test]
  fn rejects_duplicate_keys_naming_both_files() {
    let err = combine(&[
      file("config.yaml", "general:\n  focus_follows_cursor: true\n"),
      file("extra.yaml", "general:\n  focus_follows_cursor: false\n"),
    ])
    .expect_err("duplicate key should fail");

    let msg = err.to_string();
    assert!(msg.contains("general.focus_follows_cursor"));
    assert!(msg.contains("config.yaml"));
    assert!(msg.contains("extra.yaml"));
  }

  #[test]
  fn rejects_include_in_included_file() {
    let err = combine(&[
      file("config.yaml", "include: ['extra.yaml']\n"),
      file("extra.yaml", "include: ['nested.yaml']\n"),
    ])
    .expect_err("nested include should fail");

    assert!(err.to_string().contains("only read from the main config"));
  }

  #[test]
  fn include_paths_rejects_self_and_duplicates() {
    let main_path = Path::new("cfg/config.yaml");
    let self_doc: Mapping =
      serde_yaml::from_str("include: ['config.yaml']").unwrap();
    assert!(include_paths(&self_doc, main_path).is_err());

    let dup_doc: Mapping =
      serde_yaml::from_str("include: ['a.yaml', 'a.yaml']").unwrap();
    assert!(include_paths(&dup_doc, main_path).is_err());
  }

  #[test]
  fn merged_config_reports_unknown_keys_and_allows_window_layouts() {
    let loaded = combine(&[
      file(
        "config.yaml",
        r"
include: ['extra.yaml']
window_layouts:
  '1':
    direction: 'horizontal'
    rules: []
",
      ),
      file("extra.yaml", "general:\n  bogus_option: true\n"),
    ])
    .expect("combine");

    assert_eq!(
      loaded.unknown_keys,
      vec!["general.bogus_option".to_string()]
    );
  }

  #[test]
  fn rejects_zero_animation_refresh_rate() {
    let err =
      combine(&[file("config.yaml", "animations:\n  refresh_rate: 0\n")])
        .expect_err("zero refresh_rate should fail");

    assert!(err.to_string().contains("animations.refresh_rate"));
  }
}
