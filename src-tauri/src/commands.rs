//! Tauri IPC commands for frontend-backend communication

use crate::core::bus_stats::BusStats;
use crate::core::channel::ChannelState;
use crate::core::dbc::{DbcParser, DecodedSignal, SymParser};
use crate::core::filter::FilterSet;
use crate::core::message::{CanFrame, FramePayload};
use crate::core::session::{self, EventEmitter};
use crate::core::trace_buffer::{TraceStatus, TraceWindow, TRACE_UI_WINDOW};
use crate::core::trace_export::{self, ExportFormat, TraceBus};
use crate::core::trace_logger::{TraceFormat, TraceLogger, TraceLoggerConfig};
use crate::core::trace_player::PlaybackState;
use crate::hal::traits::{enumerate_interfaces, InterfaceInfo};
use crate::AppState;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

/// Forwards session events to the frontend.
fn emitter(app: AppHandle) -> EventEmitter {
    Arc::new(move |event, payload| {
        if let Err(e) = app.emit(event, payload) {
            log::error!("Failed to emit {}: {:?}", event, e);
        }
    })
}

/// Get list of available CAN interfaces
#[tauri::command]
pub async fn get_interfaces() -> Result<Vec<InterfaceInfo>, String> {
    Ok(enumerate_interfaces())
}

/// Connect a specific channel by its ID
#[tauri::command]
pub async fn connect_channel(
    state: State<'_, AppState>,
    app: AppHandle,
    channel_id: String,
    interface_id: String,
    bitrate: u32,
) -> Result<(), String> {
    session::connect(&state, emitter(app), &channel_id, &interface_id, bitrate).await
}

/// Disconnect a specific channel by its ID
#[tauri::command]
pub async fn disconnect_channel(
    state: State<'_, AppState>,
    app: AppHandle,
    channel_id: String,
) -> Result<(), String> {
    session::disconnect(&state, &emitter(app), &channel_id).await
}

/// Stop all sending and playback and disconnect every net
#[tauri::command]
pub async fn go_offline(state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    drop(session::go_offline(&state, &emitter(app)).await);
    Ok(())
}

/// Send a CAN message
#[tauri::command]
pub async fn send_message(state: State<'_, AppState>, frame: FramePayload) -> Result<(), String> {
    session::send_once(&state, frame).await
}

/// Get current bus statistics
#[tauri::command]
pub async fn get_bus_stats(state: State<'_, AppState>) -> Result<BusStats, String> {
    let channel = {
        let manager = state.channel_manager.read();
        manager.get_active_channel()
    };

    match channel {
        Some(channel) => {
            let ch = channel.read();
            Ok(ch.stats.clone())
        }
        None => Ok(BusStats::default()),
    }
}

/// Start periodic message transmission
#[tauri::command]
pub async fn start_periodic_transmit(
    state: State<'_, AppState>,
    app: AppHandle,
    frame: FramePayload,
    interval_ms: u64,
) -> Result<String, String> {
    session::start_job(&state, &emitter(app), frame, interval_ms).await
}

/// Stop periodic message transmission
#[tauri::command]
pub async fn stop_periodic_transmit(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<(), String> {
    session::stop_job(&state, &job_id).await;
    Ok(())
}

/// Update the frame of a running periodic transmit job in place.
/// The new data applies on the job's next tick — no stop/restart glitch.
/// (Changing the interval or target channel still requires a restart.)
#[tauri::command]
pub async fn update_periodic_transmit(
    state: State<'_, AppState>,
    job_id: String,
    frame: FramePayload,
) -> Result<(), String> {
    session::update_job(&state, &job_id, frame)
}

/// Per-job transmit counts for all running periodic jobs.
#[tauri::command]
pub async fn get_periodic_tx_counts(
    state: State<'_, AppState>,
) -> Result<std::collections::HashMap<String, u64>, String> {
    let jobs = state.periodic_jobs.read();
    Ok(jobs
        .iter()
        .map(|(id, job)| {
            (
                id.clone(),
                job.count.load(std::sync::atomic::Ordering::Relaxed),
            )
        })
        .collect())
}

/// Set message filter (legacy simple filter)
#[tauri::command]
pub async fn set_filter(
    state: State<'_, AppState>,
    id: Option<u32>,
    mask: Option<u32>,
) -> Result<(), String> {
    let channel = {
        let manager = state.channel_manager.read();
        manager.get_active_channel()
    };

    if let Some(_channel) = channel {
        // TODO: Implement filter setting via HAL
        log::info!("Filter set: id={:?}, mask={:?}", id, mask);
    }

    Ok(())
}

/// Set advanced filter for a channel
#[tauri::command]
pub async fn set_advanced_filter(
    state: State<'_, AppState>,
    channel_id: String,
    filter: FilterSet,
) -> Result<(), String> {
    let channel = {
        let manager = state.channel_manager.read();
        manager.get_channel(&channel_id)
    };

    if let Some(channel) = channel {
        let mut ch = channel.write();
        ch.set_filter(filter);
        log::info!("Advanced filter set for channel {}", channel_id);
    } else {
        return Err(format!("Channel {} not found", channel_id));
    }

    Ok(())
}

/// Clear all received messages (frontend handles this, but we can reset stats)
#[tauri::command]
pub async fn clear_messages(state: State<'_, AppState>) -> Result<(), String> {
    let channel = {
        let manager = state.channel_manager.read();
        manager.get_active_channel()
    };

    if let Some(channel) = channel {
        let mut ch = channel.write();
        ch.stats.reset();
    }

    Ok(())
}

fn channel_time_bases(state: &AppState) -> std::collections::HashMap<String, f64> {
    let manager = state.channel_manager.read();
    let mut bases = std::collections::HashMap::new();
    for channel in manager.channels() {
        let ch = channel.read();
        if ch.state == ChannelState::Connected {
            bases.insert(ch.id.clone(), ch.get_timestamp());
        }
    }
    bases
}

fn attach_trace_recorder(state: &AppState) {
    let recorder = state.trace_recorder.clone();
    let manager = state.channel_manager.read();
    for channel in manager.channels() {
        channel.write().attach_recorder(recorder.clone());
    }
}

/// Start a background trace. Receive/transmit stays live; frames are retained
/// until stop, clear, or the next start.
#[tauri::command]
pub async fn start_trace(state: State<'_, AppState>) -> Result<TraceStatus, String> {
    attach_trace_recorder(&state);
    let bases = channel_time_bases(&state);
    Ok(state.trace_recorder.start(bases))
}

/// Stop capturing. The buffer is kept so it can be viewed and exported.
#[tauri::command]
pub async fn stop_trace(state: State<'_, AppState>) -> Result<TraceStatus, String> {
    Ok(state.trace_recorder.stop())
}

/// Drop the retained trace. If a trace is running, it continues from zero.
#[tauri::command]
pub async fn clear_trace(state: State<'_, AppState>) -> Result<TraceStatus, String> {
    let bases = channel_time_bases(&state);
    Ok(state.trace_recorder.clear(bases))
}

#[tauri::command]
pub async fn get_trace_status(state: State<'_, AppState>) -> Result<TraceStatus, String> {
    Ok(state.trace_recorder.status())
}

/// Tail of the retained trace for the on-screen window.
#[tauri::command]
pub async fn get_trace_window(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<TraceWindow, String> {
    let limit = limit.unwrap_or(TRACE_UI_WINDOW).clamp(1, 50_000);
    Ok(state.trace_recorder.window(limit))
}

/// Write the retained trace (or a loaded playback file) to disk.
#[tauri::command]
pub async fn export_trace(
    state: State<'_, AppState>,
    file_path: String,
    format: String,
    buses: Vec<TraceBus>,
    source: String,
) -> Result<u64, String> {
    let format = ExportFormat::from_str(&format)
        .ok_or_else(|| "Invalid format. Use 'trc', 'mcap', or 'csv'".to_string())?;

    let (start_epoch_ns, mut frames) = if source == "playback" {
        let player = state.trace_player.read().await;
        trace_export::frames_from_player(&player.get_all_frames())
    } else {
        let (start, frames) = state.trace_recorder.snapshot();
        (start, frames)
    };

    if frames.is_empty() {
        return Err("No trace frames to export".to_string());
    }

    let path = PathBuf::from(file_path);
    let databases = state.dbc_databases.read().clone();
    tokio::task::spawn_blocking(move || {
        trace_export::export_trace(
            &path,
            format,
            start_epoch_ns,
            &mut frames,
            &buses,
            &databases,
        )
    })
    .await
    .map_err(|e| format!("Export task failed: {e}"))?
}

/// Start trace logging
#[tauri::command]
pub async fn start_logging(
    state: State<'_, AppState>,
    file_path: String,
    format: String,
) -> Result<(), String> {
    let format = match format.to_lowercase().as_str() {
        "csv" => TraceFormat::Csv,
        "trc" => TraceFormat::Trc,
        _ => return Err("Invalid format. Use 'csv' or 'trc'".to_string()),
    };

    let config = TraceLoggerConfig {
        format,
        file_path: PathBuf::from(file_path),
        auto_split: false,
        max_file_size_mb: None,
        max_file_duration_sec: None,
    };

    let mut logger = TraceLogger::new(config);
    logger.start().await?;

    // Get sender and hook it up to message events
    if let Some(sender) = logger.get_sender() {
        // Subscribe to channel messages and forward to logger
        let channel = {
            let manager = state.channel_manager.read();
            manager.get_active_channel()
        };

        if let Some(channel) = channel {
            let mut rx = channel.read().subscribe();
            let sender_clone = sender.clone();

            // Forward frames to the logger only; the receive pump already
            // delivers them to the frontend via the frame batcher.
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(frame) => {
                            if sender_clone.send(frame).is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            log::warn!("Trace logger lagged, {} frames skipped", n);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
    }

    *state.trace_logger.write() = Some(logger);
    Ok(())
}

/// Stop trace logging
#[tauri::command]
pub async fn stop_logging(state: State<'_, AppState>) -> Result<(), String> {
    let logger_opt = {
        let mut guard = state.trace_logger.write();
        guard.take()
    };
    if let Some(mut logger) = logger_opt {
        logger.stop().await?;
    }
    Ok(())
}

/// Load trace file for playback
#[tauri::command]
pub async fn load_trace(
    state: State<'_, AppState>,
    app: AppHandle,
    file_path: String,
    bus_to_channel_map: Option<std::collections::HashMap<String, String>>,
    channel_name_to_id_map: Option<std::collections::HashMap<String, String>>,
) -> Result<usize, String> {
    // Build bus-to-channel mapping
    // If provided by frontend, use it; otherwise build from DBC databases
    let bus_to_channel = if let Some(map) = bus_to_channel_map {
        log::info!("Using provided bus-to-channel mapping (names): {:?}", map);
        log::info!("Channel name-to-ID mapping: {:?}", channel_name_to_id_map);

        // Convert string keys to u8 and resolve channel names to IDs
        let mut resolved_map = std::collections::HashMap::new();
        for (bus_num_str, channel_name) in map.iter() {
            // Parse bus number from string key
            let bus_num = bus_num_str
                .parse::<u8>()
                .map_err(|e| format!("Invalid bus number '{}': {}", bus_num_str, e))?;

            // If channel names are provided, resolve them to channel IDs
            if let Some(ref name_to_id) = channel_name_to_id_map {
                if let Some(channel_id) = name_to_id.get(channel_name) {
                    resolved_map.insert(bus_num, channel_id.clone());
                    log::info!(
                        "Resolved bus {} -> channel name '{}' -> channel ID '{}'",
                        bus_num,
                        channel_name,
                        channel_id
                    );
                } else {
                    log::warn!(
                        "Channel name '{}' not found in name-to-ID mapping, using name as-is",
                        channel_name
                    );
                    resolved_map.insert(bus_num, channel_name.clone());
                }
            } else {
                // No name-to-ID mapping provided, assume values are already channel IDs
                log::warn!(
                    "No name-to-ID mapping provided, using channel name '{}' as channel ID",
                    channel_name
                );
                resolved_map.insert(bus_num, channel_name.clone());
            }
        }
        log::info!("Final resolved mapping: {:?}", resolved_map);
        Some(resolved_map)
    } else {
        // Build bus-to-channel mapping from DBC database channel IDs
        // This ensures trace frames use the same channel IDs that signals are selected with
        let dbc_databases = state.dbc_databases.read();
        let mut mapping = std::collections::HashMap::new();

        // Use DBC database channel IDs directly (these are what signals are selected with)
        // Sort them to ensure consistent ordering (by channel ID string)
        let mut dbc_channel_ids: Vec<_> = dbc_databases.keys().cloned().collect();
        dbc_channel_ids.sort(); // Sort for consistent ordering

        if !dbc_channel_ids.is_empty() {
            // Map bus number (1-indexed) to DBC channel ID
            // Bus 1 -> first DBC channel, Bus 2 -> second DBC channel, etc.
            for (idx, channel_id) in dbc_channel_ids.iter().enumerate() {
                mapping.insert((idx + 1) as u8, channel_id.clone());
                log::debug!("Mapping bus {} -> channel {}", idx + 1, channel_id);
            }
        } else {
            // Fallback: if no DBC files are loaded, use channel manager channel IDs
            let manager = state.channel_manager.read();
            let mut channel_ids: Vec<_> = manager.get_channel_ids().iter().cloned().collect();
            channel_ids.sort(); // Sort for consistent ordering
            for (idx, channel_id) in channel_ids.iter().enumerate() {
                mapping.insert((idx + 1) as u8, channel_id.clone());
                log::debug!("Mapping bus {} -> channel {} (no DBC)", idx + 1, channel_id);
            }
        }

        log::info!("Auto-generated bus to channel mapping: {:?}", mapping);
        if mapping.is_empty() {
            log::warn!("No channels found for bus-to-channel mapping!");
            None
        } else {
            Some(mapping)
        }
    };

    log::info!(
        "Passing bus-to-channel mapping to trace player: {:?}",
        bus_to_channel
    );

    // Create progress callback to emit events
    let app_clone = app.clone();
    let progress_callback: Option<Box<dyn Fn(usize) + Send + Sync>> =
        Some(Box::new(move |line_num| {
            let _ = app_clone.emit("trace-load-progress", line_num);
        }));

    let count = {
        let mut player = state.trace_player.write().await;
        let result = player
            .load_file(PathBuf::from(file_path), bus_to_channel, progress_callback)
            .await;
        match result {
            Ok(c) => {
                log::info!("Successfully loaded {} frames from trace file", c);
                Ok(c)
            }
            Err(e) => {
                log::error!("Failed to load trace file: {}", e);
                Err(e)
            }
        }
    }?;

    // Emit completion event
    let _ = app.emit("trace-load-complete", count);

    Ok(count)
}

/// Start trace playback
#[tauri::command]
pub async fn start_playback(state: State<'_, AppState>) -> Result<(), String> {
    session::start_playback(&state).await
}

/// Stop trace playback
#[tauri::command]
pub async fn stop_playback(state: State<'_, AppState>) -> Result<(), String> {
    let mut player = state.trace_player.write().await;
    player.stop();
    Ok(())
}

/// Pause trace playback
#[tauri::command]
pub async fn pause_playback(state: State<'_, AppState>) -> Result<(), String> {
    let mut player = state.trace_player.write().await;
    player.pause();
    Ok(())
}

/// Resume trace playback
#[tauri::command]
pub async fn resume_playback(state: State<'_, AppState>) -> Result<(), String> {
    let mut player = state.trace_player.write().await;
    player.resume();
    Ok(())
}

/// Set playback speed
#[tauri::command]
pub async fn set_playback_speed(state: State<'_, AppState>, speed: f64) -> Result<(), String> {
    let mut player = state.trace_player.write().await;
    player.set_speed(speed);
    Ok(())
}

/// Get playback state
#[tauri::command]
pub async fn get_playback_state(state: State<'_, AppState>) -> Result<String, String> {
    let player = state.trace_player.read().await;
    Ok(match player.get_state() {
        PlaybackState::Stopped => "stopped".to_string(),
        PlaybackState::Playing => "playing".to_string(),
        PlaybackState::Paused => "paused".to_string(),
    })
}

/// Get all frames from loaded trace (for immediate decoding)
#[tauri::command]
pub async fn get_trace_frames(state: State<'_, AppState>) -> Result<Vec<CanFrame>, String> {
    let player = state.trace_player.read().await;
    Ok(player.get_all_frames())
}

/// Load a DBC or SYM file for a channel
#[tauri::command]
pub async fn load_dbc(
    state: State<'_, AppState>,
    channel_id: String,
    file_path: String,
) -> Result<usize, String> {
    let db = if file_path.to_lowercase().ends_with(".sym") {
        SymParser::parse_file(&file_path)?
    } else {
        DbcParser::parse_file(&file_path)?
    };
    let message_count = db.messages.len();

    {
        let mut databases = state.dbc_databases.write();
        databases.insert(channel_id, db);
    }

    Ok(message_count)
}

/// Decode signals from a CAN frame
#[tauri::command]
pub async fn decode_message(
    state: State<'_, AppState>,
    channel_id: String,
    message_id: u32,
    data: Vec<u8>,
) -> Result<Vec<DecodedSignal>, String> {
    let db = {
        let databases = state.dbc_databases.read();
        databases.get(&channel_id).cloned()
    };

    if let Some(db) = db {
        Ok(db.decode_message(message_id, &data))
    } else {
        Ok(vec![])
    }
}

/// Batch decode multiple messages (for performance with large trace files)
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeRequest {
    channel_id: String,
    message_id: u32,
    data: Vec<u8>,
}

#[tauri::command]
pub async fn decode_messages_batch(
    state: State<'_, AppState>,
    requests: Vec<DecodeRequest>,
) -> Result<Vec<Vec<DecodedSignal>>, String> {
    // Clone databases to avoid holding the lock during parallel processing
    let databases: std::collections::HashMap<String, crate::core::dbc::DbcDatabase> = {
        let db_guard = state.dbc_databases.read();
        db_guard.clone()
    };

    // Use rayon for parallel processing
    // Rayon automatically uses all available CPU cores
    use rayon::prelude::*;

    let results: Vec<Vec<DecodedSignal>> = requests
        .par_iter()
        .map(|req| {
            if let Some(db) = databases.get(&req.channel_id) {
                db.decode_message(req.message_id, &req.data)
            } else {
                vec![]
            }
        })
        .collect();

    Ok(results)
}

/// Get message information from DBC
#[tauri::command]
pub async fn get_message_info(
    state: State<'_, AppState>,
    channel_id: String,
    message_id: u32,
) -> Result<Option<serde_json::Value>, String> {
    let db = {
        let databases = state.dbc_databases.read();
        databases.get(&channel_id).cloned()
    };

    if let Some(db) = db {
        if let Some(message) = db.get_message(message_id) {
            Ok(Some(
                serde_json::to_value(message).map_err(|e| e.to_string())?,
            ))
        } else {
            Ok(None)
        }
    } else {
        Ok(None)
    }
}

/// Get a message definition by symbolic name, together with the value tables
/// its signals reference (for enum dropdowns in the transmit editor).
#[tauri::command]
pub async fn get_message_by_name(
    state: State<'_, AppState>,
    channel_id: String,
    name: String,
) -> Result<Option<serde_json::Value>, String> {
    let databases = state.dbc_databases.read();
    let Some(db) = databases.get(&channel_id) else {
        return Ok(None);
    };
    // ID ranges are stored once per ID under the same name. Prefer the lowest
    // ID so the transmit editor gets a stable range start.
    let Some(message) = db
        .messages
        .values()
        .filter(|m| m.name == name)
        .min_by_key(|m| m.id)
    else {
        return Ok(None);
    };

    let mut value_tables = serde_json::Map::new();
    for signal in &message.signals {
        if let Some(ref table_name) = signal.value_table {
            if let Some(table) = db.value_tables.get(table_name) {
                let entries: std::collections::HashMap<String, String> = table
                    .values
                    .iter()
                    .map(|(raw, label)| (raw.to_string(), label.clone()))
                    .collect();
                value_tables.insert(
                    table_name.clone(),
                    serde_json::to_value(entries).map_err(|e| e.to_string())?,
                );
            }
        }
    }

    Ok(Some(serde_json::json!({
        "message": message,
        "valueTables": value_tables,
    })))
}

/// Bulk id -> symbolic name map for a channel's loaded symbol file
#[tauri::command]
pub async fn get_message_names(
    state: State<'_, AppState>,
    channel_id: String,
) -> Result<std::collections::HashMap<u32, String>, String> {
    let databases = state.dbc_databases.read();
    Ok(databases
        .get(&channel_id)
        .map(|db| {
            db.messages
                .iter()
                .map(|(id, m)| (*id, m.name.clone()))
                .collect()
        })
        .unwrap_or_default())
}

/// Encode physical signal values into message payload bytes.
/// `base` preserves bytes of signals not being edited.
#[tauri::command]
pub async fn encode_signals(
    state: State<'_, AppState>,
    channel_id: String,
    message_id: u32,
    values: std::collections::HashMap<String, f64>,
    base: Option<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    let databases = state.dbc_databases.read();
    let db = databases
        .get(&channel_id)
        .ok_or_else(|| format!("No symbol file loaded for channel {}", channel_id))?;
    db.encode_signals(message_id, &values, base)
}

/// Signal information for plotting
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalInfo {
    pub name: String,
    pub unit: String,
    pub value_type: String,
}

/// Message with signals for plotting
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageWithSignals {
    pub channel_id: String,
    pub message_id: u32,
    pub message_name: String,
    pub signals: Vec<SignalInfo>,
}

/// Get all available signals from all loaded DBC files
#[tauri::command]
pub async fn get_all_signals(
    state: State<'_, AppState>,
) -> Result<Vec<MessageWithSignals>, String> {
    let databases = {
        let db_map = state.dbc_databases.read();
        db_map.clone()
    };

    let mut result = Vec::new();

    for (channel_id, db) in databases.iter() {
        for (message_id, message) in db.messages.iter() {
            let signals: Vec<SignalInfo> = message
                .signals
                .iter()
                .map(|signal| {
                    let value_type = match signal.value_type {
                        crate::core::dbc::models::ValueType::Unsigned => "unsigned",
                        crate::core::dbc::models::ValueType::Signed => "signed",
                        crate::core::dbc::models::ValueType::Float => "float",
                        crate::core::dbc::models::ValueType::Double => "double",
                    };
                    SignalInfo {
                        name: signal.name.clone(),
                        unit: signal.unit.clone(),
                        value_type: value_type.to_string(),
                    }
                })
                .collect();

            if !signals.is_empty() {
                result.push(MessageWithSignals {
                    channel_id: channel_id.clone(),
                    message_id: *message_id,
                    message_name: message.name.clone(),
                    signals,
                });
            }
        }
    }

    Ok(result)
}

/// Project file structures (version 2.0)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNet {
    pub id: String,
    pub name: String,
    pub bitrate: u32,
    /// Device binding is kept even when the device is unplugged; the UI shows
    /// the net as unassigned/unplugged rather than losing the association.
    pub assigned_device_id: Option<String>,
    pub symbol_file_path: Option<String>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFilter {
    #[serde(flatten)]
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTransmitRow {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub comment: String,
    pub net_id: Option<String>,
    pub can_id: u32,
    pub is_extended: bool,
    pub is_remote: bool,
    pub dlc: u8,
    pub data: Vec<u8>,
    /// Cycle time in ms; 0 = manual-only.
    pub cycle_ms: u64,
    #[serde(default)]
    pub signal_values: Option<std::collections::HashMap<String, f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    pub version: String,
    pub nets: Vec<ProjectNet>,
    pub filters: Vec<ProjectFilter>,
    pub transmit_rows: Vec<ProjectTransmitRow>,
}

/// Version 1.0 shapes, accepted on load and migrated to 2.0.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectChannelV1 {
    id: String,
    name: String,
    interface_id: Option<String>,
    bitrate: u32,
    dbc_file: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectTransmitJobV1 {
    id: String,
    frame: FramePayload,
    interval_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectFileV1 {
    #[allow(dead_code)]
    version: String,
    channels: Vec<ProjectChannelV1>,
    #[serde(default)]
    filters: Vec<ProjectFilter>,
    #[serde(default)]
    transmit_jobs: Vec<ProjectTransmitJobV1>,
}

fn migrate_project_v1(v1: ProjectFileV1) -> ProjectFile {
    ProjectFile {
        version: "2.0".to_string(),
        nets: v1
            .channels
            .into_iter()
            .map(|ch| ProjectNet {
                id: ch.id,
                name: ch.name,
                bitrate: ch.bitrate,
                assigned_device_id: ch.interface_id,
                symbol_file_path: ch.dbc_file,
                comment: None,
            })
            .collect(),
        filters: v1.filters,
        transmit_rows: v1
            .transmit_jobs
            .into_iter()
            .map(|job| ProjectTransmitRow {
                id: job.id,
                name: format!("0x{:X}", job.frame.id),
                comment: String::new(),
                net_id: job.frame.channel.clone(),
                can_id: job.frame.id,
                is_extended: job.frame.is_extended,
                is_remote: job.frame.is_remote,
                dlc: job.frame.dlc,
                data: job.frame.data,
                cycle_ms: job.interval_ms,
                signal_values: None,
            })
            .collect(),
    }
}

/// Save project to file
#[tauri::command]
pub async fn save_project(
    file_path: String,
    nets: Vec<ProjectNet>,
    filters: Vec<ProjectFilter>,
    transmit_rows: Vec<ProjectTransmitRow>,
) -> Result<(), String> {
    let project = ProjectFile {
        version: "2.0".to_string(),
        nets,
        filters,
        transmit_rows,
    };

    let json = serde_json::to_string_pretty(&project)
        .map_err(|e| format!("Failed to serialize project: {}", e))?;

    fs::write(&file_path, json).map_err(|e| format!("Failed to write project file: {}", e))?;

    log::info!("Project saved to {}", file_path);
    Ok(())
}

/// Load project from file (accepts 1.0 and 2.0 formats)
#[tauri::command]
pub async fn load_project(file_path: String) -> Result<ProjectFile, String> {
    let contents = fs::read_to_string(&file_path)
        .map_err(|e| format!("Failed to read project file: {}", e))?;

    let raw: serde_json::Value = serde_json::from_str(&contents)
        .map_err(|e| format!("Failed to parse project file: {}", e))?;
    let version = raw.get("version").and_then(|v| v.as_str()).unwrap_or("1.0");

    let project: ProjectFile = if version.starts_with("2") {
        serde_json::from_value(raw)
            .map_err(|e| format!("Failed to parse project file (v2): {}", e))?
    } else {
        let v1: ProjectFileV1 = serde_json::from_value(raw)
            .map_err(|e| format!("Failed to parse project file (v1): {}", e))?;
        log::info!("Migrating project file from version 1.0 to 2.0");
        migrate_project_v1(v1)
    };

    // Validate symbol file paths still exist (device bindings are kept as-is;
    // the UI shows unplugged devices distinctly).
    let validated_nets: Vec<ProjectNet> = project
        .nets
        .into_iter()
        .map(|mut net| {
            if let Some(ref path) = net.symbol_file_path {
                if !PathBuf::from(path).exists() {
                    log::warn!("Symbol file {} not found, clearing", path);
                    net.symbol_file_path = None;
                }
            }
            net
        })
        .collect();

    let validated_project = ProjectFile {
        version: "2.0".to_string(),
        nets: validated_nets,
        filters: project.filters,
        transmit_rows: project.transmit_rows,
    };

    log::info!("Project loaded from {}", file_path);
    Ok(validated_project)
}
