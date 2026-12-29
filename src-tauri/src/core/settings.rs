//! Small settings that belong to this computer, not to a project.
//!
//! They are kept in `settings.json` in the app's config folder. A missing or
//! damaged file is not an error: the defaults are used instead.

use parking_lot::Mutex;
use serde::Serialize;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

const FILE_NAME: &str = "settings.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// The first-launch setup screen was completed or skipped.
    pub setup_finished: bool,
    /// Version being installed, so the next launch can tell whether it worked.
    pub pending_update: Option<String>,
}

/// Reads each setting on its own, so one bad value doesn't reset the others.
fn parse(contents: &str) -> Settings {
    let raw: serde_json::Value = serde_json::from_str(contents).unwrap_or_else(|e| {
        log::warn!("The settings file is damaged, using defaults: {}", e);
        serde_json::Value::Null
    });
    Settings {
        setup_finished: raw["setupFinished"].as_bool().unwrap_or_default(),
        pending_update: raw["pendingUpdate"].as_str().map(str::to_string),
    }
}

/// Fails only if there is a file that can't be read.
fn read(dir: &Path) -> Result<Settings, String> {
    match fs::read(dir.join(FILE_NAME)) {
        Ok(contents) => Ok(parse(&String::from_utf8_lossy(&contents))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(format!("Could not read the settings: {}", e)),
    }
}

/// The saved settings, or the defaults if there are none that can be read.
pub fn load(dir: &Path) -> Settings {
    read(dir).unwrap_or_else(|e| {
        log::warn!("{}", e);
        Settings::default()
    })
}

/// Replaces all settings. To change only some of them, use [`update`].
pub fn save(dir: &Path, settings: &Settings) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        // Written beside the real file and then renamed, so an interruption
        // never leaves a half-written settings file.
        let temporary = dir.join(format!("{}.tmp", FILE_NAME));
        let mut file = fs::File::create(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(settings)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, dir.join(FILE_NAME))
    };
    write().map_err(|e| format!("Could not save the settings: {}", e))
}

/// Changes some settings and keeps the rest. If the current settings can't be
/// read, nothing is written, so they are not lost.
pub fn update(dir: &Path, change: impl FnOnce(&mut Settings)) -> Result<(), String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock();

    let mut settings = read(dir)?;
    change(&mut settings);
    save(dir, &settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A folder of its own for one test, removed afterwards. It does not exist
    /// until something is saved, like the config folder on a new computer.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("bootcan-{}", uuid::Uuid::new_v4())))
        }

        fn with_file(contents: &[u8]) -> Self {
            let dir = Self::new();
            fs::create_dir(&dir.0).unwrap();
            fs::write(dir.0.join(FILE_NAME), contents).unwrap();
            dir
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn saves_and_loads() {
        let dir = TestDir::new();
        assert_eq!(load(&dir.0), Settings::default());

        for pending_update in [Some("0.4.1".to_string()), None] {
            let settings = Settings {
                setup_finished: true,
                pending_update,
            };
            save(&dir.0, &settings).unwrap();
            assert_eq!(load(&dir.0), settings);
        }
        let files: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(files, [FILE_NAME]);
    }

    #[test]
    fn a_damaged_file_loads_as_defaults() {
        for contents in [
            &b""[..],
            b"not json",
            br#"{ "setupFinished": tr"#,
            b"[true]",
            b"null",
            b"\xFF\xFE",
        ] {
            let dir = TestDir::with_file(contents);
            assert_eq!(load(&dir.0), Settings::default(), "{:?}", contents);
            // And setup can still be finished.
            update(&dir.0, |s| s.setup_finished = true).unwrap();
            assert!(load(&dir.0).setup_finished);
        }
    }

    #[test]
    fn unknown_fields_and_bad_values_do_not_affect_the_rest() {
        let dir = TestDir::with_file(
            br#"{ "setupFinished": true, "pendingUpdate": { "version": "1" }, "theme": "dark" }"#,
        );
        assert_eq!(
            load(&dir.0),
            Settings {
                setup_finished: true,
                pending_update: None
            }
        );
    }

    #[test]
    fn changing_one_setting_keeps_the_other() {
        let dir = TestDir::new();
        update(&dir.0, |s| s.setup_finished = true).unwrap();
        update(&dir.0, |s| s.pending_update = Some("0.4.1".to_string())).unwrap();
        assert!(load(&dir.0).setup_finished);
        update(&dir.0, |s| s.pending_update = None).unwrap();
        assert!(load(&dir.0).setup_finished);
    }

    #[test]
    fn an_unreadable_file_is_not_overwritten() {
        let dir = TestDir::new();
        // A folder in its place can't be read as a file on any system.
        fs::create_dir_all(dir.0.join(FILE_NAME)).unwrap();
        assert_eq!(load(&dir.0), Settings::default());
        let mut changed = false;
        assert!(update(&dir.0, |_| changed = true).is_err());
        assert!(!changed);
    }
}
