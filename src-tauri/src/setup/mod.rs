//! First-launch driver setup: is this computer ready for CAN, and if not,
//! what would fix it?
//!
//! [`probe`] collects the facts and [`evaluate`] decides what they mean, so
//! the rules can be tested without a driver or an adapter. Nothing here opens
//! a CAN channel.

// Windows only, but tested on every system
#[cfg(any(target_os = "windows", test))]
pub mod download;
#[cfg(target_os = "macos")]
pub mod macos;
mod shared_check;
pub mod usb;
#[cfg(any(target_os = "windows", test))]
pub mod windows;

use crate::core::settings;
use crate::hal::library_search::{LibraryInfo, LoadFailure, Rejection};
use crate::hal::traits::{enumerate_interfaces, InterfaceInfo};
use crate::AppState;
use semver::Version;
use serde::Serialize;
pub use shared_check::SharedCheck;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager, State};
use usb::UsbAdapter;

/// Older Windows drivers work, but this one fixed security problems.
const RECOMMENDED_DRIVER: Version = Version::new(5, 1, 4);
/// The newest Windows driver known to bootCAN. Running PEAK's installer again
/// for a version that is already installed may not repair it, so from this
/// version on bootCAN opens PEAK's page instead.
const NEWEST_KNOWN_DRIVER: Version = Version::new(5, 1, 6);

const OLDEST_WINDOWS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DriverState {
    Ready,
    /// Works, but a newer version should be installed.
    UpdateRecommended,
    Missing,
    TooOld,
    /// Present, but can't be used.
    Broken,
    /// The installer needs the computer to restart before the driver works.
    RestartRequired,
    /// bootCAN can't install the driver on this computer.
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AdapterState {
    None,
    WaitingForDriver,
    /// Plugged in, but the working driver doesn't list it.
    NotResponding,
    /// Used by another app.
    InUse,
    Ready,
}

/// What fixes the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallAction {
    /// Install the copy that comes with bootCAN.
    Bundled,
    /// Download and run PEAK's installer.
    Download,
    /// Open PEAK's website.
    Website,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverStatus {
    pub state: DriverState,
    pub version: Option<String>,
    pub location: Option<String>,
    /// Why the driver can't be used.
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterStatus {
    pub state: AdapterState,
    pub model: Option<String>,
    /// Only the first channel of this adapter works on this system.
    pub first_channel_only: bool,
    /// The interface to connect to, as listed by `get_interfaces`.
    pub interface_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    /// "macos", "windows" or "linux"
    pub platform: String,
    pub driver: DriverStatus,
    pub adapter: AdapterStatus,
    pub install_action: InstallAction,
    pub show_on_launch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
// Only Windows uses all of them.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum InstallResult {
    /// On Windows, a fresh check has confirmed that the driver works.
    Installed,
    RestartRequired,
    /// By the user, in bootCAN or in Windows.
    Cancelled,
    /// The downloaded installer is not certain to be PEAK's, so it was not run.
    NotTrusted,
}

/// How an install ended. Anything else that goes wrong is an error, after
/// which trying again makes sense.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverInstall {
    pub result: InstallResult,
    /// What the user can do next.
    pub action: InstallAction,
    pub message: Option<String>,
}

/// Everything [`evaluate`] needs to know about this computer.
#[derive(Debug, Clone)]
pub struct Probe {
    /// As in `std::env::consts::OS`
    pub platform: &'static str,
    /// Major version of macOS or Windows (Windows 11 calls itself 10), if known
    pub os_major: Option<u32>,
    /// As in `std::env::consts::ARCH`. On Windows this is the computer's own
    /// architecture, even when it emulates bootCAN's. Elsewhere it is the one
    /// bootCAN was built for.
    pub arch: &'static str,
    pub library: Result<LibraryInfo, LoadFailure>,
    /// Windows only. None means unknown.
    pub driver_installed: Option<bool>,
    /// Windows only. None means unknown.
    pub driver_version: Option<Version>,
    pub usb_adapters: Vec<UsbAdapter>,
    /// Hardware interfaces the driver lists
    pub interfaces: Vec<InterfaceInfo>,
    /// Ids of the interfaces bootCAN itself has open
    pub own_interfaces: Vec<String>,
    /// A driver installer asked for a restart since bootCAN started.
    pub restart_required: bool,
    pub setup_finished: bool,
}

/// Decides what the facts mean and what would help.
pub fn evaluate(probe: &Probe) -> SetupStatus {
    let (driver, install_action) = evaluate_driver(probe);
    let adapter = evaluate_adapter(probe, driver.state);
    SetupStatus {
        platform: probe.platform.to_string(),
        driver,
        adapter,
        install_action,
        // Linux has nothing to set up.
        show_on_launch: !probe.setup_finished && matches!(probe.platform, "macos" | "windows"),
    }
}

fn evaluate_driver(probe: &Probe) -> (DriverStatus, InstallAction) {
    let mut driver = match &probe.library {
        Ok(library) => DriverStatus {
            state: DriverState::Ready,
            version: library.version.clone(),
            location: Some(library.path.display().to_string()),
            detail: None,
        },
        Err(failure) => unusable_library(failure),
    };
    let action = match probe.platform {
        "macos" if driver.state == DriverState::Ready => InstallAction::Nothing,
        "macos" => InstallAction::Bundled,
        "windows" => {
            // The library reports its own version, which is not the driver's.
            driver.version = probe.driver_version.as_ref().map(Version::to_string);
            let (state, action) = evaluate_windows_driver(probe);
            driver.state = state;
            if state == DriverState::Unsupported {
                driver.detail = Some(
                    "bootCAN can only install the driver on Windows 10 or 11 with an \
                     Intel or AMD (x64) processor."
                        .to_string(),
                );
            } else if state == DriverState::Broken && driver.detail.is_none() {
                driver.detail =
                    Some("PCANBasic.dll, which comes with the driver, is missing.".to_string());
            }
            action
        }
        // The driver is part of Linux.
        _ => {
            driver = DriverStatus {
                state: DriverState::Ready,
                version: None,
                location: None,
                detail: None,
            };
            InstallAction::Nothing
        }
    };
    (driver, action)
}

/// Describes the first copy that was found, which is the one bootCAN prefers.
fn unusable_library(failure: &LoadFailure) -> DriverStatus {
    let Some((path, rejection)) = failure.rejected.first() else {
        return DriverStatus {
            state: DriverState::Missing,
            version: None,
            location: None,
            detail: None,
        };
    };
    let (state, version) = match rejection {
        Rejection::TooOld { version } => (DriverState::TooOld, Some(version.clone())),
        Rejection::Unusable { .. } => (DriverState::Broken, None),
    };
    DriverStatus {
        state,
        version,
        location: Some(path.display().to_string()),
        detail: Some(rejection.to_string()),
    }
}

fn evaluate_windows_driver(probe: &Probe) -> (DriverState, InstallAction) {
    if probe.restart_required {
        return (DriverState::RestartRequired, InstallAction::Nothing);
    }
    if probe.arch != "x86_64" || probe.os_major.is_some_and(|major| major < OLDEST_WINDOWS) {
        return (DriverState::Unsupported, InstallAction::Website);
    }
    let version = probe.driver_version.as_ref();
    match (probe.library.is_ok(), probe.driver_installed) {
        (_, Some(false)) | (false, None) => (DriverState::Missing, InstallAction::Download),
        (true, _) if version.is_some_and(|v| *v < RECOMMENDED_DRIVER) => {
            (DriverState::UpdateRecommended, InstallAction::Download)
        }
        (true, _) => (DriverState::Ready, InstallAction::Nothing),
        (false, Some(true)) if version.is_some_and(|v| *v < NEWEST_KNOWN_DRIVER) => {
            (DriverState::Broken, InstallAction::Download)
        }
        (false, Some(true)) => (DriverState::Broken, InstallAction::Website),
    }
}

fn evaluate_adapter(probe: &Probe, driver: DriverState) -> AdapterStatus {
    let is_own = |interface: &&InterfaceInfo| probe.own_interfaces.contains(&interface.id);
    let usable = probe
        .interfaces
        .iter()
        .find(|interface| interface.available)
        .or_else(|| probe.interfaces.iter().find(is_own));

    let (state, interface) = if usable.is_some() {
        (AdapterState::Ready, usable)
    } else if let Some(occupied) = probe.interfaces.first() {
        (AdapterState::InUse, Some(occupied))
    } else if probe.usb_adapters.is_empty() {
        (AdapterState::None, None)
    } else if matches!(driver, DriverState::Ready | DriverState::UpdateRecommended) {
        (AdapterState::NotResponding, None)
    } else {
        (AdapterState::WaitingForDriver, None)
    };

    let model = match interface {
        Some(interface) => Some(interface_model(interface, &probe.usb_adapters)),
        None => probe.usb_adapters.first().map(|usb| usb.model.clone()),
    };
    AdapterStatus {
        state,
        first_channel_only: probe.platform == "macos"
            && model.as_deref() == Some("PCAN-USB Pro FD"),
        model,
        interface_id: interface.map(|interface| interface.id.clone()),
    }
}

/// With a single adapter plugged in, USB tells for certain which one it is.
/// Otherwise the driver's name is used, without the channel number.
fn interface_model(interface: &InterfaceInfo, usb_adapters: &[UsbAdapter]) -> String {
    match usb_adapters {
        [only] if only.model != usb::UNKNOWN_MODEL => only.model.clone(),
        _ => match interface.name.split_once(" (ch ") {
            Some((model, _)) => model.to_string(),
            None => interface.name.clone(),
        },
    }
}

/// Collects the facts about this computer. Blocks while it talks to USB and
/// the driver.
fn probe(state: &AppState, config_dir: &Path) -> Probe {
    let (driver_installed, driver_version) = installed_windows_driver();
    // Before the interfaces, so that anything found here had the chance to be
    // listed there too.
    let library = load_library();
    let usb_adapters = usb::attached_adapters();
    // A net can connect or disconnect while the interfaces are listed. Asking
    // before and after keeps its channel from looking like another app's.
    let mut own_interfaces = held_interfaces(state);
    let interfaces = enumerate_interfaces()
        .into_iter()
        .filter(|interface| interface.interface_type != "virtual")
        .collect();
    own_interfaces.extend(held_interfaces(state));

    Probe {
        platform: std::env::consts::OS,
        os_major: os_major(),
        arch: native_arch(),
        library,
        driver_installed,
        driver_version,
        usb_adapters,
        interfaces,
        own_interfaces,
        restart_required: state.driver_restart_required.load(Ordering::Relaxed),
        setup_finished: settings::load(config_dir).setup_finished,
    }
}

/// Whether PEAK's Windows driver is installed, and its version. None means
/// unknown, and the setup status then depends on the library alone.
#[cfg(target_os = "windows")]
fn installed_windows_driver() -> (Option<bool>, Option<Version>) {
    windows::installed_driver()
}

#[cfg(not(target_os = "windows"))]
fn installed_windows_driver() -> (Option<bool>, Option<Version>) {
    (None, None)
}

/// Ids of the interfaces that bootCAN's own nets have open.
fn held_interfaces(state: &AppState) -> Vec<String> {
    // A net that is still connecting keeps its channel locked, so the net list
    // must not stay locked while waiting for it.
    let channels = state.channel_manager.read().channels();
    channels
        .iter()
        .filter_map(|channel| channel.read().held_interface().map(str::to_string))
        .collect()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn load_library() -> Result<LibraryInfo, LoadFailure> {
    crate::hal::pcbusb::PcbusbApi::load_state()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn load_library() -> Result<LibraryInfo, LoadFailure> {
    Err(LoadFailure { rejected: vec![] })
}

#[cfg(target_os = "macos")]
fn os_major() -> Option<u32> {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: the name is NUL-terminated and `len` is the size of `buf`.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return None;
    }
    let version = std::ffi::CStr::from_bytes_until_nul(&buf).ok()?;
    version.to_str().ok()?.split('.').next()?.parse().ok()
}

/// The real version, whichever versions the app's manifest lists.
#[cfg(target_os = "windows")]
fn os_major() -> Option<u32> {
    use ::windows::Wdk::System::SystemServices::RtlGetVersion;
    use ::windows::Win32::System::SystemInformation::OSVERSIONINFOW;

    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is valid and its size is set.
    let status = unsafe { RtlGetVersion(&mut info) };
    status.is_ok().then_some(info.dwMajorVersion)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_major() -> Option<u32> {
    None
}

/// An x64 build can run emulated on an ARM PC, where most ways of asking
/// report x64. IsWow64Process2 reports the PC itself. It is looked up at runtime
/// because the first Windows 10 release doesn't have it, and Windows doesn't
/// start a program that is linked to a missing function.
#[cfg(target_os = "windows")]
fn native_arch() -> &'static str {
    use ::windows::core::{s, w, BOOL};
    use ::windows::Win32::Foundation::HANDLE;
    use ::windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use ::windows::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64,
    };
    use ::windows::Win32::System::Threading::GetCurrentProcess;

    type IsWow64Process2 =
        unsafe extern "system" fn(HANDLE, *mut IMAGE_FILE_MACHINE, *mut IMAGE_FILE_MACHINE) -> BOOL;

    // SAFETY: both names are NUL-terminated, and kernel32 is never unloaded.
    let function = unsafe {
        GetModuleHandleW(w!("kernel32.dll"))
            .ok()
            .and_then(|kernel32| GetProcAddress(kernel32, s!("IsWow64Process2")))
    };
    let Some(function) = function else {
        return std::env::consts::ARCH;
    };
    // SAFETY: this is the documented signature of the function.
    let is_wow64_process2: IsWow64Process2 = unsafe { std::mem::transmute(function) };

    let mut process = IMAGE_FILE_MACHINE::default();
    let mut native = IMAGE_FILE_MACHINE::default();
    // SAFETY: both pointers are valid, and the handle needs no closing.
    let result = unsafe { is_wow64_process2(GetCurrentProcess(), &mut process, &mut native) };
    match (result.ok(), native) {
        (Ok(()), IMAGE_FILE_MACHINE_AMD64) => "x86_64",
        (Ok(()), IMAGE_FILE_MACHINE_ARM64) => "aarch64",
        (Ok(()), _) => "other",
        (Err(e), _) => {
            log::warn!("Could not read the PC's architecture: {}", e);
            std::env::consts::ARCH
        }
    }
}

/// Only matters on Windows.
#[cfg(not(target_os = "windows"))]
fn native_arch() -> &'static str {
    std::env::consts::ARCH
}

pub(crate) fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map_err(|e| format!("Could not find the settings folder: {}", e))
}

/// Check the driver and the adapter. Never opens a CAN channel.
#[tauri::command]
pub async fn get_setup_status(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<SetupStatus, String> {
    let config_dir = config_dir(&app)?;
    let shared = state.setup_check.clone();
    let state = state.inner().clone();
    shared
        .status(move || evaluate(&probe(&state, &config_dir)))
        .await
}

/// Don't show the setup screen on launch again
#[tauri::command]
pub async fn finish_setup(app: AppHandle) -> Result<(), String> {
    settings::update(&config_dir(&app)?, |settings| {
        settings.setup_finished = true;
    })
}

/// Install the driver. On a Mac, whether it works afterwards is for
/// `get_setup_status` to say.
///
/// On Windows this takes minutes and reports `driver-install-progress`.
#[tauri::command]
pub async fn install_driver(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<DriverInstall, String> {
    let _installing = begin_install(&state)?;
    let result = install_for_this_system(&state, app).await;
    state.setup_check.computer_changed();
    result
}

/// The license of the driver that comes with bootCAN, which installing it
/// accepts. Taken from the package itself, so it needs no internet.
#[tauri::command]
pub async fn get_bundled_driver_license(app: AppHandle) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    return tokio::task::spawn_blocking(move || macos::bundled_license(&app))
        .await
        .map_err(|e| format!("Could not read the license: {}", e))?;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("No driver comes with bootCAN on this system.".to_string())
    }
}

/// Cancel the running driver install. Returns false if there is none, or if
/// PEAK's installer has already been started: only its own window can stop it
/// then.
#[tauri::command]
pub fn cancel_driver_install(state: State<'_, AppState>) -> bool {
    cancel_install(&state)
}

fn cancel_install(state: &AppState) -> bool {
    match &*state.driver_install_cancel.lock() {
        // Unlike `send`, this also works while nothing is waiting for it.
        Some(cancel) => {
            cancel.send_replace(true);
            true
        }
        None => false,
    }
}

/// Only one install at a time: the lock must be held until it is over. An
/// update of bootCAN holds it too.
pub(crate) fn begin_install(state: &AppState) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
    state.driver_install.try_lock().map_err(|_| {
        "The driver is already being installed, or bootCAN is being updated.".to_string()
    })
}

#[cfg(target_os = "macos")]
async fn install_for_this_system(
    _state: &AppState,
    app: AppHandle,
) -> Result<DriverInstall, String> {
    tokio::task::spawn_blocking(move || macos::install_bundled(&app))
        .await
        .map_err(|e| format!("Could not install the driver: {}", e))??;
    Ok(DriverInstall {
        result: InstallResult::Installed,
        action: InstallAction::Nothing,
        message: None,
    })
}

#[cfg(target_os = "windows")]
async fn install_for_this_system(
    state: &AppState,
    app: AppHandle,
) -> Result<DriverInstall, String> {
    windows::install_from_peak(state, app).await
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
async fn install_for_this_system(
    _state: &AppState,
    _app: AppHandle,
) -> Result<DriverInstall, String> {
    Err("bootCAN can't install the driver on this system.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use AdapterState as Adapter;
    use DriverState as Driver;
    use InstallAction as Action;

    fn not_found() -> Result<LibraryInfo, LoadFailure> {
        Err(LoadFailure { rejected: vec![] })
    }

    fn rejected(path: &str, rejection: Rejection) -> Result<LibraryInfo, LoadFailure> {
        Err(LoadFailure {
            rejected: vec![(PathBuf::from(path), rejection)],
        })
    }

    fn working(version: &str) -> Result<LibraryInfo, LoadFailure> {
        Ok(LibraryInfo {
            path: PathBuf::from("/lib/pcan"),
            version: Some(version.to_string()),
        })
    }

    /// A Mac with nothing installed and nothing plugged in.
    fn mac() -> Probe {
        Probe {
            platform: "macos",
            os_major: Some(15),
            arch: "aarch64",
            library: not_found(),
            driver_installed: None,
            driver_version: None,
            usb_adapters: vec![],
            interfaces: vec![],
            own_interfaces: vec![],
            restart_required: false,
            setup_finished: false,
        }
    }

    /// Windows x64 with a driver of this version and a working DLL.
    fn windows(driver_version: Version) -> Probe {
        Probe {
            platform: "windows",
            os_major: Some(10),
            arch: "x86_64",
            library: working("4.10.1.968"),
            driver_installed: Some(true),
            driver_version: Some(driver_version),
            ..mac()
        }
    }

    fn plugged_in(product_id: u16) -> Vec<UsbAdapter> {
        vec![UsbAdapter {
            product_id,
            model: usb::model_name(product_id),
        }]
    }

    fn channel(number: u32, model: &str, available: bool) -> InterfaceInfo {
        InterfaceInfo {
            id: format!("pcan_usb{}", number),
            name: format!("{} (ch {})", model, number),
            interface_type: "pcan".to_string(),
            available,
            ..Default::default()
        }
    }

    #[track_caller]
    fn check(probe: &Probe, driver: Driver, adapter: Adapter, action: Action) -> SetupStatus {
        let status = evaluate(probe);
        assert_eq!(
            (
                status.driver.state,
                status.adapter.state,
                status.install_action
            ),
            (driver, adapter, action)
        );
        status
    }

    #[test]
    fn mac_with_nothing() {
        let status = check(&mac(), Driver::Missing, Adapter::None, Action::Bundled);
        assert_eq!(status.platform, "macos");
        assert_eq!(status.driver.detail, None);
        assert_eq!(status.adapter.model, None);
    }

    #[test]
    fn mac_adapter_waits_for_the_driver() {
        let probe = Probe {
            usb_adapters: plugged_in(0x0012),
            ..mac()
        };
        let status = check(
            &probe,
            Driver::Missing,
            Adapter::WaitingForDriver,
            Action::Bundled,
        );
        assert_eq!(status.adapter.model.as_deref(), Some("PCAN-USB FD"));
        assert_eq!(status.adapter.interface_id, None);
    }

    #[test]
    fn mac_old_library() {
        let probe = Probe {
            library: rejected(
                "/usr/local/lib/libPCBUSB.dylib",
                Rejection::TooOld {
                    version: "0.11.0".to_string(),
                },
            ),
            ..mac()
        };
        let driver = check(&probe, Driver::TooOld, Adapter::None, Action::Bundled).driver;
        assert_eq!(driver.version.as_deref(), Some("0.11.0"));
        assert_eq!(
            driver.location.as_deref(),
            Some("/usr/local/lib/libPCBUSB.dylib")
        );
        assert!(driver.detail.unwrap().contains("0.12.2"));
    }

    #[test]
    fn mac_unusable_library() {
        let probe = Probe {
            library: rejected(
                "/usr/local/lib/libPCBUSB.dylib",
                Rejection::Unusable {
                    reason: "wrong architecture".to_string(),
                },
            ),
            ..mac()
        };
        let driver = check(&probe, Driver::Broken, Adapter::None, Action::Bundled).driver;
        assert_eq!(driver.detail.as_deref(), Some("wrong architecture"));
        assert_eq!(
            driver.location.as_deref(),
            Some("/usr/local/lib/libPCBUSB.dylib")
        );
    }

    #[test]
    fn mac_ready_with_pro_fd() {
        let probe = Probe {
            library: working("0.13.1"),
            usb_adapters: plugged_in(0x0011),
            interfaces: vec![channel(1, "PCAN-USB Pro FD", true)],
            ..mac()
        };
        let status = check(&probe, Driver::Ready, Adapter::Ready, Action::Nothing);
        assert_eq!(status.driver.version.as_deref(), Some("0.13.1"));
        assert_eq!(status.driver.location.as_deref(), Some("/lib/pcan"));
        assert_eq!(status.adapter.model.as_deref(), Some("PCAN-USB Pro FD"));
        assert_eq!(status.adapter.interface_id.as_deref(), Some("pcan_usb1"));
        assert!(status.adapter.first_channel_only);
    }

    #[test]
    fn first_channel_only_is_about_the_pro_fd_on_a_mac() {
        let mut probe = Probe {
            library: working("0.13.1"),
            usb_adapters: plugged_in(0x0012),
            interfaces: vec![channel(1, "PCAN-USB FD", true)],
            ..mac()
        };
        assert!(!evaluate(&probe).adapter.first_channel_only);

        probe = Probe {
            usb_adapters: plugged_in(0x0011),
            interfaces: vec![channel(1, "PCAN-USB Pro FD", true)],
            ..windows(NEWEST_KNOWN_DRIVER)
        };
        assert!(!evaluate(&probe).adapter.first_channel_only);
    }

    #[test]
    fn only_one_install_at_a_time() {
        let state = AppState::default();
        let first = begin_install(&state).unwrap();
        assert!(begin_install(&state).is_err());
        drop(first);
        assert!(begin_install(&state).is_ok());
    }

    #[test]
    fn windows_dll_without_driver() {
        let probe = Probe {
            driver_installed: Some(false),
            driver_version: None,
            usb_adapters: plugged_in(0x0012),
            ..windows(NEWEST_KNOWN_DRIVER)
        };
        check(
            &probe,
            Driver::Missing,
            Adapter::WaitingForDriver,
            Action::Download,
        );
    }

    #[test]
    fn windows_driver_without_dll() {
        for (version, action) in [
            (Some(Version::new(5, 1, 5)), Action::Download),
            (Some(NEWEST_KNOWN_DRIVER), Action::Website),
            (Some(Version::new(5, 2, 0)), Action::Website),
            // It could be the newest, so don't risk running the installer.
            (None, Action::Website),
        ] {
            let probe = Probe {
                library: not_found(),
                driver_version: version,
                ..windows(NEWEST_KNOWN_DRIVER)
            };
            let status = check(&probe, Driver::Broken, Adapter::None, action);
            assert!(status.driver.detail.is_some());
        }
    }

    #[test]
    fn windows_driver_versions_that_work() {
        for (version, state, action) in [
            ((5, 1, 3), Driver::UpdateRecommended, Action::Download),
            ((5, 1, 4), Driver::Ready, Action::Nothing),
            ((5, 1, 6), Driver::Ready, Action::Nothing),
        ] {
            let probe = Probe {
                interfaces: vec![channel(1, "PCAN-USB FD", true)],
                ..windows(Version::new(version.0, version.1, version.2))
            };
            let status = check(&probe, state, Adapter::Ready, action);
            // The driver's version, not the DLL's.
            assert_eq!(
                status.driver.version,
                Some(format!("{}.{}.{}", version.0, version.1, version.2))
            );
        }
    }

    #[test]
    fn windows_with_unknown_driver_goes_by_the_library() {
        let mut probe = Probe {
            driver_installed: None,
            driver_version: None,
            ..windows(NEWEST_KNOWN_DRIVER)
        };
        let status = check(&probe, Driver::Ready, Adapter::None, Action::Nothing);
        assert_eq!(status.driver.version, None);

        probe.library = not_found();
        check(&probe, Driver::Missing, Adapter::None, Action::Download);

        probe.library = rejected(
            "PCANBasic.dll",
            Rejection::Unusable {
                reason: "damaged".to_string(),
            },
        );
        let status = check(&probe, Driver::Missing, Adapter::None, Action::Download);
        assert_eq!(status.driver.detail.as_deref(), Some("damaged"));
    }

    #[test]
    fn unsupported_windows() {
        let arm = Probe {
            arch: "aarch64",
            ..windows(NEWEST_KNOWN_DRIVER)
        };
        let old = Probe {
            os_major: Some(6),
            ..windows(NEWEST_KNOWN_DRIVER)
        };
        for probe in [arm, old] {
            let status = check(&probe, Driver::Unsupported, Adapter::None, Action::Website);
            assert!(status.driver.detail.is_some());
        }
        // Not knowing the version is no reason to refuse.
        let unknown = Probe {
            os_major: None,
            ..windows(NEWEST_KNOWN_DRIVER)
        };
        check(&unknown, Driver::Ready, Adapter::None, Action::Nothing);
    }

    #[test]
    fn adapter_the_driver_does_not_list() {
        for working_driver in [
            Probe {
                library: working("0.13.1"),
                ..mac()
            },
            windows(NEWEST_KNOWN_DRIVER),
        ] {
            let probe = Probe {
                usb_adapters: plugged_in(0x0012),
                ..working_driver
            };
            let status = check(
                &probe,
                Driver::Ready,
                Adapter::NotResponding,
                Action::Nothing,
            );
            assert_eq!(status.adapter.model.as_deref(), Some("PCAN-USB FD"));
        }
    }

    #[test]
    fn occupied_channel_is_in_use_unless_bootcan_holds_it() {
        let mut probe = Probe {
            library: working("0.13.1"),
            usb_adapters: plugged_in(0x0012),
            interfaces: vec![channel(1, "PCAN-USB FD", false)],
            ..mac()
        };
        check(&probe, Driver::Ready, Adapter::InUse, Action::Nothing);

        probe.own_interfaces = vec!["pcan_usb1".to_string()];
        check(&probe, Driver::Ready, Adapter::Ready, Action::Nothing);
    }

    #[test]
    fn a_free_channel_is_preferred() {
        let probe = Probe {
            library: working("0.13.1"),
            interfaces: vec![
                channel(1, "PCAN-USB", false),
                channel(2, "PCAN-USB Pro", false),
                channel(3, "PCAN-USB FD", true),
            ],
            own_interfaces: vec!["pcan_usb2".to_string()],
            ..mac()
        };
        let adapter = check(&probe, Driver::Ready, Adapter::Ready, Action::Nothing).adapter;
        assert_eq!(adapter.interface_id.as_deref(), Some("pcan_usb3"));
        assert_eq!(adapter.model.as_deref(), Some("PCAN-USB FD"));
    }

    #[test]
    fn restart_required() {
        for library in [not_found(), working("4.10.1.968")] {
            let probe = Probe {
                library,
                usb_adapters: plugged_in(0x0012),
                restart_required: true,
                ..windows(NEWEST_KNOWN_DRIVER)
            };
            check(
                &probe,
                Driver::RestartRequired,
                Adapter::WaitingForDriver,
                Action::Nothing,
            );
        }
    }

    #[test]
    fn linux_needs_no_setup() {
        let probe = Probe {
            platform: "linux",
            ..mac()
        };
        let status = check(&probe, Driver::Ready, Adapter::None, Action::Nothing);
        assert!(!status.show_on_launch);
    }

    #[test]
    fn shown_on_launch_until_finished() {
        for ready in [mac(), windows(NEWEST_KNOWN_DRIVER)] {
            assert!(evaluate(&ready).show_on_launch);
            let finished = Probe {
                setup_finished: true,
                ..ready
            };
            assert!(!evaluate(&finished).show_on_launch);
        }
    }

    /// The frontend reads these exact names.
    #[test]
    fn serializes_as_camel_case() {
        let probe = Probe {
            library: working("0.13.1"),
            interfaces: vec![channel(1, "PCAN-USB FD", false)],
            ..mac()
        };
        assert_eq!(
            serde_json::to_value(evaluate(&probe)).unwrap(),
            json!({
                "platform": "macos",
                "driver": {
                    "state": "ready",
                    "version": "0.13.1",
                    "location": "/lib/pcan",
                    "detail": null
                },
                "adapter": {
                    "state": "inUse",
                    "model": "PCAN-USB FD",
                    "firstChannelOnly": false,
                    "interfaceId": "pcan_usb1"
                },
                "installAction": "nothing",
                "showOnLaunch": true
            })
        );
        assert_eq!(
            json!([
                Driver::UpdateRecommended,
                Driver::Missing,
                Driver::TooOld,
                Driver::Broken,
                Driver::RestartRequired,
                Driver::Unsupported
            ]),
            json!([
                "updateRecommended",
                "missing",
                "tooOld",
                "broken",
                "restartRequired",
                "unsupported"
            ])
        );
        assert_eq!(
            json!([
                Adapter::None,
                Adapter::WaitingForDriver,
                Adapter::NotResponding,
                Adapter::Ready
            ]),
            json!(["none", "waitingForDriver", "notResponding", "ready"])
        );
        assert_eq!(
            json!([Action::Bundled, Action::Download, Action::Website]),
            json!(["bundled", "download", "website"])
        );
        assert_eq!(
            json!(DriverInstall {
                result: InstallResult::NotTrusted,
                action: Action::Website,
                message: Some("why".to_string()),
            }),
            json!({ "result": "notTrusted", "action": "website", "message": "why" })
        );
        assert_eq!(
            json!([
                InstallResult::Installed,
                InstallResult::RestartRequired,
                InstallResult::Cancelled
            ]),
            json!(["installed", "restartRequired", "cancelled"])
        );
    }

    /// Works on any computer, with or without a driver and an adapter.
    #[test]
    fn probes_this_computer() {
        let state = AppState::default();
        let dir = std::env::temp_dir().join(format!("bootcan-{}", uuid::Uuid::new_v4()));
        let probe = probe(&state, &dir);
        assert_eq!(probe.platform, std::env::consts::OS);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert!(probe.os_major.unwrap() >= 10);
        assert!(probe
            .interfaces
            .iter()
            .all(|i| i.interface_type != "virtual"));
        assert!(evaluate(&probe).show_on_launch || cfg!(target_os = "linux"));
    }

    #[test]
    fn knows_which_interfaces_bootcan_holds() {
        let state = AppState::default();
        let net = state.channel_manager.write().get_or_create_channel("a");
        assert!(held_interfaces(&state).is_empty());
        net.write()
            .connect(crate::core::channel::ChannelConfig {
                interface_id: "vcan0".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(held_interfaces(&state), ["vcan0"]);
        net.write().disconnect().unwrap();
        assert!(held_interfaces(&state).is_empty());
    }
}
