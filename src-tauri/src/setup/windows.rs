//! Installing PEAK's driver on Windows.
//!
//! bootCAN downloads PEAK's own installer, checks that PEAK signed it and
//! starts it, after which Windows asks for permission. The steps that need
//! Windows are behind [`System`], so that everything else can be tested
//! anywhere.

#[cfg(target_os = "windows")]
mod native;

use super::download::{fetch, DownloadError};
use super::{DriverInstall, DriverState, InstallAction, InstallResult, SetupStatus};
use crate::AppState;
use reqwest::Url;
use semver::Version;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use zip::ZipArchive;

/// Organizations in the certificate that may have signed the installer. An
/// installer signed by any other name is not run, and the user is sent to
/// PEAK's website.
///
/// Read from installer 5.1.6.1223 on 2026-12-29 with
/// scripts/windows-driver-facts.ps1.
const PEAK_SIGNERS: [&str; 1] = ["PEAK - System Technik GmbH"];

#[cfg(target_os = "windows")]
const DOWNLOAD_URL: &str = "https://www.peak-system.com/quick/DrvSetup";
const DOWNLOAD_HOST: &str = "www.peak-system.com";
const ARCHIVE_NAME: &str = "driver.zip";
const INSTALLER_NAME: &str = "PeakOemDrv.exe";
/// The whole download was about 182 MB in December 2026.
const MAX_DOWNLOAD_SIZE: u64 = 400 * 1000 * 1000;
const MAX_INSTALLER_SIZE: u64 = 512 * 1024 * 1024;
/// Installs the driver and PCANBasic, and never restarts the PC. F_DRIVERS
/// includes PCAN-View, as section 6.3 of PEAK's command line manual says.
#[cfg(target_os = "windows")]
const INSTALLER_ARGUMENTS: &str = "/exenoui /passive /norestart ADDLOCAL=F_DRIVERS,F_PCANBASIC";

const RESTART_TO_FINISH: &str = "Restart the PC to finish installing the driver.";

/// How long a new driver may take until it works
#[cfg(target_os = "windows")]
const RECHECK_FOR: Duration = Duration::from_secs(30);
const RECHECK_INTERVAL: Duration = Duration::from_secs(1);

/// What PEAK's driver is called in the list of installed apps, where its
/// version follows, as in "PEAK-Drivers 5.0.0". Read from a PC with driver
/// 5.0.0 on 2026-12-29 with scripts/windows-driver-facts.ps1, like the service.
const DRIVER_APP: &str = "PEAK-Drivers";
#[cfg(target_os = "windows")]
const DRIVER_SERVICE: &str = "PCAN_USB";

/// An entry in Windows' list of installed apps
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub name: String,
    pub version: Option<String>,
}

/// What an installed driver leaves in Windows
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverTraces {
    pub apps: Vec<InstalledApp>,
    /// Whether the driver's service exists
    pub service: bool,
}

/// How PEAK's installer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    Done,
    RestartRequired,
    Cancelled,
    /// Windows is already installing something else.
    Busy,
    Failed(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallPhase {
    Downloading,
    Verifying,
    Installing,
    Checking,
}

/// Payload of `driver-install-progress`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub phase: InstallPhase,
    /// Bytes downloaded so far. 0 in the other phases.
    pub received: u64,
    /// Bytes to download, if known
    pub total: Option<u64>,
}

impl From<InstallPhase> for InstallProgress {
    fn from(phase: InstallPhase) -> Self {
        Self {
            phase,
            received: 0,
            total: None,
        }
    }
}

/// The steps that need Windows. All of them block.
pub trait System: Send + Sync + 'static {
    fn status(&self) -> SetupStatus;
    /// Where the open file `installer` really is, without any link on the way.
    /// It was opened as `path`.
    fn real_path(&self, installer: &File, path: &Path) -> Result<PathBuf, String>;
    /// The organization that signed the open file `installer`, which is at
    /// `path`. An error means that Windows doesn't trust the signature, or
    /// couldn't check it.
    fn signer(&self, installer: &File, path: &Path) -> Result<String, String>;
    /// Runs the installer as administrator and waits for it to end.
    fn run(&self, installer: &Path) -> Result<InstallOutcome, String>;
}

/// What came of downloading and running the installer.
enum Attempt {
    Ran(InstallOutcome),
    /// Not run, for this reason
    NotTrusted(String),
}

/// Why the installer was not run, from the error that Windows gave for its
/// signature.
///
/// Not knowing whether the certificate was revoked says nothing against it, but
/// is no reason to run the installer either.
fn signature_refusal(status: i32) -> String {
    const CERT_E_REVOCATION_FAILURE: u32 = 0x800B010E;
    const CRYPT_E_NO_REVOCATION_DLL: u32 = 0x80092011;
    const CRYPT_E_NO_REVOCATION_CHECK: u32 = 0x80092012;
    const CRYPT_E_REVOCATION_OFFLINE: u32 = 0x80092013;

    match status as u32 {
        CERT_E_REVOCATION_FAILURE
        | CRYPT_E_NO_REVOCATION_DLL
        | CRYPT_E_NO_REVOCATION_CHECK
        | CRYPT_E_REVOCATION_OFFLINE => format!(
            "Windows couldn't check the signature of the downloaded installer, so it was not \
             run. Check the internet connection and try again. (0x{:08X})",
            status
        ),
        _ => format!(
            "Windows doesn't trust the signature of the downloaded installer, so it was not \
             run. (0x{:08X})",
            status
        ),
    }
}

/// Whether PEAK's driver is installed on this PC, and its version. None means
/// unknown.
#[cfg(target_os = "windows")]
pub fn installed_driver() -> (Option<bool>, Option<Version>) {
    match native::driver_traces() {
        Ok(traces) => read_traces(&traces),
        Err(e) => {
            log::warn!("Could not check whether the driver is installed: {}", e);
            (None, None)
        }
    }
}

/// Whether PEAK's driver is installed, and its version. None means unknown.
pub fn read_traces(traces: &DriverTraces) -> (Option<bool>, Option<Version>) {
    let is_driver = |app: &&InstalledApp| {
        let name = app.name.split_whitespace().next();
        name.is_some_and(|name| name.eq_ignore_ascii_case(DRIVER_APP))
    };
    let mut drivers = traces.apps.iter().filter(is_driver).peekable();
    if drivers.peek().is_some() {
        // The same driver is listed twice, and an update could leave an old
        // entry behind.
        let version = drivers
            .filter_map(|app| driver_version(app.version.as_deref()?))
            .max();
        return (Some(true), version);
    }
    // The service alone could be left over from an uninstalled driver, or
    // belong to one that has another name in the list.
    ((!traces.service).then_some(false), None)
}

/// PEAK's versions have four numbers, like 5.0.0.1027. The last is left out.
fn driver_version(text: &str) -> Option<Version> {
    let mut numbers = text.trim().split('.').map(|number| number.parse().ok());
    Some(Version::new(
        numbers.next()??,
        numbers.next()??,
        numbers.next()??,
    ))
}

/// Ignores case and the spaces around hyphens.
pub fn is_peak_signer(organization: &str) -> bool {
    let normalize = |name: &str| {
        let parts: Vec<_> = name.split('-').map(str::trim).collect();
        parts.join("-").to_lowercase()
    };
    let organization = normalize(organization);
    PEAK_SIGNERS
        .iter()
        .any(|signer| normalize(signer) == organization)
}

pub fn peak_url_allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(DOWNLOAD_HOST)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

/// The meaning of the installer's exit code. Most are those of Windows
/// Installer.
pub fn read_exit(code: i32) -> InstallOutcome {
    match code {
        0 => InstallOutcome::Done,
        3010 => InstallOutcome::RestartRequired,
        1602 | -1 => InstallOutcome::Cancelled,
        1618 => InstallOutcome::Busy,
        code => InstallOutcome::Failed(code),
    }
}

/// Downloads PEAK's installer from `url`, runs it and checks the driver.
///
/// Can be cancelled until the installer starts. `recheck_for` is how long the
/// driver gets to start working. Must not run twice at the same time.
pub async fn install(
    state: &AppState,
    system: Arc<impl System>,
    url: &str,
    allowed: fn(&Url) -> bool,
    progress: impl Fn(InstallProgress),
    recheck_for: Duration,
) -> Result<DriverInstall, String> {
    let (cancel, cancelled) = watch::channel(false);
    *state.driver_install_cancel.lock() = Some(cancel);
    let result = install_steps(
        state,
        system,
        url,
        allowed,
        progress,
        recheck_for,
        cancelled,
    )
    .await;
    *state.driver_install_cancel.lock() = None;
    result
}

async fn install_steps(
    state: &AppState,
    system: Arc<impl System>,
    url: &str,
    allowed: fn(&Url) -> bool,
    progress: impl Fn(InstallProgress),
    recheck_for: Duration,
    cancelled: watch::Receiver<bool>,
) -> Result<DriverInstall, String> {
    let status = current_status(&system).await?;
    if status.install_action != InstallAction::Download {
        let reason = match status.driver.state {
            DriverState::RestartRequired => RESTART_TO_FINISH,
            _ => "The driver is already installed.",
        };
        return Err(status.driver.detail.unwrap_or_else(|| reason.to_string()));
    }

    let updating = status.driver.state == DriverState::UpdateRecommended;

    // Has a random name, and is in the user's own temporary folder.
    let folder = tempfile::Builder::new()
        .prefix("bootcan-driver-")
        .tempdir()
        .map_err(|e| format!("Could not create a folder for the download: {}", e))?;
    let attempt = download_and_run(
        state,
        &system,
        url,
        allowed,
        &progress,
        cancelled,
        folder.path(),
    )
    .await;
    if let Err(e) = blocking(move || folder.close()).await? {
        log::warn!("Could not delete the driver download: {}", e);
    }

    let (outcome, recheck_for) = match attempt? {
        Attempt::NotTrusted(reason) => {
            log::warn!("PEAK's installer was not run: {}", reason);
            return Ok(DriverInstall {
                result: InstallResult::NotTrusted,
                action: InstallAction::Website,
                message: Some(reason),
            });
        }
        Attempt::Ran(outcome) => match outcome {
            InstallOutcome::Cancelled => {
                return Ok(DriverInstall {
                    result: InstallResult::Cancelled,
                    action: InstallAction::Download,
                    message: None,
                })
            }
            InstallOutcome::RestartRequired => {
                state.driver_restart_required.store(true, Ordering::Relaxed);
                return Ok(DriverInstall {
                    result: InstallResult::RestartRequired,
                    action: InstallAction::Nothing,
                    message: Some(RESTART_TO_FINISH.to_string()),
                });
            }
            InstallOutcome::Busy => {
                return Err(
                    "Windows is busy with another installation. Wait until it is finished, \
                     then try again."
                        .to_string(),
                )
            }
            InstallOutcome::Done => (outcome, recheck_for),
            // Nothing more is going to happen, so one check is enough.
            InstallOutcome::Failed(_) => (outcome, Duration::ZERO),
        },
    };

    progress(InstallPhase::Checking.into());
    // The old library stays loaded while bootCAN runs, so after a failed update
    // it doesn't show that there still is a driver.
    let needs_version = updating && matches!(outcome, InstallOutcome::Failed(_));
    if becomes_ready(&system, recheck_for, needs_version).await? {
        return Ok(DriverInstall {
            result: InstallResult::Installed,
            action: InstallAction::Nothing,
            message: None,
        });
    }
    Err(match outcome {
        InstallOutcome::Failed(code) => format!("PEAK's installer failed with error {}.", code),
        _ => "PEAK's installer finished, but the driver doesn't work yet. Restart the PC, \
              then check again."
            .to_string(),
    })
}

/// Leaves its files in `folder`.
async fn download_and_run(
    state: &AppState,
    system: &Arc<impl System>,
    url: &str,
    allowed: fn(&Url) -> bool,
    progress: &impl Fn(InstallProgress),
    cancelled: watch::Receiver<bool>,
    folder: &Path,
) -> Result<Attempt, String> {
    let archive = folder.join(ARCHIVE_NAME);
    let on_download = |received, total| {
        progress(InstallProgress {
            phase: InstallPhase::Downloading,
            received,
            total,
        })
    };
    match fetch(
        url,
        allowed,
        &archive,
        MAX_DOWNLOAD_SIZE,
        on_download,
        cancelled,
    )
    .await
    {
        Err(DownloadError::Cancelled) => return Ok(Attempt::Ran(InstallOutcome::Cancelled)),
        result => result.map_err(|e| e.to_string())?,
    }

    progress(InstallPhase::Verifying.into());
    let installer = folder.join(INSTALLER_NAME);
    let (held, installer, signer) = {
        let system = system.clone();
        blocking(move || {
            extract_installer(&archive, &installer, MAX_INSTALLER_SIZE)?;
            let held = open_unchangeable(&installer)
                .map_err(|e| format!("Could not open PEAK's installer: {}", e))?;
            // The folder's name could be made to lead somewhere else after the
            // check. The real path can't: while the file is open, Windows
            // doesn't let any folder on that path be renamed or replaced.
            let installer = system.real_path(&held, &installer)?;
            let signer = system.signer(&held, &installer);
            Ok::<_, String>((held, installer, signer))
        })
        .await??
    };

    // From here on it is too late to cancel.
    let cancel = state.driver_install_cancel.lock().take();
    if cancel.is_some_and(|cancel| *cancel.borrow()) {
        return Ok(Attempt::Ran(InstallOutcome::Cancelled));
    }
    match signer {
        Err(reason) => return Ok(Attempt::NotTrusted(reason)),
        Ok(signer) if !is_peak_signer(&signer) => {
            return Ok(Attempt::NotTrusted(format!(
                "The downloaded installer is signed by \"{}\", which bootCAN doesn't know as \
                 PEAK, so it was not run.",
                signer
            )));
        }
        Ok(_) => {}
    }

    progress(InstallPhase::Installing.into());
    let system = system.clone();
    let attempt = blocking(move || {
        // It runs as administrator and could load a program library that
        // someone has put next to it.
        let attempt = match refuse_unexpected_files(&installer) {
            Err(reason) => Attempt::NotTrusted(reason),
            Ok(()) => Attempt::Ran(system.run(&installer)?),
        };
        // Until here, the file that was checked stayed the one that ran.
        drop(held);
        Ok::<_, String>(attempt)
    })
    .await??;
    if let Attempt::Ran(outcome) = &attempt {
        log::info!("PEAK's installer ended: {:?}", outcome);
    }
    Ok(attempt)
}

/// Fails if anything but the download is in the installer's folder.
fn refuse_unexpected_files(installer: &Path) -> Result<(), String> {
    let failed = |e: io::Error| {
        format!(
            "Could not check the installer's folder, so it was not run: {}",
            e
        )
    };
    let folder = installer.parent().unwrap_or(installer);
    for entry in std::fs::read_dir(folder).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        if name != ARCHIVE_NAME && name != INSTALLER_NAME {
            return Err(format!(
                "Another program put \"{}\" next to the downloaded installer, so it was not run.",
                name.to_string_lossy()
            ));
        }
    }
    Ok(())
}

/// Checks at least once. With `needs_version`, a driver of unknown version is
/// not good enough.
async fn becomes_ready(
    system: &Arc<impl System>,
    limit: Duration,
    needs_version: bool,
) -> Result<bool, String> {
    let start = Instant::now();
    loop {
        let driver = current_status(system).await?.driver;
        if driver.state == DriverState::Ready && (driver.version.is_some() || !needs_version) {
            return Ok(true);
        }
        if start.elapsed() >= limit {
            return Ok(false);
        }
        tokio::time::sleep(RECHECK_INTERVAL).await;
    }
}

async fn current_status(system: &Arc<impl System>) -> Result<SetupStatus, String> {
    let system = system.clone();
    blocking(move || system.status()).await
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    spawn_blocking(work)
        .await
        .map_err(|e| format!("Could not install the driver: {}", e))
}

/// Writes the installer from PEAK's zip file to `dest`, and nothing else.
fn extract_installer(archive: &Path, dest: &Path, max_size: u64) -> Result<(), String> {
    let failed = |e: &dyn std::fmt::Display| format!("Could not unpack PEAK's installer: {}", e);

    let archive = File::open(archive).map_err(|e| failed(&e))?;
    let mut archive = ZipArchive::new(archive).map_err(|e| failed(&e))?;
    let is_installer = |path: &str| {
        let name = path.rsplit(['/', '\\']).next();
        name.is_some_and(|name| name.eq_ignore_ascii_case(INSTALLER_NAME))
    };
    let mut found = Vec::new();
    for (index, path) in archive.file_names().enumerate() {
        if is_installer(&path.map_err(|e| failed(&e))?) {
            found.push(index);
        }
    }
    let [index] = found[..] else {
        return Err(format!(
            "PEAK's download has {} files named {} instead of one.",
            found.len(),
            INSTALLER_NAME
        ));
    };

    let installer = archive.by_index(index).map_err(|e| failed(&e))?;
    let mut file = File::create_new(dest).map_err(|e| failed(&e))?;
    // The size in the zip file could be wrong, so count.
    let size = io::copy(&mut installer.take(max_size + 1), &mut file).map_err(|e| failed(&e))?;
    if size > max_size {
        return Err("PEAK's installer is unexpectedly large, so it was not run.".to_string());
    }
    Ok(())
}

/// Turns `\\?\C:\folder` into `C:\folder` and `\\?\UNC\server\share` into
/// `\\server\share`. None for any other form.
fn usual_path(path: &str) -> Option<String> {
    let path = path.strip_prefix(r"\\?\")?;
    if let Some(share) = path.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{}", share));
    }
    let bytes = path.as_bytes();
    let has_drive = bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == br":\";
    has_drive.then(|| path.to_string())
}

/// While the file is open, Windows lets nobody change, replace or delete it.
fn open_unchangeable(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(::windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0);
    }
    options.open(path)
}

/// Installs PEAK's driver on this PC.
#[cfg(target_os = "windows")]
pub async fn install_from_peak(
    state: &AppState,
    app: tauri::AppHandle,
) -> Result<DriverInstall, String> {
    use tauri::Emitter;

    let pc = native::ThisPc {
        app: app.clone(),
        state: state.clone(),
        config_dir: super::config_dir(&app)?,
    };
    let progress = |step: InstallProgress| {
        if let Err(e) = app.emit("driver-install-progress", step) {
            log::error!("Failed to emit driver-install-progress: {:?}", e);
        }
    };
    install(
        state,
        Arc::new(pc),
        DOWNLOAD_URL,
        peak_url_allowed,
        progress,
        RECHECK_FOR,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::super::download::test_server::{allowed, start, Reply};
    use super::super::{cancel_install, evaluate, Probe};
    use super::*;
    use crate::hal::library_search::{LibraryInfo, LoadFailure};
    use parking_lot::Mutex;
    use serde_json::json;
    use std::io::{Cursor, Seek, Write};
    use std::sync::atomic::AtomicBool;
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    const PEAK: &str = "PEAK - System Technik GmbH";

    /// A Windows PC without the driver.
    struct FakePc {
        /// What Windows says about the signature
        signer: Result<String, String>,
        outcome: Result<InstallOutcome, String>,
        /// Whether running the installer makes the driver work
        installs: bool,
        driver_works: AtomicBool,
        /// What Windows lists, before and after the installer ran
        traces: Mutex<DriverTraces>,
        traces_after: DriverTraces,
        state: AppState,
        /// Pressing Cancel while the signature is checked
        cancel_while_verifying: bool,
        /// Something else appears next to the installer while it is checked
        plants: Option<&'static str>,
        download_folder: Mutex<PathBuf>,
        /// What the name of that folder really leads to
        real_folder: Mutex<Option<TempDir>>,
        /// Path and contents of the installer that ran, and whether it could
        /// still be cancelled then
        ran: Mutex<Option<(PathBuf, Vec<u8>, bool)>>,
    }

    impl FakePc {
        fn new(outcome: InstallOutcome) -> Self {
            Self {
                signer: Ok(PEAK.to_string()),
                outcome: Ok(outcome),
                installs: outcome == InstallOutcome::Done,
                driver_works: AtomicBool::new(false),
                traces: Mutex::new(traces(&[], true)),
                traces_after: traces(&[], true),
                state: AppState::default(),
                cancel_while_verifying: false,
                plants: None,
                download_folder: Mutex::default(),
                real_folder: Mutex::new(None),
                ran: Mutex::new(None),
            }
        }

        /// With a working driver 5.0.0. Its library stays loaded, whatever the
        /// installer does.
        fn with_old_driver(outcome: InstallOutcome, traces_after: DriverTraces) -> Self {
            Self {
                installs: true,
                driver_works: AtomicBool::new(true),
                traces: Mutex::new(traces(&PC_WITH_DRIVER, true)),
                traces_after,
                ..Self::new(outcome)
            }
        }

        async fn install(
            self,
            url: &str,
        ) -> (
            Result<DriverInstall, String>,
            Arc<Self>,
            Vec<InstallProgress>,
        ) {
            let pc = Arc::new(self);
            let progress = Mutex::new(Vec::new());
            let result = install(
                &pc.state,
                pc.clone(),
                url,
                allowed,
                |step| progress.lock().push(step),
                Duration::ZERO,
            )
            .await;
            assert!(!cancel_install(&pc.state), "nothing is left to cancel");
            (result, pc, progress.into_inner())
        }

        fn installer_ran(&self) -> bool {
            self.ran.lock().is_some()
        }
    }

    impl System for FakePc {
        fn status(&self) -> SetupStatus {
            let (driver_installed, driver_version) = read_traces(&self.traces.lock());
            evaluate(&Probe {
                platform: "windows",
                os_major: Some(10),
                arch: "x86_64",
                library: if self.driver_works.load(Ordering::Relaxed) {
                    Ok(LibraryInfo {
                        path: PathBuf::from("PCANBasic.dll"),
                        version: None,
                    })
                } else {
                    Err(LoadFailure { rejected: vec![] })
                },
                driver_installed,
                driver_version,
                usb_adapters: vec![],
                interfaces: vec![],
                own_interfaces: vec![],
                restart_required: self.state.driver_restart_required.load(Ordering::Relaxed),
                setup_finished: false,
            })
        }

        fn real_path(&self, mut installer: &File, path: &Path) -> Result<PathBuf, String> {
            *self.download_folder.lock() = path.parent().unwrap().to_path_buf();
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(INSTALLER_NAME);
            io::copy(&mut installer, &mut File::create(&path).unwrap()).unwrap();
            installer.rewind().unwrap();
            *self.real_folder.lock() = Some(folder);
            Ok(path)
        }

        fn signer(&self, mut installer: &File, path: &Path) -> Result<String, String> {
            assert!(path.starts_with(self.real_folder.lock().as_ref().unwrap().path()));
            if let Some(name) = self.plants {
                std::fs::write(path.with_file_name(name), b"planted").unwrap();
            }
            let mut contents = Vec::new();
            installer.read_to_end(&mut contents).unwrap();
            assert_eq!(contents, b"installer");
            if self.cancel_while_verifying {
                assert!(cancel_install(&self.state));
            }
            self.signer.clone()
        }

        fn run(&self, installer: &Path) -> Result<InstallOutcome, String> {
            *self.ran.lock() = Some((
                installer.to_path_buf(),
                std::fs::read(installer).unwrap(),
                cancel_install(&self.state),
            ));
            self.driver_works.store(self.installs, Ordering::Relaxed);
            *self.traces.lock() = self.traces_after.clone();
            self.outcome.clone()
        }
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn driver_zip() -> Vec<u8> {
        zip_of(&[("ReadMe.txt", b"read me"), ("PeakOemDrv.exe", b"installer")])
    }

    async fn peak_server() -> String {
        start(|_| Reply::File(driver_zip())).await
    }

    fn traces(apps: &[(&str, &str)], service: bool) -> DriverTraces {
        let apps = apps.iter().map(|(name, version)| InstalledApp {
            name: name.to_string(),
            version: (!version.is_empty()).then(|| version.to_string()),
        });
        DriverTraces {
            apps: apps.collect(),
            service,
        }
    }

    /// From the report of a real PC, 2026-12-29
    const PC_WITH_DRIVER: [(&str, &str); 5] = [
        ("PEAK-Drivers 5.0.0", "5.0.0.1027"),
        ("PCAN-Explorer 6", "6.8.1.2945"),
        ("PCAN-Explorer 7", "7.2.0.2311"),
        ("PEAK-Drivers 5.0.0", "5.0.0.1027"),
        ("PCAN-LIN CT", "3.1.0.167"),
    ];

    #[test]
    fn finds_the_installed_driver() {
        assert_eq!(
            read_traces(&traces(&PC_WITH_DRIVER, true)),
            (Some(true), Some(Version::new(5, 0, 0)))
        );
        // The rest of the name can change, and the version can be unreadable.
        for (name, version, expected) in [
            ("PEAK-Drivers", "5.1.6.1223", Some(Version::new(5, 1, 6))),
            ("peak-drivers 5.1.6", "5.1.6", Some(Version::new(5, 1, 6))),
            ("PEAK-Drivers 5.1.6", "", None),
            ("PEAK-Drivers 5.1.6", "5.1", None),
            ("PEAK-Drivers 5.1.6", "new", None),
        ] {
            assert_eq!(
                read_traces(&traces(&[(name, version)], true)),
                (Some(true), expected),
                "{} {:?}",
                name,
                version
            );
        }
    }

    #[test]
    fn uses_the_newest_of_several_driver_entries() {
        let apps = [
            ("PEAK-Drivers 5.0.0", "5.0.0.1027"),
            ("PEAK-Drivers 5.1.10", "5.1.10.1"),
            ("PEAK-Drivers 5.1.6", "5.1.6.1223"),
            ("PEAK-Drivers", ""),
        ];
        assert_eq!(
            read_traces(&traces(&apps, true)),
            (Some(true), Some(Version::new(5, 1, 10)))
        );
    }

    #[test]
    fn other_peak_software_is_not_the_driver() {
        let apps = [
            ("PCAN-Explorer 7", "7.2.0.2311"),
            ("PEAK-DriversTool", "1.0.0"),
            ("Tool for PEAK-Drivers", "1.0.0"),
        ];
        assert_eq!(read_traces(&traces(&apps, false)), (Some(false), None));
        assert_eq!(read_traces(&traces(&[], false)), (Some(false), None));
    }

    /// The service could outlast an uninstalled driver, and another version of
    /// the driver could have another name. Then the library decides.
    #[test]
    fn a_service_without_an_entry_proves_nothing() {
        assert_eq!(read_traces(&traces(&[], true)), (None, None));
    }

    #[test]
    fn recommends_an_update_for_an_old_driver() {
        let (driver_installed, driver_version) = read_traces(&traces(&PC_WITH_DRIVER, true));
        let status = evaluate(&Probe {
            platform: "windows",
            os_major: Some(10),
            arch: "x86_64",
            library: Ok(LibraryInfo {
                path: PathBuf::from("PCANBasic.dll"),
                version: Some("5.0.0.1115".to_string()),
            }),
            driver_installed,
            driver_version,
            usb_adapters: vec![],
            interfaces: vec![],
            own_interfaces: vec![],
            restart_required: false,
            setup_finished: false,
        });
        assert_eq!(status.driver.state, DriverState::UpdateRecommended);
        assert_eq!(status.driver.version.as_deref(), Some("5.0.0"));
        assert_eq!(status.install_action, InstallAction::Download);
    }

    /// Before: from the report of a real PC, 2026-12-29
    #[tokio::test]
    async fn installs_on_a_pc_without_the_driver() {
        let pc = FakePc {
            traces: Mutex::new(traces(&[], false)),
            traces_after: traces(&[("PEAK-Drivers 5.1.6", "5.1.6.1223")], true),
            ..FakePc::new(InstallOutcome::Done)
        };
        let before = pc.status();
        assert_eq!(before.driver.state, DriverState::Missing);
        assert_eq!(before.install_action, InstallAction::Download);

        let (result, pc, _) = pc.install(&peak_server().await).await;
        assert_eq!(result.unwrap().result, InstallResult::Installed);
        assert_eq!(pc.status().driver.version.as_deref(), Some("5.1.6"));
    }

    #[tokio::test]
    async fn updates_an_old_driver() {
        let new = traces(&[("PEAK-Drivers 5.1.6", "5.1.6.1223")], true);
        let pc = FakePc::with_old_driver(InstallOutcome::Done, new);
        let (result, pc, _) = pc.install(&peak_server().await).await;
        assert_eq!(result.unwrap().result, InstallResult::Installed);
        assert!(pc.installer_ran());
    }

    #[tokio::test]
    async fn a_failed_update_is_not_a_success() {
        for left in [
            traces(&PC_WITH_DRIVER, true),
            // The old driver is gone, but its library is still loaded.
            traces(&[], true),
            traces(&[], false),
        ] {
            let pc = FakePc::with_old_driver(InstallOutcome::Failed(1603), left.clone());
            let (result, _, _) = pc.install(&peak_server().await).await;
            assert_eq!(
                result.unwrap_err(),
                "PEAK's installer failed with error 1603.",
                "{:?}",
                left
            );
        }
    }

    /// Only checks that Windows allows it: PCs differ in what is installed.
    #[cfg(target_os = "windows")]
    #[test]
    fn reads_traces_from_this_pc() {
        let traces = native::driver_traces().unwrap();
        assert!(!traces.apps.is_empty());
    }

    #[test]
    fn recognizes_peak_as_signer() {
        for name in [
            "PEAK - System Technik GmbH",
            "PEAK-System Technik GmbH",
            "peak -SYSTEM technik gmbh",
            " PEAK  -  System Technik GmbH ",
        ] {
            assert!(is_peak_signer(name), "{:?}", name);
        }
        for name in [
            "PEAK-System Technik GmbH Fake",
            "Fake PEAK-System Technik GmbH",
            "PEAK System Technik GmbH",
            "",
            "Microsoft Corporation",
        ] {
            assert!(!is_peak_signer(name), "{:?}", name);
        }
    }

    #[test]
    fn reads_exit_codes() {
        for (code, outcome) in [
            (0, InstallOutcome::Done),
            (3010, InstallOutcome::RestartRequired),
            (1602, InstallOutcome::Cancelled),
            (-1, InstallOutcome::Cancelled),
            (1618, InstallOutcome::Busy),
            (1603, InstallOutcome::Failed(1603)),
        ] {
            assert_eq!(read_exit(code), outcome, "{}", code);
        }
    }

    #[test]
    fn downloads_only_from_peak() {
        let is_allowed = |url: &str| peak_url_allowed(&Url::parse(url).unwrap());
        assert!(is_allowed("https://www.peak-system.com/quick/DrvSetup"));
        assert!(is_allowed("https://www.peak-system.com:443/driver.zip"));
        for url in [
            "http://www.peak-system.com/quick/DrvSetup",
            "https://peak-system.com/",
            "https://files.www.peak-system.com/",
            "https://www.peak-system.com.example.com/",
            "https://www.peak-system.com@example.com/",
            "https://user@www.peak-system.com/",
            "https://www.peak-system.com:8443/",
            "ftp://www.peak-system.com/",
        ] {
            assert!(!is_allowed(url), "{}", url);
        }
    }

    #[test]
    fn paths_get_their_usual_form() {
        for (path, usual) in [
            (r"\\?\C:\Users\me\a.exe", Some(r"C:\Users\me\a.exe")),
            (r"\\?\UNC\server\share\a.exe", Some(r"\\server\share\a.exe")),
            (r"\\?\Volume{1-2}\a.exe", None),
            (r"\\?\GLOBALROOT\Device\a.exe", None),
            (r"\Device\HarddiskVolume1\a.exe", None),
            ("", None),
        ] {
            assert_eq!(usual_path(path).as_deref(), usual, "{path}");
        }
    }

    #[test]
    fn extracts_only_the_installer() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("driver.zip");
        let dest = dir.path().join("out.exe");
        let extract = |contents: Vec<u8>, max_size| {
            std::fs::write(&archive, contents).unwrap();
            let _ = std::fs::remove_file(&dest);
            extract_installer(&archive, &dest, max_size)
        };

        extract(driver_zip(), 9).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"installer");
        // The archive never decides where the file goes.
        extract(zip_of(&[("../Setup/PeakOemDrv.exe", b"installer")]), 9).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"installer");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);

        assert!(extract(driver_zip(), 8).unwrap_err().contains("large"));
        for wrong in [
            zip_of(&[("Other.exe", b"installer")]),
            zip_of(&[("a/PeakOemDrv.exe", b"1"), ("b/PeakOemDrv.exe", b"2")]),
            b"not a zip".to_vec(),
        ] {
            assert!(extract(wrong, 9).is_err());
        }
    }

    #[tokio::test]
    async fn installs_the_driver() {
        let url = peak_server().await;
        let (result, pc, progress) = FakePc::new(InstallOutcome::Done).install(&url).await;
        assert_eq!(
            result.unwrap(),
            DriverInstall {
                result: InstallResult::Installed,
                action: InstallAction::Nothing,
                message: None,
            }
        );

        let (path, contents, could_cancel) = pc.ran.lock().take().unwrap();
        assert_eq!(path.file_name().unwrap(), "PeakOemDrv.exe");
        assert_eq!(contents, b"installer");
        assert!(!could_cancel);
        let download_folder = pc.download_folder.lock();
        assert!(!download_folder.exists(), "the folder is deleted");
        // Not the name that could be made to lead somewhere else
        let real_folder = pc.real_folder.lock();
        assert_eq!(path.parent(), Some(real_folder.as_ref().unwrap().path()));

        let mut phases: Vec<_> = progress.iter().map(|step| step.phase).collect();
        phases.dedup();
        assert_eq!(
            phases,
            [
                InstallPhase::Downloading,
                InstallPhase::Verifying,
                InstallPhase::Installing,
                InstallPhase::Checking
            ]
        );
        let size = driver_zip().len() as u64;
        assert!(progress.contains(&InstallProgress {
            phase: InstallPhase::Downloading,
            received: size,
            total: Some(size),
        }));
    }

    #[tokio::test]
    async fn never_runs_an_installer_that_is_not_certainly_from_peak() {
        let url = peak_server().await;
        for signer in [
            Err("Windows does not trust it.".to_string()),
            Ok("Microsoft Corporation".to_string()),
            Ok(String::new()),
        ] {
            let pc = FakePc {
                signer,
                ..FakePc::new(InstallOutcome::Done)
            };
            let (result, pc, _) = pc.install(&url).await;
            let result = result.unwrap();
            assert_eq!(result.result, InstallResult::NotTrusted);
            assert_eq!(result.action, InstallAction::Website);
            assert!(result.message.is_some());
            assert!(!pc.installer_ran());
        }
    }

    #[tokio::test]
    async fn never_runs_an_installer_next_to_something_unexpected() {
        let url = peak_server().await;
        let pc = FakePc {
            plants: Some("version.dll"),
            ..FakePc::new(InstallOutcome::Done)
        };
        let (result, pc, _) = pc.install(&url).await;
        let result = result.unwrap();
        assert_eq!(result.result, InstallResult::NotTrusted);
        assert!(result.message.unwrap().contains("version.dll"));
        assert!(!pc.installer_ran());

        let pc = FakePc {
            plants: Some("driver.zip"),
            ..FakePc::new(InstallOutcome::Done)
        };
        assert!(pc.install(&url).await.1.installer_ran());
    }

    #[tokio::test]
    async fn refuses_a_download_that_is_too_large() {
        let url = start(|_| Reply::Announce(400_000_001)).await;
        let (result, pc, _) = FakePc::new(InstallOutcome::Done).install(&url).await;
        assert!(result.unwrap_err().contains("larger than expected"));
        assert!(!pc.installer_ran());
    }

    #[test]
    fn a_signature_that_cannot_be_checked_is_not_called_untrusted() {
        for (status, code) in [
            // CERT_E_REVOCATION_FAILURE
            (0x800B010Eu32, "0x800B010E"),
            // CRYPT_E_NO_REVOCATION_DLL, _CHECK and CRYPT_E_REVOCATION_OFFLINE
            (0x80092011, "0x80092011"),
            (0x80092012, "0x80092012"),
            (0x80092013, "0x80092013"),
        ] {
            let reason = signature_refusal(status as i32);
            assert!(reason.contains("couldn't check the signature"), "{reason}");
            assert!(reason.contains("was not run"), "{reason}");
            assert!(reason.contains(code), "{reason}");
            assert!(!reason.contains("trust"), "{reason}");
        }
        for status in [
            // TRUST_E_NOSIGNATURE, TRUST_E_BAD_DIGEST, CERT_E_UNTRUSTEDROOT
            0x800B0100u32,
            0x80096010,
            0x800B0109,
            // CERT_E_REVOKED, CRYPT_E_REVOKED
            0x800B010C,
            0x80092010,
        ] {
            let reason = signature_refusal(status as i32);
            assert!(reason.contains("doesn't trust the signature"), "{reason}");
            assert!(reason.contains("was not run"), "{reason}");
        }
    }

    #[tokio::test]
    async fn the_check_afterwards_decides() {
        let url = peak_server().await;
        // The installer reports success, but the driver doesn't work.
        let pc = FakePc {
            installs: false,
            ..FakePc::new(InstallOutcome::Done)
        };
        let (result, pc, _) = pc.install(&url).await;
        assert_eq!(
            result.unwrap_err(),
            "PEAK's installer finished, but the driver doesn't work yet. Restart the PC, \
             then check again."
        );
        assert!(pc.installer_ran());

        // The installer reports a failure, but the driver works.
        let pc = FakePc {
            installs: true,
            ..FakePc::new(InstallOutcome::Failed(1603))
        };
        let result = pc.install(&url).await.0.unwrap();
        assert_eq!(result.result, InstallResult::Installed);

        let error = FakePc::new(InstallOutcome::Failed(1603))
            .install(&url)
            .await
            .0
            .unwrap_err();
        assert!(error.contains("1603"), "{}", error);
    }

    #[tokio::test]
    async fn waits_for_a_driver_that_starts_late() {
        let url = peak_server().await;
        let pc = Arc::new(FakePc {
            installs: false,
            ..FakePc::new(InstallOutcome::Done)
        });
        let late = pc.clone();
        let progress = move |step: InstallProgress| {
            if step.phase == InstallPhase::Checking {
                let late = late.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    late.driver_works.store(true, Ordering::Relaxed);
                });
            }
        };
        let limit = Duration::from_secs(20);
        let result = install(&pc.state, pc.clone(), &url, allowed, progress, limit).await;
        assert_eq!(result.unwrap().result, InstallResult::Installed);
    }

    #[tokio::test]
    async fn restart_required_is_remembered() {
        let url = peak_server().await;
        let (result, pc, _) = FakePc::new(InstallOutcome::RestartRequired)
            .install(&url)
            .await;
        assert_eq!(result.unwrap().result, InstallResult::RestartRequired);
        assert_eq!(pc.status().driver.state, DriverState::RestartRequired);

        // Installing again before the restart would not help.
        let again = install(&pc.state, pc.clone(), &url, allowed, |_| {}, Duration::ZERO).await;
        assert!(again.unwrap_err().contains("Restart"));
    }

    #[tokio::test]
    async fn declining_or_being_busy() {
        let url = peak_server().await;
        let (result, pc, _) = FakePc::new(InstallOutcome::Cancelled).install(&url).await;
        assert_eq!(result.unwrap().result, InstallResult::Cancelled);
        assert!(!pc.state.driver_restart_required.load(Ordering::Relaxed));

        let busy = FakePc::new(InstallOutcome::Busy).install(&url).await.0;
        assert!(busy.unwrap_err().contains("another installation"));
    }

    #[tokio::test]
    async fn cancel_while_downloading() {
        let url = start(|_| Reply::Stall(driver_zip())).await;
        let pc = Arc::new(FakePc::new(InstallOutcome::Done));
        let state = pc.state.clone();
        let progress = move |_| assert!(cancel_install(&state));
        let result = install(
            &pc.state,
            pc.clone(),
            &url,
            allowed,
            progress,
            Duration::ZERO,
        )
        .await;
        assert_eq!(result.unwrap().result, InstallResult::Cancelled);
        assert!(!pc.installer_ran());
    }

    #[tokio::test]
    async fn cancel_while_verifying() {
        let url = peak_server().await;
        let pc = FakePc {
            cancel_while_verifying: true,
            ..FakePc::new(InstallOutcome::Done)
        };
        let (result, pc, _) = pc.install(&url).await;
        assert_eq!(result.unwrap().result, InstallResult::Cancelled);
        assert!(!pc.installer_ran());
    }

    #[tokio::test]
    async fn lost_connection_can_be_retried() {
        let cut_off = AtomicBool::new(true);
        let url = start(move |_| match cut_off.swap(false, Ordering::Relaxed) {
            true => Reply::CutOff(driver_zip()),
            false => Reply::File(driver_zip()),
        })
        .await;
        let (result, pc, _) = FakePc::new(InstallOutcome::Done).install(&url).await;
        assert!(result.unwrap_err().contains("try again"));
        assert!(!pc.installer_ran());

        let again = install(&pc.state, pc.clone(), &url, allowed, |_| {}, Duration::ZERO).await;
        assert_eq!(again.unwrap().result, InstallResult::Installed);
    }

    #[tokio::test]
    async fn does_nothing_when_the_driver_works() {
        let pc = FakePc::new(InstallOutcome::Done);
        pc.driver_works.store(true, Ordering::Relaxed);
        // Nothing listens here, so a download would fail differently.
        let (result, pc, progress) = pc.install("http://127.0.0.1:1").await;
        assert!(result.unwrap_err().contains("already"));
        assert!(progress.is_empty());
        assert!(!pc.installer_ran());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_protects_the_open_file_and_refuses_it_unsigned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(INSTALLER_NAME);
        // The test program itself is a valid program without a signature.
        std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();

        let held = open_unchangeable(&path).unwrap();
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(&path, dir.path().join("other.exe")).is_err());

        // The folder can't be exchanged either.
        assert!(std::fs::rename(dir.path(), dir.path().with_extension("moved")).is_err());
        let real = native::real_path(&held).unwrap();
        assert!(!real.to_string_lossy().starts_with(r"\\?\"), "{real:?}");
        assert!(std::fs::read(&real).unwrap() == std::fs::read(&path).unwrap());

        let error = native::verified_signer(&held, &real).unwrap_err();
        // TRUST_E_NOSIGNATURE
        assert!(error.contains("0x800B0100"), "{}", error);
        drop(held);
        std::fs::remove_file(&path).unwrap();
    }

    /// The frontend reads these exact names.
    #[test]
    fn progress_serializes_as_camel_case() {
        assert_eq!(
            json!(InstallProgress {
                phase: InstallPhase::Downloading,
                received: 5,
                total: Some(10),
            }),
            json!({ "phase": "downloading", "received": 5, "total": 10 })
        );
        assert_eq!(
            json!([
                InstallPhase::Verifying,
                InstallPhase::Installing,
                InstallPhase::Checking
            ]),
            json!(["verifying", "installing", "checking"])
        );
        assert_eq!(
            json!(InstallProgress::from(InstallPhase::Checking)),
            json!({ "phase": "checking", "received": 0, "total": null })
        );
    }
}
