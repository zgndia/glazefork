//! Crash-recovery journal of the windows currently cloaked by the WM.
//!
//! Cloaked windows stay invisible if the WM and its watcher process are
//! both killed. The journal persists the cloaked set to a small JSON file,
//! so that the next WM start can uncloak exactly those windows (and no
//! others).
//!
//! This module is platform-agnostic; the Win32 glue lives in
//! `platform_impl::windows::cloak_guard`.

use std::{
  collections::BTreeMap,
  fs, io,
  path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// A window recorded as cloaked by the WM.
///
/// The process ID guards against a recycled window handle (e.g. after a
/// reboot) being mistaken for the original window.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CloakedEntry {
  pub hwnd: isize,
  pub pid: u32,
}

/// In-memory set of cloaked windows, mirrored to `path` on every change.
#[derive(Debug)]
pub struct CloakJournal {
  path: PathBuf,
  entries: BTreeMap<isize, u32>,
}

impl CloakJournal {
  /// Creates an empty journal. Existing file contents are left untouched
  /// until the first change (recover them with [`recover`] first).
  #[must_use]
  pub fn new(path: PathBuf) -> Self {
    Self {
      path,
      entries: BTreeMap::new(),
    }
  }

  /// Records `hwnd` as cloaked (owned by process `pid`) or uncloaked.
  ///
  /// Only touches the disk when the set actually changes.
  pub fn record(
    &mut self,
    hwnd: isize,
    pid: u32,
    cloaked: bool,
  ) -> io::Result<()> {
    let changed = if cloaked {
      self.entries.insert(hwnd, pid) != Some(pid)
    } else {
      self.entries.remove(&hwnd).is_some()
    };

    if changed {
      self.persist()?;
    }

    Ok(())
  }

  /// Drops entries for which `keep` returns `false` (e.g. destroyed
  /// windows). Does not write by itself.
  pub fn prune(&mut self, keep: impl Fn(isize) -> bool) {
    self.entries.retain(|hwnd, _| keep(*hwnd));
  }

  /// Empties the journal and removes its file.
  pub fn clear(&mut self) -> io::Result<()> {
    self.entries.clear();
    self.persist()
  }

  #[must_use]
  pub fn entries(&self) -> Vec<CloakedEntry> {
    self
      .entries
      .iter()
      .map(|(&hwnd, &pid)| CloakedEntry { hwnd, pid })
      .collect()
  }

  /// Writes the journal atomically (temp file + rename), or removes the
  /// file when empty.
  pub fn persist(&self) -> io::Result<()> {
    if self.entries.is_empty() {
      return remove_if_exists(&self.path);
    }

    if let Some(dir) = self.path.parent() {
      fs::create_dir_all(dir)?;
    }

    let json = serde_json::to_string(&self.entries())
      .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    let tmp = self.path.with_extension("json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &self.path)
  }
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
  match fs::remove_file(path) {
    Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
    _ => Ok(()),
  }
}

/// Reads the journal file. A missing or corrupt file yields no entries.
#[must_use]
pub fn read_entries(path: &Path) -> Vec<CloakedEntry> {
  fs::read_to_string(path)
    .ok()
    .and_then(|json| serde_json::from_str(&json).ok())
    .unwrap_or_default()
}

/// Restores the windows left cloaked by a previous, crashed WM run.
///
/// Only windows recorded in the file at `path` are considered. For each
/// one for which `is_stranded` returns `true`, `restore` is called. The
/// file is removed afterwards, whether or not anything was restored.
///
/// Returns the number of windows restored.
pub fn recover(
  path: &Path,
  is_stranded: impl Fn(&CloakedEntry) -> bool,
  mut restore: impl FnMut(&CloakedEntry),
) -> usize {
  let mut restored = 0;

  for entry in read_entries(path) {
    if is_stranded(&entry) {
      restore(&entry);
      restored += 1;
    }
  }

  if let Err(err) = remove_if_exists(path) {
    tracing::warn!("Failed to clear cloak journal: {err}");
  }

  restored
}

#[cfg(test)]
mod tests {
  use std::{cell::RefCell, fs, path::PathBuf};

  use super::{read_entries, recover, CloakJournal, CloakedEntry};

  fn temp_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
      .join(format!("glazewm-cloak-journal-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir.join(name)
  }

  #[test]
  fn journal_records_and_removes_entries_on_disk() {
    let path = temp_path("record.json");
    let _ = fs::remove_file(&path);
    let mut journal = CloakJournal::new(path.clone());

    journal.record(10, 100, true).unwrap();
    journal.record(20, 200, true).unwrap();
    assert_eq!(
      read_entries(&path),
      vec![
        CloakedEntry { hwnd: 10, pid: 100 },
        CloakedEntry { hwnd: 20, pid: 200 },
      ]
    );

    journal.record(10, 100, false).unwrap();
    assert_eq!(
      read_entries(&path),
      vec![CloakedEntry { hwnd: 20, pid: 200 }]
    );

    // Uncloaking a window that was never recorded changes nothing.
    journal.record(99, 1, false).unwrap();
    assert_eq!(read_entries(&path).len(), 1);

    journal.record(20, 200, false).unwrap();
    assert!(!path.exists(), "empty journal removes its file");
  }

  #[test]
  fn journal_clear_removes_file() {
    let path = temp_path("clear.json");
    let mut journal = CloakJournal::new(path.clone());
    journal.record(1, 1, true).unwrap();
    assert!(path.exists());

    journal.clear().unwrap();
    assert!(!path.exists());
    assert_eq!(journal.entries(), [] as [CloakedEntry; 0]);
  }

  #[test]
  fn journal_prune_drops_dead_windows_on_next_write() {
    let path = temp_path("prune.json");
    let _ = fs::remove_file(&path);
    let mut journal = CloakJournal::new(path.clone());
    journal.record(1, 11, true).unwrap();
    journal.record(2, 22, true).unwrap();

    journal.prune(|hwnd| hwnd == 2);
    journal.persist().unwrap();
    assert_eq!(
      read_entries(&path),
      vec![CloakedEntry { hwnd: 2, pid: 22 }]
    );
    journal.clear().unwrap();
  }

  #[test]
  fn read_entries_tolerates_missing_and_corrupt_files() {
    let missing = temp_path("missing.json");
    let _ = fs::remove_file(&missing);
    assert_eq!(read_entries(&missing), Vec::<CloakedEntry>::new());

    let corrupt = temp_path("corrupt.json");
    fs::write(&corrupt, "{ not json").unwrap();
    assert_eq!(read_entries(&corrupt), Vec::<CloakedEntry>::new());
    fs::remove_file(&corrupt).unwrap();
  }

  #[test]
  fn recover_restores_only_recorded_stranded_windows_then_clears() {
    let path = temp_path("recover.json");
    let mut journal = CloakJournal::new(path.clone());
    journal.record(1, 10, true).unwrap(); // Still cloaked.
    journal.record(2, 20, true).unwrap(); // Already visible again.
    journal.record(3, 30, true).unwrap(); // Handle recycled by new
                                          // process.

    let restored = RefCell::new(Vec::new());
    let count = recover(
      &path,
      |entry| match entry.hwnd {
        1 => true,
        2 => false,
        3 => entry.pid == 99,
        _ => unreachable!("only recorded windows are probed"),
      },
      |entry| restored.borrow_mut().push(entry.hwnd),
    );

    assert_eq!(count, 1);
    assert_eq!(*restored.borrow(), vec![1]);
    assert!(!path.exists(), "journal is cleared after recovery");
  }

  #[test]
  fn recover_without_a_file_is_a_noop() {
    let path = temp_path("none.json");
    let _ = fs::remove_file(&path);

    let count = recover(&path, |_| panic!("nothing to probe"), |_| {});
    assert_eq!(count, 0);
  }
}
