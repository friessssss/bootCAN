//! Runtime bindings to the PCAN-Basic compatible library.
//!
//! On macOS this is the MacCAN PCBUSB library (libPCBUSB.dylib, see
//! https://mac-can.github.io); on Windows it is PEAK's PCANBasic.dll.
//! The library is loaded with dlopen at runtime so the app builds and runs
//! on machines without the driver installed.
//!
//! All constants and struct layouts below were verified against PCBUSB.h
//! v0.13 (mac-can/PCBUSB-Library, Binaries/Universal_64) which matches the
//! official PCANBasic.h values.

use super::library_search::{Candidate, LibraryInfo, LoadFailure, Loader, Rejection};
use libloading::Library;
use std::ffi::c_void;
use std::os::raw::c_char;
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::sync::OnceLock;

// --- PCAN channel handles -------------------------------------------------

#[cfg(target_os = "windows")]
pub const PCAN_NONEBUS: u16 = 0x00;
pub const PCAN_USBBUS1: u16 = 0x51;
pub const PCAN_USBBUS8: u16 = 0x58;

// --- Error / status codes (bit flags) -------------------------------------

pub const PCAN_ERROR_OK: u32 = 0x00000;
pub const PCAN_ERROR_XMTFULL: u32 = 0x00001;
pub const PCAN_ERROR_OVERRUN: u32 = 0x00002;
pub const PCAN_ERROR_BUSLIGHT: u32 = 0x00004;
pub const PCAN_ERROR_BUSHEAVY: u32 = 0x00008;
pub const PCAN_ERROR_BUSPASSIVE: u32 = 0x40000;
pub const PCAN_ERROR_BUSOFF: u32 = 0x00010;
pub const PCAN_ERROR_ANYBUSERR: u32 =
    PCAN_ERROR_BUSLIGHT | PCAN_ERROR_BUSHEAVY | PCAN_ERROR_BUSOFF | PCAN_ERROR_BUSPASSIVE;
pub const PCAN_ERROR_QRCVEMPTY: u32 = 0x00020;
pub const PCAN_ERROR_QOVERRUN: u32 = 0x00040;
pub const PCAN_ERROR_QXMTFULL: u32 = 0x00080;
pub const PCAN_ERROR_NODRIVER: u32 = 0x00200;
pub const PCAN_ERROR_HWINUSE: u32 = 0x00400;
pub const PCAN_ERROR_NETINUSE: u32 = 0x00800;
pub const PCAN_ERROR_ILLHW: u32 = 0x01400;
pub const PCAN_ERROR_INITIALIZE: u32 = 0x4000000;

// --- Parameters for CAN_GetValue / CAN_SetValue ---------------------------

pub const PCAN_DEVICE_ID: u8 = 0x01;
pub const PCAN_RECEIVE_EVENT: u8 = 0x03;
pub const PCAN_API_VERSION: u8 = 0x05;
pub const PCAN_CHANNEL_VERSION: u8 = 0x06;
pub const PCAN_CHANNEL_CONDITION: u8 = 0x0D;
pub const PCAN_HARDWARE_NAME: u8 = 0x0E;
pub const PCAN_FIRMWARE_VERSION: u8 = 0x29;

// --- Channel condition values ---------------------------------------------

pub const PCAN_CHANNEL_AVAILABLE: u32 = 0x01;
pub const PCAN_CHANNEL_OCCUPIED: u32 = 0x02;

// --- Message type flags ----------------------------------------------------

pub const PCAN_MESSAGE_RTR: u8 = 0x01;
pub const PCAN_MESSAGE_EXTENDED: u8 = 0x02;
pub const PCAN_MESSAGE_ERRFRAME: u8 = 0x40;
pub const PCAN_MESSAGE_STATUS: u8 = 0x80;

pub const MAX_LENGTH_HARDWARE_NAME: usize = 33;
pub const MAX_LENGTH_VERSION_STRING: usize = 256;

// --- FFI structs -----------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TPCANMsg {
    pub id: u32,
    pub msgtype: u8,
    pub len: u8,
    pub data: [u8; 8],
}

impl Default for TPCANMsg {
    fn default() -> Self {
        Self {
            id: 0,
            msgtype: 0,
            len: 0,
            data: [0; 8],
        }
    }
}

/// Total microseconds = micros + 1000 * millis + 0x1_0000_0000 * 1000 * millis_overflow
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TPCANTimestamp {
    pub millis: u32,
    pub millis_overflow: u16,
    pub micros: u16,
}

impl TPCANTimestamp {
    pub fn total_micros(&self) -> u64 {
        self.micros as u64
            + 1_000 * self.millis as u64
            + 0x1_0000_0000u64 * 1_000 * self.millis_overflow as u64
    }
}

// --- Function types ---------------------------------------------------------
//
// PCANBasic.dll exports use the WINAPI (stdcall) convention; "system" maps to
// that on Windows and to the C ABI everywhere else.

type CanInitializeFn = unsafe extern "system" fn(u16, u16, u8, u32, u16) -> u32;
type CanUninitializeFn = unsafe extern "system" fn(u16) -> u32;
type CanResetFn = unsafe extern "system" fn(u16) -> u32;
type CanGetStatusFn = unsafe extern "system" fn(u16) -> u32;
type CanReadFn = unsafe extern "system" fn(u16, *mut TPCANMsg, *mut TPCANTimestamp) -> u32;
type CanWriteFn = unsafe extern "system" fn(u16, *mut TPCANMsg) -> u32;
type CanFilterMessagesFn = unsafe extern "system" fn(u16, u32, u32, u8) -> u32;
type CanGetValueFn = unsafe extern "system" fn(u16, u8, *mut c_void, u32) -> u32;
type CanSetValueFn = unsafe extern "system" fn(u16, u8, *mut c_void, u32) -> u32;
type CanGetErrorTextFn = unsafe extern "system" fn(u32, u16, *mut c_char) -> u32;
// CAN FD entry points (present in PCBUSB >= 0.10); resolved but unused until
// FD support lands.
type CanInitializeFdFn = unsafe extern "system" fn(u16, *const c_char) -> u32;

/// Resolved PCAN-Basic API symbols. Obtained via [`PcbusbApi::get`].
pub struct PcbusbApi {
    _lib: Library,
    /// The library's own version, when it reports one.
    version: Option<String>,
    pub can_initialize: CanInitializeFn,
    pub can_uninitialize: CanUninitializeFn,
    #[allow(dead_code)]
    pub can_reset: CanResetFn,
    pub can_get_status: CanGetStatusFn,
    pub can_read: CanReadFn,
    pub can_write: CanWriteFn,
    pub can_filter_messages: CanFilterMessagesFn,
    pub can_get_value: CanGetValueFn,
    #[allow(dead_code)]
    pub can_set_value: CanSetValueFn,
    pub can_get_error_text: CanGetErrorTextFn,
    /// Present on FD-capable library versions; kept for future CAN FD support.
    #[allow(dead_code)]
    pub can_initialize_fd: Option<CanInitializeFdFn>,
}

static API: Loader<PcbusbApi> = Loader::new();

/// bootCAN's own copy of the library; see [`set_own_copy`].
#[cfg(target_os = "macos")]
static OWN_COPY: OnceLock<Candidate> = OnceLock::new();

/// Sets where bootCAN's own copy of the library is or will be installed, and
/// the fingerprint it must have. It is then tried before any other copy. Call
/// once at startup, before the first load; the file may appear later.
#[cfg(target_os = "macos")]
#[allow(dead_code)] // Not called until bootCAN can install its own copy.
pub fn set_own_copy(path: PathBuf, sha256: &'static str) {
    let candidate = Candidate {
        path,
        sha256: Some(sha256),
    };
    if OWN_COPY.set(candidate).is_err() {
        log::error!("The location of bootCAN's PCAN library was set twice");
    }
}

/// Where to look, in order. Always full paths, so nothing else on the
/// system's library search path is picked up.
#[cfg(target_os = "macos")]
fn library_candidates() -> Vec<Candidate> {
    let system_copies = [
        "/usr/local/lib/libPCBUSB.dylib",
        "/opt/homebrew/lib/libPCBUSB.dylib",
    ]
    .map(|path| Candidate {
        path: PathBuf::from(path),
        sha256: None,
    });
    OWN_COPY
        .get()
        .cloned()
        .into_iter()
        .chain(system_copies)
        .collect()
}

#[cfg(target_os = "windows")]
fn library_candidates() -> Vec<Candidate> {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    vec![Candidate {
        path: PathBuf::from(windows)
            .join("System32")
            .join("PCANBasic.dll"),
        sha256: None,
    }]
}

#[cfg(target_os = "macos")]
const INSTALL_HINT: &str = "Install the PCBUSB library from \
     https://github.com/mac-can/PCBUSB-Library/releases to use PCAN-USB hardware.";
#[cfg(target_os = "windows")]
const INSTALL_HINT: &str = "Install the PEAK-System PCAN device driver (which \
     includes PCANBasic.dll) from https://www.peak-system.com/ to use PCAN-USB hardware.";

/// Opens one copy and checks that bootCAN can work with it. A rejected copy is
/// closed again on return.
fn open_library(candidate: &Candidate) -> Result<PcbusbApi, Rejection> {
    // SAFETY: loading a well-known vendor library; symbols are resolved
    // and type-checked individually below.
    let lib = unsafe { Library::new(&candidate.path) }.map_err(|e| Rejection::Unusable {
        reason: e.to_string(),
    })?;
    let mut api = build_api(lib).map_err(|reason| Rejection::Unusable { reason })?;
    api.version = read_version(&api)?;
    Ok(api)
}

/// Works without an adapter and does not open a channel.
#[cfg(target_os = "macos")]
fn read_version(api: &PcbusbApi) -> Result<Option<String>, Rejection> {
    let text = api
        .get_string(
            PCAN_USBBUS1,
            PCAN_CHANNEL_VERSION,
            MAX_LENGTH_VERSION_STRING,
        )
        .map_err(|status| Rejection::Unusable {
            reason: format!("its version could not be read (PCAN error 0x{:X})", status),
        })?;
    let version = super::library_search::accept_pcbusb_version(&text)?;
    Ok(Some(version.to_string()))
}

/// For information only: every PCANBasic.dll with the needed functions works.
#[cfg(target_os = "windows")]
fn read_version(api: &PcbusbApi) -> Result<Option<String>, Rejection> {
    Ok(api
        .get_string(PCAN_NONEBUS, PCAN_API_VERSION, MAX_LENGTH_VERSION_STRING)
        .ok()
        .filter(|version| !version.is_empty()))
}

fn build_api(lib: Library) -> Result<PcbusbApi, String> {
    macro_rules! sym {
        ($name:literal, $ty:ty) => {
            unsafe {
                *lib.get::<$ty>($name.as_bytes())
                    .map_err(|e| format!("PCAN library is missing symbol {}: {}", $name, e))?
            }
        };
    }
    let api = PcbusbApi {
        can_initialize: sym!("CAN_Initialize", CanInitializeFn),
        can_uninitialize: sym!("CAN_Uninitialize", CanUninitializeFn),
        can_reset: sym!("CAN_Reset", CanResetFn),
        can_get_status: sym!("CAN_GetStatus", CanGetStatusFn),
        can_read: sym!("CAN_Read", CanReadFn),
        can_write: sym!("CAN_Write", CanWriteFn),
        can_filter_messages: sym!("CAN_FilterMessages", CanFilterMessagesFn),
        can_get_value: sym!("CAN_GetValue", CanGetValueFn),
        can_set_value: sym!("CAN_SetValue", CanSetValueFn),
        can_get_error_text: sym!("CAN_GetErrorText", CanGetErrorTextFn),
        can_initialize_fd: unsafe {
            lib.get::<CanInitializeFdFn>(b"CAN_InitializeFD")
                .ok()
                .map(|s| *s)
        },
        version: None,
        _lib: lib,
    };
    Ok(api)
}

impl PcbusbApi {
    /// Get the process-wide API instance. Until a library has been loaded,
    /// every call looks for one again.
    pub fn get() -> Result<&'static PcbusbApi, String> {
        match Self::load() {
            Ok((_, api)) => Ok(api),
            Err(failure) => Err(format!("{}. {}", failure, INSTALL_HINT)),
        }
    }

    /// Which library is in use, or why there is none. Loads it if needed.
    #[allow(dead_code)] // Not called until the setup status needs it.
    pub fn load_state() -> Result<LibraryInfo, LoadFailure> {
        let (path, api) = Self::load()?;
        Ok(LibraryInfo {
            path: path.clone(),
            version: api.version.clone(),
        })
    }

    fn load() -> Result<&'static (PathBuf, PcbusbApi), LoadFailure> {
        API.get_or_load(
            library_candidates,
            |candidate| {
                let api = open_library(candidate)?;
                log::info!(
                    "Loaded PCAN library {} from {}",
                    api.version.as_deref().unwrap_or("(unknown version)"),
                    candidate.path.display()
                );
                Ok(api)
            },
            |failure| log::warn!("{}. {}", failure, INSTALL_HINT),
        )
    }

    /// Whether the PCAN library is installed and loadable.
    pub fn is_available() -> bool {
        Self::get().is_ok()
    }

    /// Human-readable text for a PCAN status code.
    pub fn error_text(&self, status: u32) -> String {
        let mut buf = [0 as c_char; MAX_LENGTH_VERSION_STRING];
        // SAFETY: buffer is MAX_LENGTH_VERSION_STRING bytes as required by the API.
        let rc = unsafe { (self.can_get_error_text)(status, 0x00, buf.as_mut_ptr()) };
        if rc == PCAN_ERROR_OK {
            let cstr = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
            format!("{} (0x{:X})", cstr.to_string_lossy(), status)
        } else {
            format!("PCAN error 0x{:X}", status)
        }
    }

    /// Read a u32 parameter for a channel.
    pub fn get_u32(&self, channel: u16, param: u8) -> Result<u32, u32> {
        let mut value: u32 = 0;
        let rc = unsafe {
            (self.can_get_value)(
                channel,
                param,
                &mut value as *mut u32 as *mut c_void,
                std::mem::size_of::<u32>() as u32,
            )
        };
        if rc == PCAN_ERROR_OK {
            Ok(value)
        } else {
            Err(rc)
        }
    }

    /// Read a string parameter for a channel.
    pub fn get_string(&self, channel: u16, param: u8, max_len: usize) -> Result<String, u32> {
        let mut buf = vec![0u8; max_len];
        let rc = unsafe {
            (self.can_get_value)(
                channel,
                param,
                buf.as_mut_ptr() as *mut c_void,
                max_len as u32,
            )
        };
        if rc == PCAN_ERROR_OK {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            Ok(String::from_utf8_lossy(&buf[..end]).trim().to_string())
        } else {
            Err(rc)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Struct layout must match the C header exactly (C default alignment).
    #[test]
    fn ffi_struct_layout() {
        assert_eq!(std::mem::size_of::<TPCANMsg>(), 16);
        assert_eq!(std::mem::offset_of!(TPCANMsg, msgtype), 4);
        assert_eq!(std::mem::offset_of!(TPCANMsg, len), 5);
        assert_eq!(std::mem::offset_of!(TPCANMsg, data), 6);
        assert_eq!(std::mem::size_of::<TPCANTimestamp>(), 8);
        assert_eq!(std::mem::offset_of!(TPCANTimestamp, millis_overflow), 4);
        assert_eq!(std::mem::offset_of!(TPCANTimestamp, micros), 6);
    }

    #[test]
    fn timestamp_math() {
        let ts = TPCANTimestamp {
            millis: 2,
            millis_overflow: 0,
            micros: 500,
        };
        assert_eq!(ts.total_micros(), 2_500);
        let ts = TPCANTimestamp {
            millis: 0,
            millis_overflow: 1,
            micros: 0,
        };
        assert_eq!(ts.total_micros(), 0x1_0000_0000u64 * 1000);
    }

    /// Passes with and without the library installed (CI-safe).
    #[test]
    fn loads_if_present() {
        match (PcbusbApi::get(), PcbusbApi::load_state()) {
            (Ok(api), Ok(info)) => {
                // If the library is present, the error-text path must work.
                let text = api.error_text(PCAN_ERROR_QRCVEMPTY);
                assert!(!text.is_empty());
                assert!(library_candidates().iter().any(|c| c.path == info.path));
                #[cfg(target_os = "macos")]
                assert!(info.version.is_some());
            }
            (Err(message), Err(failure)) => {
                assert!(message.contains(&failure.to_string()));
                assert!(message.contains(INSTALL_HINT));
            }
            (get, state) => panic!("{:?} but {:?}", get.map(|_| ()), state),
        }
    }

    /// A real library that is not a PCAN library.
    #[cfg(target_os = "macos")]
    #[test]
    fn explains_why_a_library_is_unusable() {
        let open = |path: &str| {
            open_library(&Candidate {
                path: path.into(),
                sha256: None,
            })
            .map(|_| ())
        };
        let Err(Rejection::Unusable { reason }) = open("/usr/lib/libSystem.B.dylib") else {
            panic!("accepted a library without the PCAN functions");
        };
        assert!(reason.contains("CAN_Initialize"), "{}", reason);

        let Err(Rejection::Unusable { reason }) = open("/etc/hosts") else {
            panic!("accepted a text file");
        };
        assert!(!reason.is_empty());
    }
}
