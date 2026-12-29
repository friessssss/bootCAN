mod commands;
mod core;
mod hal;
mod menu;
mod setup;
mod update;

use commands::*;
use core::batcher::FrameBatcher;
use core::channel::ChannelManager;
use core::dbc::DbcDatabase;
use core::message::CanFrame;
use core::trace_buffer::TraceRecorder;
use core::trace_player::TracePlayer;
use parking_lot::{Mutex, RwLock};
use setup::{
    cancel_driver_install, finish_setup, get_bundled_driver_license, get_setup_status,
    install_driver, SharedCheck,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::Arc;
use tokio::sync::{watch, Mutex as TokioMutex, RwLock as TokioRwLock};
use tokio::task::JoinHandle;
use update::{
    check_for_update, download_update, get_update_state, install_update, take_update_notice,
    Updates,
};

/// A running periodic transmit job.
///
/// `frame` is shared with the transmit task so edits apply on the next tick
/// without restarting the job; `count` tracks frames sent so far.
pub struct PeriodicJob {
    /// Net the job sends on
    pub channel_id: String,
    pub cancel: watch::Sender<bool>,
    pub frame: Arc<RwLock<CanFrame>>,
    pub count: Arc<AtomicU64>,
    pub task: JoinHandle<()>,
}

/// Application state shared across all Tauri commands. Clones share the state.
#[derive(Clone)]
pub struct AppState {
    pub channel_manager: Arc<RwLock<ChannelManager>>,
    /// Active periodic transmit jobs by job id
    pub periodic_jobs: Arc<RwLock<HashMap<String, PeriodicJob>>>,
    /// Background trace retained independently of the on-screen window
    pub trace_recorder: TraceRecorder,
    /// Trace player for replaying log files (using tokio::RwLock for async compatibility)
    pub trace_player: Arc<TokioRwLock<TracePlayer>>,
    /// DBC databases loaded per channel (channel_id -> DBC database)
    pub dbc_databases: Arc<RwLock<HashMap<String, DbcDatabase>>>,
    /// Collects all frontend-bound frames; flushed as `can-message-batch`
    pub frame_batcher: FrameBatcher,
    /// Held for writing while offline is enforced; see `core::session`
    pub gate: Arc<TokioRwLock<()>>,
    /// Calls going offline or holding offline; nothing starts unless it is 0
    pub offline_requests: Arc<AtomicUsize>,
    /// One lock per net for connecting, closing and starting jobs; see `core::session`
    pub net_guards: Arc<Mutex<HashMap<String, Arc<TokioMutex<()>>>>>,
    /// Receive and statistics loops of each connected net
    pub channel_tasks: Arc<Mutex<HashMap<String, Vec<JoinHandle<()>>>>>,
    /// Trace playback loop
    pub playback_task: Arc<Mutex<Option<JoinHandle<()>>>>,
    /// The driver installer asked for a restart of the computer
    pub driver_restart_required: Arc<AtomicBool>,
    /// Held while a driver or an update of bootCAN is being installed
    pub driver_install: Arc<TokioMutex<()>>,
    /// Cancels the running driver install. None when there is none, or when it
    /// is too late to cancel it.
    pub driver_install_cancel: Arc<Mutex<Option<watch::Sender<bool>>>>,
    /// The check of the driver and adapter that is running, if any
    pub setup_check: SharedCheck,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            channel_manager: Arc::new(RwLock::new(ChannelManager::new())),
            periodic_jobs: Arc::new(RwLock::new(HashMap::new())),
            trace_recorder: TraceRecorder::new(),
            trace_player: Arc::new(TokioRwLock::new(TracePlayer::new())),
            dbc_databases: Arc::new(RwLock::new(HashMap::new())),
            frame_batcher: FrameBatcher::new(),
            gate: Arc::new(TokioRwLock::new(())),
            offline_requests: Arc::new(AtomicUsize::new(0)),
            net_guards: Arc::new(Mutex::new(HashMap::new())),
            channel_tasks: Arc::new(Mutex::new(HashMap::new())),
            playback_task: Arc::new(Mutex::new(None)),
            driver_restart_required: Arc::new(AtomicBool::new(false)),
            driver_install: Arc::new(TokioMutex::new(())),
            driver_install_cancel: Arc::new(Mutex::new(None)),
            setup_check: SharedCheck::default(),
        }
    }
}

/// Emits buffered frames as `can-message-batch` at ~30 Hz (or immediately
/// when the batcher signals an early flush).
fn spawn_batch_flusher(app: tauri::AppHandle, batcher: FrameBatcher) {
    use tauri::Emitter;

    tauri::async_runtime::spawn(async move {
        let interval = std::time::Duration::from_millis(core::batcher::FLUSH_INTERVAL_MS);
        loop {
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                _ = batcher.early_flush_signaled() => {}
            }
            let frames = batcher.drain();
            if !frames.is_empty() {
                if let Err(e) = app.emit("can-message-batch", &frames) {
                    log::error!("Failed to emit can-message-batch: {:?}", e);
                }
            }
        }
    });
}

/// Forwards newly captured trace frames to the UI at ~30 Hz.
fn spawn_trace_flusher(app: tauri::AppHandle, recorder: TraceRecorder) {
    use tauri::Emitter;

    tauri::async_runtime::spawn(async move {
        let interval = std::time::Duration::from_millis(core::batcher::FLUSH_INTERVAL_MS);
        loop {
            tokio::time::sleep(interval).await;
            let batch = recorder.take_ui_batch(4_000);
            if !batch.frames.is_empty() {
                if let Err(e) = app.emit("trace-frame-batch", &batch) {
                    log::error!("Failed to emit trace-frame-batch: {:?}", e);
                }
            }
        }
    });
}

/// Re-enumerates CAN interfaces every 2 s and emits `interfaces-changed`
/// whenever the set of attached devices changes (hot-plug detection).
fn spawn_hotplug_watcher(app: tauri::AppHandle) {
    use hal::traits::{enumerate_interfaces, InterfaceInfo};
    use tauri::Emitter;

    tauri::async_runtime::spawn(async move {
        let mut last: Option<Vec<InterfaceInfo>> = None;
        loop {
            // Enumeration probes the driver; keep it off the async executor.
            let current = tokio::task::spawn_blocking(enumerate_interfaces).await;
            let Ok(current) = current else { break };

            if last.as_ref() != Some(&current) {
                if last.is_some() {
                    log::info!("CAN interface set changed ({} entries)", current.len());
                }
                let _ = app.emit("interfaces-changed", &current);
                last = Some(current);
            }

            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
}

/// The page holds the nets and the switches of the cyclic messages. When it
/// goes away, nothing may go on sending that no page shows. The next page also
/// goes offline and waits for that before it connects anything.
fn go_offline_without_page<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    use tauri::Manager;

    let app = webview.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>().inner().clone();
        drop(core::session::go_offline(&state, &emitter(app)).await);
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::init();

    let builder = tauri::Builder::default().on_page_load(|webview, page| {
        // Also for the first page, where there is nothing to stop yet.
        if page.event() == tauri::webview::PageLoadEvent::Started {
            go_offline_without_page(webview);
        }
    });
    // The page crashed. Without a handler of its own, Tauri only reloads it.
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|webview| {
        log::error!("The page ended unexpectedly");
        go_offline_without_page(webview);
        if let Err(e) = webview.reload() {
            log::error!("Failed to reload the page: {}", e);
        }
    });

    builder
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .menu(menu::build)
        .on_menu_event(menu::on_event)
        .manage(AppState::default())
        .manage(Updates::default())
        .setup(|app| {
            use tauri::Manager;
            // Before anything looks for the library.
            #[cfg(target_os = "macos")]
            setup::macos::use_own_copy(app.handle());
            spawn_hotplug_watcher(app.handle().clone());
            let batcher = app.state::<AppState>().frame_batcher.clone();
            spawn_batch_flusher(app.handle().clone(), batcher);
            let recorder = app.state::<AppState>().trace_recorder.clone();
            spawn_trace_flusher(app.handle().clone(), recorder);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_interfaces,
            connect_channel,
            disconnect_channel,
            go_offline,
            send_message,
            get_bus_stats,
            start_periodic_transmit,
            stop_periodic_transmit,
            update_periodic_transmit,
            get_periodic_tx_counts,
            start_trace,
            stop_trace,
            clear_trace,
            get_trace_status,
            get_trace_window,
            export_trace,
            load_trace,
            get_trace_frames,
            start_playback,
            stop_playback,
            pause_playback,
            resume_playback,
            set_playback_speed,
            get_playback_state,
            load_dbc,
            decode_message,
            decode_messages_batch,
            get_message_info,
            get_message_by_name,
            get_message_names,
            encode_signals,
            get_all_signals,
            set_advanced_filter,
            save_project,
            load_project,
            reset_session,
            get_setup_status,
            get_bundled_driver_license,
            finish_setup,
            install_driver,
            cancel_driver_install,
            check_for_update,
            download_update,
            install_update,
            get_update_state,
            take_update_notice,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
