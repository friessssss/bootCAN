//! The steps of the driver install that need Windows.

use super::super::{evaluate, probe, SetupStatus};
use super::{
    read_exit, signature_refusal, usual_path, DriverTraces, InstallOutcome, InstalledApp, System,
    DRIVER_SERVICE, INSTALLER_ARGUMENTS,
};
use crate::AppState;
use std::fs::File;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, HANDLE, HWND, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Security::Cryptography::{
    szOID_ORGANIZATION_NAME, CertGetNameStringW, CERT_NAME_ATTR_TYPE,
};
use windows::Win32::Security::WinTrust::{
    WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData,
    WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
    WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};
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

    fn real_path(&self, installer: &File, _path: &Path) -> Result<PathBuf, String> {
        real_path(installer)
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

/// Reads the list of installed apps and looks for the driver's service. Needs no
/// administrator.
pub fn driver_traces() -> windows_registry::Result<DriverTraces> {
    let mut apps = Vec::new();
    // Installers can add themselves to the 64-bit or the 32-bit list.
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let Some(list) = open_key(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            view.0,
        )?
        else {
            continue;
        };
        for id in list.keys()? {
            // Many entries have no name, and one can disappear meanwhile.
            let Ok(entry) = list.options().read().access(view.0).open(&id) else {
                continue;
            };
            if let Ok(name) = entry.get_string("DisplayName") {
                apps.push(InstalledApp {
                    name,
                    version: entry.get_string("DisplayVersion").ok(),
                });
            }
        }
    }
    let service = format!(r"SYSTEM\CurrentControlSet\Services\{}", DRIVER_SERVICE);
    Ok(DriverTraces {
        apps,
        service: open_key(&service, KEY_WOW64_64KEY.0)?.is_some(),
    })
}

/// Opens a key for the whole PC. None if it doesn't exist.
fn open_key(path: &str, view: u32) -> windows_registry::Result<Option<windows_registry::Key>> {
    match windows_registry::LOCAL_MACHINE
        .options()
        .read()
        .access(view)
        .open(path)
    {
        Ok(key) => Ok(Some(key)),
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
        Err(e) => Err(e),
    }
}

/// The path of the open file with every link followed, in the usual form
/// ("C:\...") because starting a program doesn't accept every other one.
pub fn real_path(file: &File) -> Result<PathBuf, String> {
    let handle = HANDLE(file.as_raw_handle());
    // Without the NUL if it fits, and with it if it doesn't.
    let mut path = vec![0u16; 1024];
    // SAFETY: the handle is open and `path` is valid for its length.
    let mut length = unsafe { GetFinalPathNameByHandleW(handle, &mut path, VOLUME_NAME_DOS) };
    if length as usize > path.len() {
        path.resize(length as usize, 0);
        // SAFETY: as above.
        length = unsafe { GetFinalPathNameByHandleW(handle, &mut path, VOLUME_NAME_DOS) };
    }
    if length == 0 || length as usize >= path.len() {
        return Err(format!(
            "Could not find the downloaded installer: {}",
            std::io::Error::last_os_error()
        ));
    }
    let path = String::from_utf16(&path[..length as usize])
        .map_err(|_| "The path of the downloaded installer can't be used.".to_string())?;
    usual_path(&path).map(PathBuf::from).ok_or_else(|| {
        format!(
            "The path of the downloaded installer can't be used: {}",
            path
        )
    })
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
        return Err(signature_refusal(status));
    }
    signer.ok_or_else(|| {
        "bootCAN could not read who signed the downloaded installer, so it was not run.".to_string()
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
        let length = CertGetNameStringW(certificate, CERT_NAME_ATTR_TYPE, 0, organization, None);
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
fn run_elevated(program: &Path, arguments: &str, window: HWND) -> Result<InstallOutcome, String> {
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
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(InstallOutcome::Cancelled),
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
