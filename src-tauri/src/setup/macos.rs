//! Installing UV Software's PCBUSB library on a Mac.
//!
//! bootCAN comes with the complete, unmodified packages. The one for this
//! macOS version is unpacked into bootCAN's own folder, which needs no
//! password, and loaded from there. Copies elsewhere are never changed.

use crate::hal::library_search::sha256_hex;
use crate::hal::pcbusb;
use flate2::read::GzDecoder;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use tar::EntryType;
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Manager};

/// A PCBUSB package that comes with bootCAN.
#[derive(Debug, PartialEq, Eq)]
pub struct DriverPackage {
    pub version: &'static str,
    /// File name of the package, as published
    pub archive: &'static str,
    pub archive_sha256: &'static str,
    /// Path of the library inside the package
    pub dylib: &'static str,
    pub dylib_sha256: &'static str,
}

/// For macOS 15 and later
static PCBUSB_0_13_1: DriverPackage = DriverPackage {
    version: "0.13.1",
    archive: "macOS_Library_for_PCANUSB_v0.13.1.tar.gz",
    archive_sha256: "96bf5c4e5546e664cbd3ff0d99aa4704f23b2267d6393017ca130920519d6af4",
    dylib: "PCBUSB/libPCBUSB.0.13.1.dylib",
    dylib_sha256: "e90e4ac8fa5eb27a4474fdd47d448c18f4c20864a26873b79613fec991a8de47",
};

/// For macOS 12 to 14
static PCBUSB_0_13: DriverPackage = DriverPackage {
    version: "0.13",
    archive: "macOS_Library_for_PCANUSB_v0.13.tar.gz",
    archive_sha256: "e06e5d650868b11ecb4c27f03749e61ab43825580c644ec593dd3e7ac7be0dd5",
    dylib: "PCBUSB/libPCBUSB.0.13.dylib",
    dylib_sha256: "35c022b4dc7f0276c9d0a7fac89b3ade7c26dce94e9de3180f4fb22a29ca44a4",
};

/// The package for this version of macOS, if there is one.
pub fn package_for(os_major: u32) -> Option<&'static DriverPackage> {
    match os_major {
        ..=11 => None,
        12..=14 => Some(&PCBUSB_0_13),
        15.. => Some(&PCBUSB_0_13_1),
    }
}

/// Path of UV Software's license in every package
const LICENSE_FILE: &str = "PCBUSB/LICENSE";

/// Folder in the drivers folder that is used while installing.
const STAGING: &str = ".installing";
/// Folder in the staging folder for earlier installs, each under its version.
const OLD: &str = "old";

/// Where [`install`] puts the package's library.
fn installed_dylib(package: &DriverPackage, drivers_dir: &Path) -> PathBuf {
    drivers_dir.join(package.version).join(package.dylib)
}

/// Unpacks `archive` into a folder of its own in `drivers_dir`, replacing an
/// earlier install of the same version, and returns the path of the library.
/// Nothing is replaced until the new files are complete and checked.
///
/// Must not run twice at the same time for the same `drivers_dir`.
pub fn install(
    archive: &Path,
    package: &DriverPackage,
    drivers_dir: &Path,
) -> Result<PathBuf, String> {
    install_with(archive, package, drivers_dir, |from, to| {
        fs::rename(from, to)
    })
}

/// [`install`] with its way of renaming folders, so that tests can make it fail.
fn install_with(
    archive: &Path,
    package: &DriverPackage,
    drivers_dir: &Path,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<PathBuf, String> {
    let staging = drivers_dir.join(STAGING);
    // An interrupted install may have left it behind.
    clear_staging(&staging, drivers_dir, &rename)?;

    let contents = read_package(archive, package)?;

    let result = install_through(&staging, &contents, package, drivers_dir, &rename);
    if let Err(e) = clear_staging(&staging, drivers_dir, &rename) {
        log::warn!("{}", e);
    }
    result
}

/// The contents of `archive`, if they are what was published.
fn read_package(archive: &Path, package: &DriverPackage) -> Result<Vec<u8>, String> {
    let contents =
        fs::read(archive).map_err(|e| format!("Could not read the driver package: {}", e))?;
    if sha256_hex(&contents) != package.archive_sha256 {
        return Err(
            "The driver package inside bootCAN is damaged. Download bootCAN again.".to_string(),
        );
    }
    Ok(contents)
}

/// Puts back every earlier install that was set aside and not replaced, then
/// removes the staging folder. If one can't be put back, the folder stays, so
/// the next attempt can try again.
fn clear_staging(
    staging: &Path,
    drivers_dir: &Path,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    let failed = |e: io::Error| format!("Could not put the earlier driver back: {}", e);
    match fs::read_dir(staging.join(OLD)) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(failed(e)),
        Ok(old_installs) => {
            for old in old_installs {
                let old = old.map_err(failed)?;
                let target = drivers_dir.join(old.file_name());
                if !target.try_exists().map_err(failed)? {
                    rename(&old.path(), &target).map_err(failed)?;
                }
            }
        }
    }
    remove_folder(staging)
}

/// The caller must clear the staging folder afterwards, which also puts the
/// earlier install back if this fails.
fn install_through(
    staging: &Path,
    archive: &[u8],
    package: &DriverPackage,
    drivers_dir: &Path,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<PathBuf, String> {
    let new = staging.join("new");
    fs::create_dir_all(&new)
        .map_err(|e| format!("Could not create the folder for the driver: {}", e))?;
    unpack(archive, &new)?;
    let dylib = fs::read(new.join(package.dylib))
        .map_err(|e| format!("Could not read the unpacked driver: {}", e))?;
    if sha256_hex(&dylib) != package.dylib_sha256 {
        return Err("The unpacked driver is damaged.".to_string());
    }

    let target = drivers_dir.join(package.version);
    let old_installs = staging.join(OLD);
    fs::create_dir_all(&old_installs)
        .map_err(|e| format!("Could not create the folder for the driver: {}", e))?;
    let old = old_installs.join(package.version);
    match rename(&target, &old) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            return Err(format!("Could not replace the installed driver: {}", e));
        }
        _ => {}
    }
    rename(&new, &target).map_err(|e| format!("Could not install the driver: {}", e))?;
    Ok(installed_dylib(package, drivers_dir))
}

/// Unpacks plain files and folders and refuses anything else. Only contents
/// are written, so no attribute of the archive reaches the new files, such as
/// the quarantine flag that would keep macOS from loading the library.
fn unpack(archive: &[u8], into: &Path) -> Result<(), String> {
    let failed = |e: io::Error| format!("Could not unpack the driver: {}", e);

    let mut archive = tar::Archive::new(GzDecoder::new(archive));
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        let path = entry.path().map_err(failed)?.into_owned();
        let stays_inside = path
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        let target = into.join(&path);
        match entry.header().entry_type() {
            EntryType::Directory if stays_inside => {
                fs::create_dir_all(&target).map_err(failed)?;
            }
            EntryType::Regular if stays_inside => {
                if let Some(folder) = target.parent() {
                    fs::create_dir_all(folder).map_err(failed)?;
                }
                let mut file = File::create_new(&target).map_err(failed)?;
                io::copy(&mut entry, &mut file).map_err(failed)?;
            }
            _ => {
                return Err(format!(
                    "The driver package has an unexpected entry: {}",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

fn remove_folder(folder: &Path) -> Result<(), String> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(format!("Could not remove {}: {}", folder.display(), e))
        }
        _ => Ok(()),
    }
}

fn drivers_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("drivers").join("pcbusb"))
        .map_err(|e| format!("Could not find the folder for the driver: {}", e))
}

fn package_for_this_mac() -> Result<&'static DriverPackage, String> {
    super::os_major()
        .and_then(package_for)
        .ok_or_else(|| "bootCAN has no driver for this version of macOS.".to_string())
}

/// Makes bootCAN's own copy, once installed, the first one to be tried.
pub fn use_own_copy(app: &AppHandle) {
    match (package_for_this_mac(), drivers_dir(app)) {
        (Ok(package), Ok(dir)) => {
            pcbusb::set_own_copy(installed_dylib(package, &dir), package.dylib_sha256)
        }
        (Err(e), _) | (_, Err(e)) => log::warn!("{}", e),
    }
}

/// The package in bootCAN's own resources, as placed by tauri.macos.conf.json
fn bundled_archive(app: &AppHandle, package: &DriverPackage) -> Result<PathBuf, String> {
    app.path()
        .resolve(
            Path::new("drivers").join(package.archive),
            BaseDirectory::Resource,
        )
        .map_err(|e| format!("Could not find the driver package: {}", e))
}

/// The license in the package that would be installed on this Mac.
pub fn bundled_license(app: &AppHandle) -> Result<String, String> {
    let package = package_for_this_mac()?;
    license(&bundled_archive(app, package)?, package)
}

fn license(archive: &Path, package: &DriverPackage) -> Result<String, String> {
    let failed = |e: io::Error| format!("Could not read the license: {}", e);

    let contents = read_package(archive, package)?;
    let mut archive = tar::Archive::new(GzDecoder::new(contents.as_slice()));
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        if entry.path().map_err(failed)? == Path::new(LICENSE_FILE) {
            let mut text = Vec::new();
            entry.read_to_end(&mut text).map_err(failed)?;
            return Ok(String::from_utf8_lossy(&text).replace("\r\n", "\n"));
        }
    }
    Err("The driver package has no license file.".to_string())
}

/// Installs the package for this Mac from bootCAN's own resources.
pub fn install_bundled(app: &AppHandle) -> Result<(), String> {
    let package = package_for_this_mac()?;
    let archive = bundled_archive(app, package)?;
    let dylib = install(&archive, package, &drivers_dir(app)?)?;
    log::info!(
        "Installed PCBUSB {} to {}",
        package.version,
        dylib.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use tempfile::TempDir;

    const DYLIB: &str = "PCBUSB/libtest.dylib";
    const LICENSE: &str = "PCBUSB/LICENSE";

    struct Fixture {
        dir: TempDir,
        archive: PathBuf,
        package: DriverPackage,
    }

    impl Fixture {
        /// A package with these entries, whose fingerprints are right.
        fn new(entries: &[(EntryType, &str, &str)]) -> Self {
            let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
            for (entry_type, path, contents) in entries {
                let mut header = tar::Header::new_ustar();
                // `set_path` would refuse the unsafe paths.
                header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
                header.set_entry_type(*entry_type);
                header.set_mode(0o755);
                header.set_size(contents.len() as u64);
                header.set_cksum();
                tar.append(&header, contents.as_bytes()).unwrap();
            }
            let bytes = tar.into_inner().unwrap().finish().unwrap();

            let dir = tempfile::tempdir().unwrap();
            let archive = dir.path().join("package.tar.gz");
            fs::write(&archive, &bytes).unwrap();
            Self {
                dir,
                archive,
                package: DriverPackage {
                    version: "1.2.3",
                    archive: "package.tar.gz",
                    archive_sha256: leak(sha256_hex(&bytes)),
                    dylib: DYLIB,
                    dylib_sha256: leak(sha256_hex(b"library")),
                },
            }
        }

        fn good() -> Self {
            Self::new(&[
                (EntryType::Directory, "PCBUSB/", ""),
                (EntryType::Regular, DYLIB, "library"),
                (EntryType::Regular, LICENSE, "license"),
            ])
        }

        fn drivers_dir(&self) -> PathBuf {
            self.dir.path().join("support").join("drivers")
        }

        fn install(&self) -> Result<PathBuf, String> {
            install(&self.archive, &self.package, &self.drivers_dir())
        }

        /// Everything in the drivers folder, hidden files too.
        fn installed(&self) -> Vec<String> {
            fs::read_dir(self.drivers_dir())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        }
    }

    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    #[test]
    fn picks_the_package_for_the_macos_version() {
        let version = |os_major| package_for(os_major).map(|package| package.version);
        assert_eq!(version(11), None);
        assert_eq!(version(12), Some("0.13"));
        assert_eq!(version(14), Some("0.13"));
        assert_eq!(version(15), Some("0.13.1"));
        assert_eq!(version(27), Some("0.13.1"));
    }

    #[test]
    fn installs_the_whole_package() {
        let fixture = Fixture::good();
        let dylib = fixture.install().unwrap();
        assert_eq!(
            dylib,
            installed_dylib(&fixture.package, &fixture.drivers_dir())
        );
        assert_eq!(fs::read(&dylib).unwrap(), b"library");
        let license = fixture.drivers_dir().join("1.2.3").join(LICENSE);
        assert_eq!(fs::read(license).unwrap(), b"license");
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    #[test]
    fn wrong_archive_fingerprint_writes_nothing() {
        let mut fixture = Fixture::good();
        fixture.package.archive_sha256 = fixture.package.dylib_sha256;
        assert!(fixture.install().is_err());
        assert!(!fixture.dir.path().join("support").exists());
    }

    #[test]
    fn wrong_library_fingerprint_installs_nothing() {
        let mut fixture = Fixture::good();
        fixture.package.dylib_sha256 = fixture.package.archive_sha256;
        assert!(fixture.install().is_err());
        assert!(fixture.installed().is_empty());
    }

    #[test]
    fn package_without_the_library_is_refused() {
        let fixture = Fixture::new(&[(EntryType::Regular, LICENSE, "license")]);
        assert!(fixture.install().is_err());
        assert!(fixture.installed().is_empty());
    }

    #[test]
    fn unsafe_entries_are_refused() {
        let outside = tempfile::tempdir().unwrap();
        let absolute = outside.path().join("escaped");
        for (entry_type, path) in [
            (EntryType::Regular, "../../../escaped"),
            (EntryType::Regular, "PCBUSB/../../../../escaped"),
            (EntryType::Directory, "../../../escaped"),
            (EntryType::Regular, absolute.to_str().unwrap()),
            (EntryType::Symlink, "PCBUSB/link"),
            (EntryType::Link, "PCBUSB/link"),
        ] {
            let fixture = Fixture::new(&[
                (EntryType::Regular, DYLIB, "library"),
                (entry_type, path, ""),
            ]);
            let error = fixture.install().unwrap_err();
            assert!(error.contains(path), "{:?} is not in {:?}", path, error);
            assert!(fixture.installed().is_empty(), "{}", path);
            assert!(!fixture.dir.path().join("escaped").exists());
            assert!(!absolute.exists());
        }
    }

    #[test]
    fn installing_again_repairs_the_first_install() {
        let fixture = Fixture::good();
        let dylib = fixture.install().unwrap();
        fs::write(&dylib, "damaged").unwrap();
        fs::write(dylib.with_file_name("extra"), "").unwrap();

        assert_eq!(fixture.install(), Ok(dylib.clone()));
        assert_eq!(fs::read(&dylib).unwrap(), b"library");
        assert!(!dylib.with_file_name("extra").exists());
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    #[test]
    fn failed_install_keeps_the_earlier_one() {
        let mut fixture = Fixture::good();
        let dylib = fixture.install().unwrap();
        fixture.package.dylib_sha256 = fixture.package.archive_sha256;
        assert!(fixture.install().is_err());
        assert_eq!(fs::read(&dylib).unwrap(), b"library");
    }

    #[test]
    fn interrupted_install_does_not_block_a_new_one() {
        let fixture = Fixture::good();
        let leftover = fixture.drivers_dir().join(STAGING).join("new/PCBUSB");
        fs::create_dir_all(&leftover).unwrap();
        fs::write(leftover.join("LICENSE"), "half").unwrap();

        assert!(fixture.install().is_ok());
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    /// Leaves an install as a crash between the two renames does: the earlier
    /// one is set aside and the new one is not in place yet.
    fn crash_between_the_renames(fixture: &Fixture) -> PathBuf {
        let dylib = fixture.install().unwrap();
        // Tells the earlier install from a new one.
        fs::write(dylib.with_file_name("earlier"), "").unwrap();
        let old = fixture.drivers_dir().join(STAGING).join(OLD);
        fs::create_dir_all(&old).unwrap();
        fs::rename(fixture.drivers_dir().join("1.2.3"), old.join("1.2.3")).unwrap();
        dylib
    }

    #[test]
    fn crash_between_the_renames_keeps_the_earlier_install() {
        let mut fixture = Fixture::good();
        let dylib = crash_between_the_renames(&fixture);
        // The next attempt can't install anything itself.
        fixture.package.dylib_sha256 = fixture.package.archive_sha256;
        assert!(fixture.install().is_err());
        assert_eq!(fs::read(&dylib).unwrap(), b"library");
        assert!(dylib.with_file_name("earlier").exists());
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    #[test]
    fn crash_is_repaired_even_if_the_package_is_damaged_or_another_version() {
        let mut fixture = Fixture::good();
        let dylib = crash_between_the_renames(&fixture);
        fixture.package.version = "2.0.0";
        fixture.package.archive_sha256 = fixture.package.dylib_sha256;
        assert!(fixture.install().is_err());
        assert!(dylib.with_file_name("earlier").exists());
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    #[test]
    fn install_after_a_crash_replaces_the_earlier_one() {
        let fixture = Fixture::good();
        let dylib = crash_between_the_renames(&fixture);
        assert_eq!(fixture.install(), Ok(dylib.clone()));
        assert!(!dylib.with_file_name("earlier").exists());
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    #[test]
    fn failed_rollback_keeps_the_earlier_install_for_the_next_attempt() {
        let mut fixture = Fixture::good();
        let dylib = fixture.install().unwrap();
        fs::write(dylib.with_file_name("earlier"), "").unwrap();
        let target = fixture.drivers_dir().join("1.2.3");
        let blocked = |from: &Path, to: &Path| {
            if to == target {
                return Err(io::Error::from(ErrorKind::PermissionDenied));
            }
            fs::rename(from, to)
        };
        // The second attempt can't restore it either, and must not go on.
        for _ in 0..2 {
            let result = install_with(
                &fixture.archive,
                &fixture.package,
                &fixture.drivers_dir(),
                blocked,
            );
            assert!(result.is_err());
            assert!(!target.exists());
        }

        fixture.package.dylib_sha256 = fixture.package.archive_sha256;
        assert!(fixture.install().is_err());
        assert_eq!(fs::read(&dylib).unwrap(), b"library");
        assert!(dylib.with_file_name("earlier").exists());
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    #[test]
    fn failed_rename_puts_the_earlier_install_back() {
        let fixture = Fixture::good();
        let dylib = fixture.install().unwrap();
        fs::write(dylib.with_file_name("earlier"), "").unwrap();
        let new_is_blocked = |from: &Path, to: &Path| {
            if from.ends_with("new") {
                return Err(io::Error::from(ErrorKind::PermissionDenied));
            }
            fs::rename(from, to)
        };
        let result = install_with(
            &fixture.archive,
            &fixture.package,
            &fixture.drivers_dir(),
            new_is_blocked,
        );
        assert!(result.is_err());
        assert!(dylib.with_file_name("earlier").exists());
        assert_eq!(fixture.installed(), ["1.2.3"]);
    }

    #[test]
    fn quarantine_is_not_carried_over() {
        let fixture = Fixture::good();
        let has_quarantine = |path: &Path| {
            let output = std::process::Command::new("/usr/bin/xattr")
                .arg(path)
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8_lossy(&output.stdout).contains("com.apple.quarantine")
        };
        let status = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine", "0081;00000000;Test;"])
            .arg(&fixture.archive)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(has_quarantine(&fixture.archive));

        assert!(!has_quarantine(&fixture.install().unwrap()));
    }

    /// The real packages, without loading anything from them.
    #[test]
    fn packages_that_come_with_bootcan_install() {
        let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/drivers/macos");
        for package in [&PCBUSB_0_13, &PCBUSB_0_13_1] {
            let archive = resources.join(package.archive);
            let license = license(&archive, package).unwrap();
            assert!(license.contains("Copyright (C) 2013-20"), "{license}");
            assert!(!license.contains('\r'));

            let dir = tempfile::tempdir().unwrap();
            let dylib = install(&archive, package, dir.path()).unwrap();
            let folder = dylib.parent().unwrap();
            for file in ["LICENSE", "COPYRIGHT", "README"] {
                assert!(folder.join(file).is_file(), "{}", file);
            }
        }
    }
}
