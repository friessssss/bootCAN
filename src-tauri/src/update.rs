//! Updating bootCAN itself, with Tauri's updater plugin.
//!
//! The frontend checks, downloads and installs in three steps, all driven from
//! here: on Windows a successful install ends the app at once, so everything
//! that has to happen first must have happened by then.
//!
//! The plugin's own commands are not in the app's capabilities, so the
//! frontend can't get around the checks in [`install_with`].

use crate::commands::emitter;
use crate::core::session::{self, EventEmitter, OfflineGuard};
use crate::core::settings;
use crate::core::trace_buffer::RecordingHold;
use crate::setup::config_dir;
use crate::AppState;
use parking_lot::Mutex;
use semver::Version;
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Runtime, State};
use tauri_plugin_updater::{Error, Update, Updater, UpdaterExt};
use tokio::sync::{Mutex as TokioMutex, OwnedMutexGuard};

const NOT_SET_UP: &str = "Updates aren't set up in this build.";
const MOVE_FIRST: &str = "Move bootCAN to your Applications folder first.";
const NOT_A_BUNDLE: &str =
    "bootCAN is not running as an installed app, so it can't be updated from here.";
const DRIVER_INSTALLING: &str =
    "The driver is being installed. Wait until that is finished before updating.";

/// For the whole check, which only fetches a small file
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait for more data
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    /// Release notes, if the release has any
    pub notes: Option<String>,
}

/// What decides whether an update can be installed now, and what it would end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub recording: bool,
    /// Ids of the nets that installing would disconnect
    pub connected_nets: Vec<String>,
    /// Frames in the retained trace, which a restart loses
    pub trace_frames: u64,
    pub move_to_applications: bool,
}

/// Payload of `update-progress`, in bytes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub received: u64,
    /// None if the server doesn't say
    pub total: Option<u64>,
}

/// The update found by the latest check.
struct Available {
    update: Update,
    /// Downloaded and verified against this update's signature
    package: Option<Arc<Vec<u8>>>,
}

impl Available {
    /// Whether a package for this update is also the one for `other`.
    fn is_same(&self, other: &Update) -> bool {
        self.update.version == other.version && self.update.signature == other.signature
    }
}

#[derive(Default)]
pub struct Updates {
    available: Mutex<Option<Available>>,
    /// Held while downloading or installing
    busy: TokioMutex<()>,
}

impl Updates {
    fn begin(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        self.busy
            .try_lock()
            .map_err(|_| "An update is already being downloaded or installed.".to_string())
    }

    /// The downloaded update, ready to install.
    fn downloaded(&self) -> Result<(Update, Arc<Vec<u8>>), String> {
        let available = self.available.lock();
        available
            .as_ref()
            .and_then(|a| Some((a.update.clone(), a.package.clone()?)))
            .ok_or_else(|| "Download the update first".to_string())
    }
}

fn install_blocker(recording: bool) -> Option<&'static str> {
    recording.then_some("Stop the recording before updating.")
}

/// The Mac app can't be replaced on a disk image, or where macOS runs a
/// downloaded app from until it is moved.
fn needs_move(path: &Path) -> bool {
    path.starts_with("/Volumes")
        || path
            .components()
            .any(|part| part.as_os_str() == "AppTranslocation")
}

/// On a Mac the plugin replaces the bundle. Without one it would replace the
/// folder that the program is in, whatever else is there.
fn is_in_app_bundle(program: &Path) -> bool {
    let Some(bundle) = program
        .parent()
        .filter(|folder| folder.ends_with("Contents/MacOS"))
        .and_then(|folder| folder.ancestors().nth(2))
    else {
        return false;
    };
    bundle
        .extension()
        .is_some_and(|extension| extension == "app")
}

fn pending_notice(running: &str, pending: Option<&str>) -> Option<String> {
    let pending = Version::parse(pending?).ok()?;
    let running = Version::parse(running).ok()?;
    (running < pending).then(|| format!("The update to {} didn't finish.", pending))
}

/// Whether the previous update went through. Asking clears it.
fn take_notice(config_dir: &Path, running: &str) -> Option<String> {
    let pending = settings::load(config_dir).pending_update?;
    if let Err(e) = settings::update(config_dir, |settings| settings.pending_update = None) {
        log::error!("The finished update is still noted: {}", e);
    }
    pending_notice(running, Some(&pending))
}

/// While this exists nothing connects, sends or records, and no driver is
/// installed.
#[must_use = "dropping this allows connecting and recording again"]
struct Installed {
    _driver: OwnedMutexGuard<()>,
    _recording: Option<RecordingHold>,
    _offline: OfflineGuard,
}

/// Stops everything, then runs `install`. Nothing changes if it is refused. If
/// `install` fails, the nets stay disconnected but can be connected again.
///
/// `install` may end the app, so nothing after it is needed for a good update.
async fn install_with(
    state: &AppState,
    emit: &EventEmitter,
    config_dir: &Path,
    app_path: &Path,
    version: &str,
    install: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<Installed, String> {
    // Checks and holds in one step, and so does the recording below: neither can
    // start from here on.
    let driver = state
        .driver_install
        .clone()
        .try_lock_owned()
        .map_err(|_| DRIVER_INSTALLING.to_string())?;
    let recording = state.trace_recorder.hold_off();
    if let Some(blocker) = install_blocker(recording.is_none()) {
        return Err(blocker.to_string());
    }
    if needs_move(app_path) {
        return Err(MOVE_FIRST.to_string());
    }
    if cfg!(target_os = "macos") && !is_in_app_bundle(app_path) {
        return Err(NOT_A_BUNDLE.to_string());
    }
    settings::update(config_dir, |settings| {
        settings.pending_update = Some(version.to_string());
    })?;

    let offline = session::go_offline(state, emit).await;
    let result = tokio::task::spawn_blocking(install)
        .await
        .unwrap_or_else(|e| Err(format!("Could not install the update: {}", e)));
    if let Err(message) = result {
        if let Err(e) = settings::update(config_dir, |settings| settings.pending_update = None) {
            log::error!("The failed update is still noted: {}", e);
        }
        return Err(message);
    }
    Ok(Installed {
        _driver: driver,
        _recording: recording,
        _offline: offline,
    })
}

fn read_state(state: &AppState, app_path: &Path) -> UpdateState {
    // Don't keep the net list locked while waiting for a net that is connecting.
    let channels = state.channel_manager.read().channels();
    let connected_nets = channels
        .iter()
        .filter_map(|channel| {
            let channel = channel.read();
            channel.connection().map(|_| channel.id.clone())
        })
        .collect();
    let trace = state.trace_recorder.status();
    UpdateState {
        recording: trace.recording,
        connected_nets,
        trace_frames: trace.frame_count,
        move_to_applications: needs_move(app_path),
    }
}

/// The innermost cause, because only that says what really happened.
fn root_cause(error: &Error) -> String {
    let mut cause: &dyn std::error::Error = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

fn check_failed(error: &Error) -> String {
    format!(
        "Could not check for updates. Check the internet connection and try again. ({})",
        root_cause(error)
    )
}

fn download_failed(error: &Error) -> String {
    let what = match error {
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::MissingSignedVersion
        | Error::SignedVersionMismatch { .. } => {
            "The downloaded update could not be verified, so it was discarded."
        }
        _ => "The download failed. Check the internet connection and try again.",
    };
    format!("{} ({})", what, root_cause(error))
}

/// Fails if the app was built without the key that updates are checked with.
fn updater<R: Runtime>(app: &AppHandle<R>) -> Result<Updater, String> {
    let config = app.config().plugins.0.get("updater");
    let public_key = config.and_then(|config| config["pubkey"].as_str());
    if public_key.unwrap_or_default().trim().is_empty() {
        return Err(NOT_SET_UP.to_string());
    }
    app.updater_builder()
        .timeout(CHECK_TIMEOUT)
        // The timeout above is not used for the download.
        .configure_client(|client| {
            client
                .connect_timeout(CONNECT_TIMEOUT)
                .read_timeout(READ_TIMEOUT)
        })
        // On Windows the plugin otherwise hides the window before it starts the
        // installer, and leaves it hidden if the installer doesn't start.
        .on_before_exit(|| {})
        .build()
        .map_err(|e| check_failed(&e))
}

async fn check<R: Runtime>(
    app: &AppHandle<R>,
    updates: &Updates,
) -> Result<Option<UpdateInfo>, String> {
    let update = updater(app)?.check().await.map_err(|e| check_failed(&e))?;
    let info = update.as_ref().map(|update| UpdateInfo {
        version: update.version.clone(),
        notes: update.body.clone(),
    });
    let mut available = updates.available.lock();
    let previous = available.take();
    *available = update.map(|update| Available {
        // Keep the package only if it is exactly the one this update names.
        package: previous
            .filter(|previous| previous.is_same(&update))
            .and_then(|previous| previous.package),
        update,
    });
    Ok(info)
}

async fn download(updates: &Updates, progress: impl Fn(UpdateProgress)) -> Result<(), String> {
    let _busy = updates.begin()?;
    let update = match &*updates.available.lock() {
        None => return Err("Check for updates first".to_string()),
        Some(Available {
            package: Some(_), ..
        }) => return Ok(()),
        Some(available) => available.update.clone(),
    };

    let mut received = 0;
    let mut last_progress: Option<Instant> = None;
    let package = update
        .download(
            |length, total| {
                received += length as u64;
                let due = last_progress.is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL);
                if due || Some(received) == total {
                    progress(UpdateProgress { received, total });
                    last_progress = Some(Instant::now());
                }
            },
            || {},
        )
        .await
        .map_err(|e| download_failed(&e))?;

    // A check may have found another update meanwhile.
    match &mut *updates.available.lock() {
        Some(available) if available.is_same(&update) => {
            available.package = Some(Arc::new(package));
            Ok(())
        }
        _ => Err("The available update has changed. Try again.".to_string()),
    }
}

/// Look for a newer version. None if this is the newest.
#[tauri::command]
pub async fn check_for_update(
    updates: State<'_, Updates>,
    app: AppHandle,
) -> Result<Option<UpdateInfo>, String> {
    check(&app, &updates).await
}

/// Download the update found by the last check and verify it. Reports
/// `update-progress`. Does nothing if it has been downloaded already.
#[tauri::command]
pub async fn download_update(updates: State<'_, Updates>, app: AppHandle) -> Result<(), String> {
    download(&updates, |progress| {
        if let Err(e) = app.emit("update-progress", progress) {
            log::error!("Failed to emit update-progress: {:?}", e);
        }
    })
    .await
}

/// Install the downloaded update and start the new version. Only returns if
/// that failed. By then every net may have been disconnected, which
/// `went-offline` reports.
#[tauri::command]
pub async fn install_update(
    state: State<'_, AppState>,
    updates: State<'_, Updates>,
    app: AppHandle,
) -> Result<(), String> {
    let _busy = updates.begin()?;
    let (update, package) = updates.downloaded()?;
    let version = update.version.clone();
    let _installed = install_with(
        &state,
        &emitter(app.clone()),
        &config_dir(&app)?,
        &app_path()?,
        &version,
        move || {
            update
                .install(package.as_slice())
                .map_err(|e| format!("Could not install the update: {}", e))
        },
    )
    .await?;
    // Not reached on Windows: there the plugin ends the app as soon as the
    // installer has started, and the installer starts the new version.
    app.restart()
}

/// What installing an update now would end, and what is in its way
#[tauri::command]
pub async fn get_update_state(state: State<'_, AppState>) -> Result<UpdateState, String> {
    let state = state.inner().clone();
    let app_path = app_path()?;
    // A net that is still connecting keeps its channel locked for a while.
    tokio::task::spawn_blocking(move || read_state(&state, &app_path))
        .await
        .map_err(|e| e.to_string())
}

/// Says so if the last update didn't go through. For the launch: it is only
/// said once.
#[tauri::command]
pub async fn take_update_notice(app: AppHandle) -> Result<Option<String>, String> {
    let running = app.package_info().version.to_string();
    Ok(take_notice(&config_dir(&app)?, &running))
}

/// Where the running program is, found the same way as by the plugin.
fn app_path() -> Result<std::path::PathBuf, String> {
    tauri::utils::platform::current_exe()
        .map_err(|e| format!("Could not find where bootCAN is installed: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::channel::ChannelState;
    use crate::core::settings::Settings;
    use crate::setup::begin_install;
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use tempfile::TempDir;

    const APP: &str = "/Applications/bootCAN.app/Contents/MacOS/bootcan";

    /// A connected net, and a settings folder of its own.
    struct Fixture {
        state: AppState,
        emit: EventEmitter,
        events: Arc<Mutex<Vec<String>>>,
        dir: TempDir,
    }

    impl Fixture {
        async fn new() -> Self {
            let events = Arc::new(Mutex::new(Vec::new()));
            let sink = events.clone();
            let fixture = Self {
                state: AppState::default(),
                emit: Arc::new(move |name, _| sink.lock().push(name.to_string())),
                events,
                dir: tempfile::tempdir().unwrap(),
            };
            fixture.connect().await.unwrap();
            fixture
        }

        async fn connect(&self) -> Result<(), String> {
            session::connect(&self.state, self.emit.clone(), "a", "vcan0", 500_000).await
        }

        fn connected(&self) -> bool {
            let channel = self.state.channel_manager.read().get_channel("a").unwrap();
            let state = channel.read().state.clone();
            state == ChannelState::Connected
        }

        fn pending(&self) -> Option<String> {
            settings::load(self.dir.path()).pending_update
        }

        async fn install(
            &self,
            app_path: &str,
            install: impl FnOnce() -> Result<(), String> + Send + 'static,
        ) -> Result<Installed, String> {
            let app_path = Path::new(app_path);
            let dir = self.dir.path();
            install_with(&self.state, &self.emit, dir, app_path, "0.4.1", install).await
        }

        /// An install that has to be refused before it changes anything.
        async fn refused(&self, app_path: &str) -> String {
            let result = self.install(app_path, || panic!("must not install")).await;
            assert!(self.connected());
            assert_eq!(self.pending(), None);
            assert!(!self.events.lock().contains(&"went-offline".to_string()));
            result.err().unwrap()
        }
    }

    #[test]
    fn recording_blocks_the_install() {
        assert_eq!(
            install_blocker(true),
            Some("Stop the recording before updating.")
        );
        assert_eq!(install_blocker(false), None);
    }

    #[test]
    fn disk_images_and_temporary_places_need_a_move() {
        for path in [
            "/Volumes/bootCAN/bootCAN.app/Contents/MacOS/bootcan",
            "/private/var/folders/x/T/AppTranslocation/1-2/d/bootCAN.app/Contents/MacOS/bootcan",
        ] {
            assert!(needs_move(Path::new(path)), "{path}");
        }
        for path in [
            "/Applications/bootCAN.app",
            APP,
            "/Users/me/Applications/bootCAN.app",
            "/Users/me/Volumes/bootCAN.app",
            r"C:\Users\me\AppData\Local\bootCAN\bootcan.exe",
        ] {
            assert!(!needs_move(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn notice_only_when_the_running_version_is_older() {
        let unfinished = Some("The update to 0.4.1 didn't finish.".to_string());
        assert_eq!(pending_notice("0.4.0", Some("0.4.1")), unfinished);
        assert_eq!(pending_notice("0.4.1", Some("0.4.1")), None);
        assert_eq!(pending_notice("0.5.0", Some("0.4.1")), None);
        // Compared as numbers, not as text
        assert_eq!(pending_notice("0.4.10", Some("0.4.9")), None);
        assert_eq!(pending_notice("0.4.0", None), None);
        assert_eq!(pending_notice("0.4.0", Some("damaged")), None);
    }

    #[test]
    fn notice_is_given_once_and_keeps_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        for (running, notice) in [
            ("0.4.0", Some("The update to 0.4.1 didn't finish.")),
            ("0.4.1", None),
        ] {
            settings::update(dir.path(), |settings| {
                settings.setup_finished = true;
                settings.pending_update = Some("0.4.1".to_string());
            })
            .unwrap();
            assert_eq!(take_notice(dir.path(), running).as_deref(), notice);
            assert_eq!(
                settings::load(dir.path()),
                Settings {
                    setup_finished: true,
                    pending_update: None
                }
            );
            assert_eq!(take_notice(dir.path(), running), None);
        }
    }

    #[test]
    fn install_needs_a_download() {
        let error = Updates::default().downloaded().err();
        assert_eq!(error.as_deref(), Some("Download the update first"));
    }

    #[test]
    fn one_download_or_install_at_a_time() {
        let updates = Updates::default();
        let busy = updates.begin().unwrap();
        assert!(updates.begin().is_err());
        drop(busy);
        assert!(updates.begin().is_ok());
    }

    /// The recording started after the update was downloaded.
    #[tokio::test]
    async fn install_is_refused_while_recording() {
        let fixture = Fixture::new().await;
        fixture.state.trace_recorder.start(HashMap::new()).unwrap();
        let error = fixture.refused(APP).await;
        assert_eq!(error, "Stop the recording before updating.");
        assert!(fixture.state.trace_recorder.is_recording());
    }

    #[tokio::test]
    async fn install_is_refused_from_a_disk_image() {
        let fixture = Fixture::new().await;
        let error = fixture
            .refused("/Volumes/bootCAN/bootCAN.app/Contents/MacOS/bootcan")
            .await;
        assert_eq!(error, "Move bootCAN to your Applications folder first.");
        fixture.state.trace_recorder.start(HashMap::new()).unwrap();
    }

    #[test]
    fn a_mac_app_is_inside_its_bundle() {
        for path in [
            APP,
            "/Users/me/My Apps/bootCAN 2.app/Contents/MacOS/bootcan",
        ] {
            assert!(is_in_app_bundle(Path::new(path)), "{path}");
        }
        for path in [
            "/Users/me/bootCAN/src-tauri/target/debug/bootcan",
            "/Users/me/bootCAN.app/bootcan",
            "/Users/me/Contents/MacOS/bootcan",
            "/Users/me/bootCAN.app/Contents/MacOS/deps/bootcan",
            "bootcan",
        ] {
            assert!(!is_in_app_bundle(Path::new(path)), "{path}");
        }
    }

    /// The plugin would replace the whole folder the program is in.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn install_is_refused_outside_an_app_bundle() {
        let fixture = Fixture::new().await;
        let error = fixture
            .refused("/Users/me/bootCAN/src-tauri/target/debug/bootcan")
            .await;
        assert!(error.contains("not running as an installed app"), "{error}");
    }

    #[tokio::test]
    async fn install_is_refused_while_a_driver_is_being_installed() {
        let fixture = Fixture::new().await;
        let driver = begin_install(&fixture.state).unwrap();
        let error = fixture.refused(APP).await;
        assert!(error.contains("driver"), "{error}");
        drop(driver);
        drop(fixture.install(APP, || Ok(())).await.unwrap());
    }

    #[tokio::test]
    async fn no_driver_install_starts_during_an_update() {
        let fixture = Fixture::new().await;
        let state = fixture.state.clone();
        let installed = fixture
            .install(APP, move || {
                assert!(begin_install(&state).is_err());
                Ok(())
            })
            .await
            .unwrap();
        // Until the restart
        let error = begin_install(&fixture.state).err().unwrap();
        assert!(error.contains("bootCAN is being updated"), "{error}");
        drop(installed);

        let failed = fixture.install(APP, || Err("no space".to_string())).await;
        assert!(failed.is_err());
        assert!(begin_install(&fixture.state).is_ok());
    }

    /// On Windows the process ends inside the install step, so what is true
    /// there is all that counts.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn everything_is_stopped_and_noted_when_the_install_runs() {
        let fixture = Fixture::new().await;
        let (state, dir) = (fixture.state.clone(), fixture.dir.path().to_path_buf());
        let installed = fixture
            .install(APP, move || {
                let pending = settings::load(&dir).pending_update;
                assert_eq!(pending.as_deref(), Some("0.4.1"));
                let channel = state.channel_manager.read().get_channel("a").unwrap();
                assert_eq!(channel.read().state, ChannelState::Disconnected);
                assert!(state.trace_recorder.start(HashMap::new()).is_err());
                Ok(())
            })
            .await
            .unwrap();

        // Until the restart nothing may start again, and the next launch
        // decides whether the update went through.
        assert!(fixture.connect().await.is_err());
        assert!(fixture.state.trace_recorder.start(HashMap::new()).is_err());
        assert_eq!(fixture.pending().as_deref(), Some("0.4.1"));
        drop(installed);
    }

    /// Going offline can take a while. A recording must not start meanwhile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn no_recording_starts_between_the_check_and_the_install() {
        let fixture = Arc::new(Fixture::new().await);
        let channel = fixture.state.channel_manager.read().get_channel("a");
        let channel = channel.unwrap();
        // Keeps going offline waiting
        let held = channel.write();
        let installing = {
            let fixture = fixture.clone();
            tokio::spawn(async move { fixture.install(APP, || Ok(())).await.map(drop) })
        };
        let started = Instant::now();
        while fixture.pending().is_none() {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!installing.is_finished());
        let recording = fixture.state.trace_recorder.start(HashMap::new());
        assert!(recording.is_err());
        drop(held);
        installing.await.unwrap().unwrap();
        assert!(!fixture.state.trace_recorder.is_recording());
    }

    #[tokio::test]
    async fn failed_install_clears_the_note_and_allows_everything_again() {
        type Install = fn() -> Result<(), String>;
        let installs: [(Install, &str); 2] = [
            (|| Err("no space".to_string()), "no space"),
            (|| panic!("in the install step"), "panicked"),
        ];
        for (install, message) in installs {
            let fixture = Fixture::new().await;
            let error = fixture.install(APP, install).await.err().unwrap();
            assert!(error.contains(message), "{error}");
            assert_eq!(fixture.pending(), None);
            assert!(!fixture.connected());
            assert!(fixture.events.lock().contains(&"went-offline".to_string()));
            fixture.connect().await.unwrap();
            fixture.state.trace_recorder.start(HashMap::new()).unwrap();
        }
    }

    /// Without the note, Windows users would never hear of a failed update.
    #[tokio::test]
    async fn nothing_is_installed_if_the_note_cannot_be_saved() {
        let fixture = Fixture::new().await;
        // A folder in its place can't be read as a file on any system.
        std::fs::create_dir(fixture.dir.path().join("settings.json")).unwrap();
        fixture.refused(APP).await;
        fixture.state.trace_recorder.start(HashMap::new()).unwrap();
    }

    #[tokio::test]
    async fn state_lists_what_an_update_would_end() {
        let fixture = Fixture::new().await;
        let image = PathBuf::from("/Volumes/bootCAN/bootCAN.app");
        assert_eq!(
            read_state(&fixture.state, &image),
            UpdateState {
                recording: false,
                connected_nets: vec!["a".to_string()],
                trace_frames: 0,
                move_to_applications: true,
            }
        );

        fixture.state.trace_recorder.start(HashMap::new()).unwrap();
        fixture
            .state
            .trace_recorder
            .record(&crate::core::message::CanFrame {
                id: 1,
                is_extended: false,
                is_remote: false,
                dlc: 0,
                data: vec![],
                timestamp: 0.0,
                channel: "a".to_string(),
                direction: "rx".to_string(),
            });
        session::disconnect(&fixture.state, &fixture.emit, "a")
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(read_state(&fixture.state, Path::new(APP))).unwrap(),
            json!({
                "recording": true,
                "connectedNets": [],
                "traceFrames": 1,
                "moveToApplications": false,
            })
        );
    }

    /// A mistake in the real configuration stops the app from starting.
    #[test]
    fn app_configuration_is_valid() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let config: tauri_plugin_updater::Config =
            serde_json::from_value(config["plugins"]["updater"].clone()).unwrap();
        assert_eq!(
            config.endpoints[0].as_str(),
            "https://github.com/friessssss/bootCAN/releases/latest/download/latest.json"
        );
        assert!(config.require_signed_version);
        assert_eq!(config.windows.unwrap().install_mode.to_string(), "passive");
    }

    /// The real plugin against a web server on this computer. Not on Windows;
    /// see the dev-dependencies in Cargo.toml.
    #[cfg(not(target_os = "windows"))]
    mod with_plugin {
        use super::*;
        use crate::setup::download::test_server::{start, Reply};
        use base64::{engine::general_purpose::STANDARD, Engine};
        use minisign::KeyPair;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
        use tauri::App;

        fn package() -> Vec<u8> {
            (0..300_000u32).map(|i| i as u8).collect()
        }

        /// Serves `latest.json` and the package, which `reply` can replace.
        struct Release {
            app: App<MockRuntime>,
            updates: Updates,
            requests: Arc<AtomicUsize>,
            /// Version and signature in `latest.json`
            manifest: Arc<Mutex<(String, String)>>,
            keys: KeyPair,
        }

        impl Release {
            async fn new(
                version: &str,
                public_key: Option<&str>,
                reply: impl Fn(usize) -> Reply + Send + Sync + 'static,
            ) -> Self {
                // Made up for this test and never stored
                let keys = KeyPair::generate_unencrypted_keypair().unwrap();
                let manifest = Arc::new(Mutex::new((
                    version.to_string(),
                    sign(&keys, version, &package()),
                )));
                let requests = Arc::new(AtomicUsize::new(0));
                let address = Arc::new(Mutex::new(String::new()));
                let url = {
                    let (manifest, requests) = (manifest.clone(), requests.clone());
                    let (address, downloads) = (address.clone(), AtomicUsize::new(0));
                    start(move |path| {
                        requests.fetch_add(1, Ordering::Relaxed);
                        if path != "/latest.json" {
                            return reply(downloads.fetch_add(1, Ordering::Relaxed));
                        }
                        let (version, signature) = manifest.lock().clone();
                        let manifest = json!({
                            "version": version,
                            "notes": "What's new",
                            "url": format!("{}/package", address.lock()),
                            "signature": signature,
                        });
                        Reply::File(manifest.to_string().into_bytes())
                    })
                    .await
                };
                *address.lock() = url.clone();

                let own_key = STANDARD.encode(keys.pk.to_box().unwrap().to_string());
                let mut context = mock_context(noop_assets());
                context.config_mut().plugins.0.insert(
                    "updater".to_string(),
                    json!({
                        "pubkey": public_key.unwrap_or(&own_key),
                        "endpoints": [format!("{url}/latest.json")],
                        "dangerousInsecureTransportProtocol": true,
                        "requireSignedVersion": true,
                    }),
                );
                let app = mock_builder()
                    .plugin(tauri_plugin_updater::Builder::new().build())
                    .build(context)
                    .unwrap();
                Self {
                    app,
                    updates: Updates::default(),
                    requests,
                    manifest,
                    keys,
                }
            }

            async fn check(&self) -> Result<Option<UpdateInfo>, String> {
                check(self.app.handle(), &self.updates).await
            }

            async fn download(&self) -> Result<(), String> {
                download(&self.updates, |_| {}).await
            }

            fn has_package(&self) -> bool {
                self.updates.downloaded().is_ok()
            }
        }

        /// As `tauri build` does
        fn sign(keys: &KeyPair, version: &str, bytes: &[u8]) -> String {
            sign_with_comment(
                keys,
                &format!("timestamp:1\tfile:package\tversion:{version}"),
                bytes,
            )
        }

        fn sign_with_comment(keys: &KeyPair, comment: &str, bytes: &[u8]) -> String {
            let signature =
                minisign::sign(Some(&keys.pk), &keys.sk, bytes, Some(comment), None).unwrap();
            STANDARD.encode(signature.to_string())
        }

        #[tokio::test]
        async fn without_a_public_key_nothing_is_contacted() {
            let release = Release::new("0.4.1", Some(""), |_| Reply::File(package())).await;
            let error = release.check().await.unwrap_err();
            assert_eq!(error, "Updates aren't set up in this build.");
            assert!(release.download().await.is_err());
            assert!(!release.has_package());
            assert_eq!(release.requests.load(Ordering::Relaxed), 0);
        }

        #[tokio::test]
        async fn finds_and_downloads_an_update_with_progress() {
            let release = Release::new("0.4.1", None, |_| Reply::File(package())).await;
            assert_eq!(
                release.check().await.unwrap(),
                Some(UpdateInfo {
                    version: "0.4.1".to_string(),
                    notes: Some("What's new".to_string()),
                })
            );

            let progress = Mutex::new(Vec::new());
            download(&release.updates, |step| progress.lock().push(step))
                .await
                .unwrap();
            let progress = progress.into_inner();
            assert!(progress.is_sorted_by_key(|step| step.received));
            let last = json!(progress.last().unwrap());
            assert_eq!(last, json!({ "received": 300_000, "total": 300_000 }));
            let (update, bytes) = release.updates.downloaded().unwrap();
            assert_eq!(update.version, "0.4.1");
            assert_eq!(*bytes, package());

            // An install that was refused doesn't need another download.
            let requests = release.requests.load(Ordering::Relaxed);
            release.download().await.unwrap();
            assert_eq!(release.requests.load(Ordering::Relaxed), requests);
        }

        #[tokio::test]
        async fn the_running_version_is_not_an_update() {
            // The pretend app is version 0.1.0.
            let release = Release::new("0.1.0", None, |_| Reply::NotFound).await;
            assert_eq!(release.check().await.unwrap(), None);
            assert!(release.download().await.is_err());
        }

        #[tokio::test]
        async fn cut_off_download_stores_nothing_and_can_be_repeated() {
            let release = Release::new("0.4.1", None, |download| match download {
                0 => Reply::CutOff(package()),
                1 => Reply::NotFound,
                _ => Reply::File(package()),
            })
            .await;
            release.check().await.unwrap();
            for _ in 0..2 {
                let error = release.download().await.unwrap_err();
                assert!(error.starts_with("The download failed."), "{error}");
                assert!(!release.has_package());
            }
            release.download().await.unwrap();
            assert!(release.has_package());
        }

        #[tokio::test]
        async fn a_package_that_was_not_signed_for_this_update_is_discarded() {
            let release = Release::new("0.4.1", None, |_| Reply::File(package())).await;
            let other_keys = KeyPair::generate_unencrypted_keypair().unwrap();
            for signature in [
                sign(&other_keys, "0.4.1", &package()),
                sign(&release.keys, "0.4.1", b"another package"),
                sign(&release.keys, "0.4.0", &package()),
                sign_with_comment(&release.keys, "timestamp:1\tfile:package", &package()),
                "damaged".to_string(),
            ] {
                release.manifest.lock().1 = signature;
                release.check().await.unwrap();
                let error = release.download().await.unwrap_err();
                assert!(error.contains("could not be verified"), "{error}");
                assert!(!release.has_package());
            }
        }

        /// Installing must never apply another version than the one shown.
        #[tokio::test]
        async fn a_package_is_kept_only_for_the_update_it_belongs_to() {
            let release = Release::new("0.4.1", None, |_| Reply::File(package())).await;
            release.check().await.unwrap();
            release.download().await.unwrap();
            release.check().await.unwrap();
            assert!(release.has_package());

            let signature = sign(&release.keys, "0.4.2", &package());
            *release.manifest.lock() = ("0.4.2".to_string(), signature);
            let info = release.check().await.unwrap().unwrap();
            assert_eq!(info.version, "0.4.2");
            assert!(!release.has_package());
        }

        #[tokio::test]
        async fn failed_check_says_so() {
            let release = Release::new("not a version", None, |_| Reply::NotFound).await;
            let error = release.check().await.unwrap_err();
            assert!(error.starts_with("Could not check for updates."), "{error}");
        }
    }
}
