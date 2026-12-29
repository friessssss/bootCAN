//! Installing PEAK's driver on Windows.
//!
//! bootCAN downloads PEAK's own installer, checks that PEAK signed it and
//! starts it, after which Windows asks for permission. The steps that need
//! Windows are behind [`System`], so that everything else can be tested
//! anywhere.

use super::download::{fetch, DownloadError};
use super::{DriverInstall, DriverState, InstallAction, InstallResult, SetupStatus};
use crate::AppState;
use reqwest::Url;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use zip::ZipArchive;

/// Organizations in the certificate that may have signed the installer.
///
/// This one was read from the certificate of PEAK's DLL. The installer's own
/// signer must still be confirmed on a Windows PC with
/// scripts/windows-driver-facts.ps1. Until then, an installer signed by any
/// other name is not run, and the user is sent to PEAK's website.
const PEAK_SIGNERS: [&str; 1] = ["PEAK - System Technik GmbH"];

#[cfg(target_os = "windows")]
const DOWNLOAD_URL: &str = "https://www.peak-system.com/quick/DrvSetup";
const DOWNLOAD_HOST: &str = "www.peak-system.com";
const INSTALLER_NAME: &str = "PeakOemDrv.exe";
/// The whole download was about 182 MB in December 2026.
const MAX_INSTALLER_SIZE: u64 = 512 * 1024 * 1024;
/// Installs only the driver and PCANBasic, and never restarts the PC.
#[cfg(target_os = "windows")]
const INSTALLER_ARGUMENTS: &str = "/exenoui /passive /norestart ADDLOCAL=F_DRIVERS,F_PCANBASIC";

/// How long a new driver may take until it works
#[cfg(target_os = "windows")]
const RECHECK_FOR: Duration = Duration::from_secs(30);
const RECHECK_INTERVAL: Duration = Duration::from_secs(1);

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
    /// The organization that signed the open file `installer`, which is at
    /// `path`. An error means that Windows doesn't trust the signature.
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
            DriverState::RestartRequired => "Restart the PC to finish installing the driver.",
            _ => "The driver is already installed.",
        };
        return Err(status.driver.detail.unwrap_or_else(|| reason.to_string()));
    }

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
                    message: Some("Restart the PC to finish installing the driver.".to_string()),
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
    if becomes_ready(&system, recheck_for).await? {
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
    let archive = folder.join("driver.zip");
    let on_download = |received, total| {
        progress(InstallProgress {
            phase: InstallPhase::Downloading,
            received,
            total,
        })
    };
    match fetch(url, allowed, &archive, on_download, cancelled).await {
        Err(DownloadError::Cancelled) => return Ok(Attempt::Ran(InstallOutcome::Cancelled)),
        result => result.map_err(|e| e.to_string())?,
    }

    progress(InstallPhase::Verifying.into());
    let installer = folder.join(INSTALLER_NAME);
    let (held, signer) = {
        let (system, installer) = (system.clone(), installer.clone());
        blocking(move || {
            extract_installer(&archive, &installer, MAX_INSTALLER_SIZE)?;
            let held = open_unchangeable(&installer)
                .map_err(|e| format!("Could not open PEAK's installer: {}", e))?;
            let signer = system.signer(&held, &installer);
            Ok::<_, String>((held, signer))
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
    let outcome = blocking(move || {
        let outcome = system.run(&installer);
        // Until here, nothing could replace the file that was checked.
        drop(held);
        outcome
    })
    .await??;
    log::info!("PEAK's installer ended: {:?}", outcome);
    Ok(Attempt::Ran(outcome))
}

/// Checks at least once.
async fn becomes_ready(system: &Arc<impl System>, limit: Duration) -> Result<bool, String> {
    let start = Instant::now();
    loop {
        if current_status(system).await?.driver.state == DriverState::Ready {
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

#[cfg(target_os = "windows")]
mod native {
    use super::super::{evaluate, probe, SetupStatus};
    use super::{read_exit, InstallOutcome, System, INSTALLER_ARGUMENTS};
    use crate::AppState;
    use std::fs::File;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use tauri::{AppHandle, Manager};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{
        ERROR_CANCELLED, HANDLE, HWND, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows::Win32::Security::Cryptography::{
        szOID_ORGANIZATION_NAME, CertGetNameStringW, CERT_NAME_ATTR_TYPE,
    };
    use windows::Win32::Security::WinTrust::{
        WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
        WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2,
        WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
        SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    pub struct ThisPc {
        pub app: AppHandle,
        pub state: AppState,
        pub config_dir: PathBuf,
    }

    impl System for ThisPc {
        fn status(&self) -> SetupStatus {
            evaluate(&probe(&self.state, &self.config_dir))
        }

        fn signer(&self, installer: &File, path: &Path) -> Result<String, String> {
            verified_signer(installer, path)
        }

        fn run(&self, installer: &Path) -> Result<InstallOutcome, String> {
            // Windows shows its question in front of this window.
            let window = self
                .app
                .get_webview_window("main")
                .and_then(|window| window.hwnd().ok())
                .unwrap_or_default();
            run_elevated(installer, INSTALLER_ARGUMENTS, window)
        }
    }

    /// The organization that signed the open file `file`. An error means that
    /// Windows doesn't trust the signature, or can't tell whether it was
    /// revoked.
    pub fn verified_signer(file: &File, path: &Path) -> Result<String, String> {
        let path = HSTRING::from(path.as_os_str());
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(path.as_ptr()),
            hFile: HANDLE(file.as_raw_handle()),
            ..Default::default()
        };
        let mut data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
            dwStateAction: WTD_STATEACTION_VERIFY,
            dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
            ..Default::default()
        };
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        // Stands for "no user to ask".
        let no_window = HWND(INVALID_HANDLE_VALUE.0);

        // SAFETY: `data`, and the path and file it points to, are valid and
        // outlive both calls. The second call releases what the first one
        // allocated, after the last use of it.
        let (status, signer) = unsafe {
            let status = WinVerifyTrust(no_window, &mut action, (&raw mut data).cast());
            let signer = (status == 0)
                .then(|| signer_organization(data.hWVTStateData))
                .flatten();
            data.dwStateAction = WTD_STATEACTION_CLOSE;
            WinVerifyTrust(no_window, &mut action, (&raw mut data).cast());
            (status, signer)
        };
        if status != 0 {
            return Err(format!(
                "Windows doesn't trust the signature of the downloaded installer, so it was \
                 not run. (0x{:08X})",
                status
            ));
        }
        signer.ok_or_else(|| {
            "bootCAN could not read who signed the downloaded installer, so it was not run."
                .to_string()
        })
    }

    /// Reads the certificate that Windows has just verified, instead of reading
    /// the file again.
    ///
    /// # Safety
    /// `state` must come from a successful WinVerifyTrust call and not be
    /// closed yet.
    unsafe fn signer_organization(state: HANDLE) -> Option<String> {
        // SAFETY: each pointer is checked before use, and they all stay valid
        // until `state` is closed.
        unsafe {
            let provider = WTHelperProvDataFromStateData(state);
            if provider.is_null() {
                return None;
            }
            let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
            if signer.is_null() {
                return None;
            }
            // The first certificate of the chain is the signer's own.
            let certificate = WTHelperGetProvCertFromChain(signer, 0);
            if certificate.is_null() || (*certificate).pCert.is_null() {
                return None;
            }
            let certificate = (*certificate).pCert;

            let organization = Some(szOID_ORGANIZATION_NAME.0.cast());
            // Both lengths include the NUL at the end.
            let length =
                CertGetNameStringW(certificate, CERT_NAME_ATTR_TYPE, 0, organization, None);
            let mut name = vec![0u16; length as usize];
            CertGetNameStringW(
                certificate,
                CERT_NAME_ATTR_TYPE,
                0,
                organization,
                Some(&mut name),
            );
            name.pop();
            String::from_utf16(&name).ok()
        }
    }

    /// Starts `program` as administrator, for which Windows asks the user, and
    /// waits for it to end.
    fn run_elevated(
        program: &Path,
        arguments: &str,
        window: HWND,
    ) -> Result<InstallOutcome, String> {
        let program = HSTRING::from(program.as_os_str());
        let arguments = HSTRING::from(arguments);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            hwnd: window,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(program.as_ptr()),
            lpParameters: PCWSTR(arguments.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };

        // SAFETY: `info` and its strings are valid during the call. COM is
        // released on the same thread, only if it was set up here.
        let started = unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let started = ShellExecuteExW(&mut info);
            if com.is_ok() {
                CoUninitialize();
            }
            started
        };
        match started {
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {
                return Ok(InstallOutcome::Cancelled)
            }
            result => result.map_err(|e| format!("Could not start PEAK's installer: {}", e))?,
        }
        if info.hProcess.is_invalid() {
            return Err("Could not follow PEAK's installer.".to_string());
        }

        // SAFETY: SEE_MASK_NOCLOSEPROCESS makes this handle ours to close, and
        // it stays open until the end of the function.
        let (_process, waited, exit) = unsafe {
            let process = OwnedHandle::from_raw_handle(info.hProcess.0);
            let waited = WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 0;
            let exit = GetExitCodeProcess(info.hProcess, &mut code).map(|()| code);
            (process, waited, exit)
        };
        match exit {
            Ok(code) if waited == WAIT_OBJECT_0 => Ok(read_exit(code as i32)),
            Ok(_) => Err("Could not wait for PEAK's installer to end.".to_string()),
            Err(e) => Err(format!("Could not read how PEAK's installer ended: {}", e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::download::test_server::{allowed, start, Reply};
    use super::super::{cancel_install, evaluate, Probe};
    use super::*;
    use crate::hal::library_search::{LibraryInfo, LoadFailure};
    use parking_lot::Mutex;
    use serde_json::json;
    use std::io::{Cursor, Write};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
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
        state: AppState,
        /// Pressing Cancel while the signature is checked
        cancel_while_verifying: bool,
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
                state: AppState::default(),
                cancel_while_verifying: false,
                ran: Mutex::new(None),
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
                driver_installed: None,
                driver_version: None,
                usb_adapters: vec![],
                interfaces: vec![],
                own_interfaces: vec![],
                restart_required: self.state.driver_restart_required.load(Ordering::Relaxed),
                setup_finished: false,
            })
        }

        fn signer(&self, mut installer: &File, path: &Path) -> Result<String, String> {
            assert!(path.is_file());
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
        assert!(!path.parent().unwrap().exists(), "the folder is deleted");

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
    async fn the_check_afterwards_decides() {
        let url = peak_server().await;
        // The installer reports success, but the driver doesn't work.
        let pc = FakePc {
            installs: false,
            ..FakePc::new(InstallOutcome::Done)
        };
        assert!(pc.install(&url).await.0.is_err());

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

        let error = native::verified_signer(&held, &path).unwrap_err();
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
