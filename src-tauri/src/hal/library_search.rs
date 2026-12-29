//! Finding a usable PCAN library among several possible copies.
//!
//! Nothing here talks to hardware: opening a library is passed in, so the
//! rules can be tested without one. [`super::pcbusb`] does the real opening.
// The library is only loaded on macOS and Windows.
#![cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Oldest PCBUSB version bootCAN accepts.
const OLDEST_PCBUSB: semver::Version = semver::Version::new(0, 12, 2);

/// A place the library may be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub path: PathBuf,
    /// Fingerprint the file must have, as hex. Checked on every load attempt.
    pub sha256: Option<&'static str>,
}

/// Why a copy that exists was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    TooOld { version: String },
    Unusable { reason: String },
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rejection::TooOld { version } => write!(
                f,
                "version {} is too old, {} or newer is needed",
                version, OLDEST_PCBUSB
            ),
            Rejection::Unusable { reason } => f.write_str(reason),
        }
    }
}

/// No copy could be used. `rejected` is empty when none was found at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadFailure {
    pub rejected: Vec<(PathBuf, Rejection)>,
}

impl fmt::Display for LoadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.rejected.is_empty() {
            return f.write_str("PCAN driver library not found");
        }
        f.write_str("PCAN driver library could not be used (")?;
        for (i, (path, rejection)) in self.rejected.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{}: {}", path.display(), rejection)?;
        }
        f.write_str(")")
    }
}

/// The copy in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryInfo {
    pub path: PathBuf,
    pub version: Option<String>,
}

/// The version in PCBUSB's own description, such as `PCBUSB 0.13.0.1978` plus
/// more lines. The build number is left out.
pub fn parse_pcbusb_version(text: &str) -> Option<semver::Version> {
    let number = text
        .trim_start()
        .strip_prefix("PCBUSB")?
        .split_whitespace()
        .next()?;
    let mut parts = number.split('.').map(|part| part.parse::<u64>().ok());
    Some(semver::Version::new(
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ))
}

/// The version in PCBUSB's own description, if bootCAN can work with it.
pub fn accept_pcbusb_version(text: &str) -> Result<semver::Version, Rejection> {
    let version = parse_pcbusb_version(text).ok_or_else(|| Rejection::Unusable {
        reason: format!("its version is not recognized ({:?})", text),
    })?;
    if version < OLDEST_PCBUSB {
        return Err(Rejection::TooOld {
            version: version.to_string(),
        });
    }
    Ok(version)
}

/// The first copy that works.
#[derive(Debug, PartialEq, Eq)]
pub struct Found<T> {
    pub path: PathBuf,
    pub library: T,
    /// Copies that come before it but can't be used
    pub skipped: Vec<(PathBuf, Rejection)>,
}

/// Opens the candidates in order until one works. Missing files are skipped
/// silently; anything else that fails is listed with its reason.
///
/// A library that `open` rejects must be closed by the time it returns.
pub fn first_usable<T>(
    candidates: &[Candidate],
    mut open: impl FnMut(&Candidate) -> Result<T, Rejection>,
) -> Result<Found<T>, LoadFailure> {
    let mut rejected = Vec::new();
    for candidate in candidates {
        let result = match candidate.path.try_exists() {
            Ok(false) => continue,
            Ok(true) => check_fingerprint(candidate).and_then(|()| open(candidate)),
            Err(e) => Err(unreadable(e)),
        };
        match result {
            Ok(library) => {
                return Ok(Found {
                    path: candidate.path.clone(),
                    library,
                    skipped: rejected,
                })
            }
            Err(rejection) => rejected.push((candidate.path.clone(), rejection)),
        }
    }
    Err(LoadFailure { rejected })
}

fn unreadable(e: std::io::Error) -> Rejection {
    Rejection::Unusable {
        reason: format!("the file could not be read: {}", e),
    }
}

fn check_fingerprint(candidate: &Candidate) -> Result<(), Rejection> {
    let Some(expected) = candidate.sha256 else {
        return Ok(());
    };
    let contents = std::fs::read(&candidate.path).map_err(unreadable)?;
    if sha256_hex(&contents).eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(Rejection::Unusable {
            reason: "the file is damaged or was changed (wrong fingerprint)".to_string(),
        })
    }
}

/// SHA-256 fingerprint as lowercase hex.
pub fn sha256_hex(contents: &[u8]) -> String {
    Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{:02x}", byte))
        .collect()
}

/// Loads a library once and keeps it. Failures are not kept, so a library
/// installed later is found by the next call.
pub struct Loader<T> {
    loaded: OnceLock<(PathBuf, T)>,
    /// Also held while loading, so only one thread loads at a time.
    last_failure: Mutex<Option<LoadFailure>>,
}

impl<T> Loader<T> {
    pub const fn new() -> Self {
        Self {
            loaded: OnceLock::new(),
            last_failure: Mutex::new(None),
        }
    }

    /// The loaded library, or a new attempt to load one. `on_new_failure` is
    /// called only when the failure differs from the previous attempt's.
    /// `on_skipped` is called on success, for each earlier copy that can't be
    /// used and was not part of the last failure.
    pub fn get_or_load(
        &self,
        candidates: impl FnOnce() -> Vec<Candidate>,
        open: impl FnMut(&Candidate) -> Result<T, Rejection>,
        on_new_failure: impl FnOnce(&LoadFailure),
        mut on_skipped: impl FnMut(&Path, &Rejection),
    ) -> Result<&(PathBuf, T), LoadFailure> {
        if let Some(loaded) = self.loaded.get() {
            return Ok(loaded);
        }
        let mut last_failure = self.last_failure.lock();
        // Another thread may have loaded it while this one waited.
        if let Some(loaded) = self.loaded.get() {
            return Ok(loaded);
        }
        match first_usable(&candidates(), open) {
            Ok(found) => {
                let reported = last_failure.take().map_or(vec![], |f| f.rejected);
                for skipped in found.skipped.iter().filter(|s| !reported.contains(s)) {
                    on_skipped(&skipped.0, &skipped.1);
                }
                Ok(self.loaded.get_or_init(|| (found.path, found.library)))
            }
            Err(failure) => {
                if last_failure.as_ref() != Some(&failure) {
                    on_new_failure(&failure);
                    *last_failure = Some(failure.clone());
                }
                Err(failure)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256 of "abc", the standard test vector.
    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// A folder of its own for one test, removed afterwards.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("bootcan-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn missing(&self, name: &str) -> Candidate {
            Candidate {
                path: self.0.join(name),
                sha256: None,
            }
        }

        fn file(&self, name: &str) -> Candidate {
            let candidate = self.missing(name);
            std::fs::write(&candidate.path, "abc").unwrap();
            candidate
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn unusable(reason: &str) -> Rejection {
        Rejection::Unusable {
            reason: reason.to_string(),
        }
    }

    fn too_old(version: &str) -> Rejection {
        Rejection::TooOld {
            version: version.to_string(),
        }
    }

    #[test]
    fn reads_the_pcbusb_version() {
        assert_eq!(
            parse_pcbusb_version("PCBUSB 0.13.0.1978\n(IOUSBKit, arm64)…"),
            Some(semver::Version::new(0, 13, 0))
        );
        for text in ["4.9.0.1", "", "PCBUSB", "PCBUSB 0.13", "PCBUSB x.13.0"] {
            assert_eq!(parse_pcbusb_version(text), None, "{:?}", text);
        }
    }

    #[test]
    fn accepts_pcbusb_from_0_12_2() {
        assert_eq!(
            accept_pcbusb_version("PCBUSB 0.12.2.1"),
            Ok(semver::Version::new(0, 12, 2))
        );
        assert_eq!(
            accept_pcbusb_version("PCBUSB 0.12.1.9999"),
            Err(too_old("0.12.1"))
        );
        assert!(matches!(
            accept_pcbusb_version("4.9.0.1"),
            Err(Rejection::Unusable { .. })
        ));
    }

    #[test]
    fn uses_the_first_good_copy() {
        let dir = TestDir::new();
        let candidates = [
            dir.missing("missing"),
            dir.file("broken"),
            dir.file("old"),
            dir.file("good"),
            dir.file("also good"),
        ];
        let mut opened = Vec::new();
        let result = first_usable(&candidates, |c| {
            let name = c.path.file_name().unwrap().to_str().unwrap().to_string();
            opened.push(name.clone());
            match name.as_str() {
                "broken" => Err(unusable("wrong architecture")),
                "old" => Err(too_old("0.11.0")),
                _ => Ok(name),
            }
        });
        assert_eq!(
            result,
            Ok(Found {
                path: candidates[3].path.clone(),
                library: "good".to_string(),
                skipped: vec![
                    (candidates[1].path.clone(), unusable("wrong architecture")),
                    (candidates[2].path.clone(), too_old("0.11.0")),
                ],
            })
        );
        assert_eq!(opened, ["broken", "old", "good"]);
    }

    #[test]
    fn lists_every_rejection_with_its_reason() {
        let dir = TestDir::new();
        let candidates = [dir.file("broken"), dir.missing("missing"), dir.file("old")];
        let failure = first_usable(&candidates, |c| -> Result<(), _> {
            Err(if c.path.ends_with("old") {
                too_old("0.11.0")
            } else {
                unusable("wrong architecture")
            })
        })
        .unwrap_err();
        assert_eq!(
            failure.rejected,
            [
                (candidates[0].path.clone(), unusable("wrong architecture")),
                (candidates[2].path.clone(), too_old("0.11.0")),
            ]
        );
        let text = failure.to_string();
        for part in [
            "broken: wrong architecture",
            "old: version 0.11.0",
            "0.12.2",
        ] {
            assert!(text.contains(part), "{:?} is not in {:?}", part, text);
        }
    }

    #[test]
    fn nothing_found_is_an_empty_failure() {
        let dir = TestDir::new();
        let failure = first_usable(&[dir.missing("missing")], |_| Ok(())).unwrap_err();
        assert!(failure.rejected.is_empty());
        assert!(failure.to_string().contains("not found"));
    }

    #[test]
    fn never_opens_a_file_with_the_wrong_fingerprint() {
        let dir = TestDir::new();
        let mut candidate = dir.file("own copy");
        candidate.sha256 = Some(ABC_SHA256);
        let candidates = [candidate];
        assert!(first_usable(&candidates, |_| Ok(())).is_ok());

        std::fs::write(&candidates[0].path, "changed").unwrap();
        let failure = first_usable(&candidates, |_| -> Result<(), _> {
            panic!("opened a file with the wrong fingerprint")
        })
        .unwrap_err();
        assert!(matches!(
            failure.rejected[..],
            [(_, Rejection::Unusable { .. })]
        ));
    }

    #[test]
    fn retries_until_a_copy_appears_and_then_keeps_it() {
        let dir = TestDir::new();
        let loader = Loader::new();
        let load = || {
            loader.get_or_load(
                || vec![dir.missing("library")],
                |_| Ok(7),
                |_| {},
                |_, _| {},
            )
        };
        assert!(load().is_err());
        assert!(load().is_err());

        let installed = dir.file("library").path;
        assert_eq!(load(), Ok(&(installed.clone(), 7)));

        let again = loader.get_or_load(
            || panic!("searched again after a success"),
            |_| panic!("opened again after a success"),
            |_| {},
            |_, _| {},
        );
        assert_eq!(again, Ok(&(installed, 7)));
    }

    #[test]
    fn reports_a_failure_only_when_it_changes() {
        let dir = TestDir::new();
        let loader = Loader::<()>::new();
        let mut reported = Vec::new();
        for reason in ["", "blocked", "blocked", "damaged", "blocked"] {
            let candidate = if reason.is_empty() {
                dir.missing("library")
            } else {
                dir.file("library")
            };
            // Twice each, as the hot-plug check would.
            for _ in 0..2 {
                let _ = loader.get_or_load(
                    || vec![candidate.clone()],
                    |_| Err(unusable(reason)),
                    |failure| reported.push(failure.rejected.len()),
                    |_, _| {},
                );
            }
        }
        assert_eq!(reported, [0, 1, 1, 1]);
    }

    #[test]
    fn reports_each_skipped_copy_once() {
        let dir = TestDir::new();
        let loader = Loader::new();
        let (broken, old, good) = (dir.file("broken"), dir.missing("old"), dir.missing("good"));
        let mut failures = 0;
        let mut skipped = Vec::new();
        let mut load = || {
            let _ = loader.get_or_load(
                || vec![broken.clone(), old.clone(), good.clone()],
                |c| match c.path.file_name().unwrap().to_str().unwrap() {
                    "broken" => Err(unusable("wrong architecture")),
                    "old" => Err(too_old("0.11.0")),
                    _ => Ok(()),
                },
                |_| failures += 1,
                |path, rejection| skipped.push((path.to_path_buf(), rejection.clone())),
            );
        };
        load();
        dir.file("old");
        dir.file("good");
        load();
        load();
        // The failure reported the broken copy already.
        assert_eq!(failures, 1);
        assert_eq!(skipped, [(old.path.clone(), too_old("0.11.0"))]);
    }
}
